//! Bounded per-handle SFTP transfers. russh-sftp's high-level `File`
//! only polls one read/write future at a time and keeps its handle private.

use std::time::Duration;

use futures_util::stream::{FuturesOrdered, FuturesUnordered};
use futures_util::{Stream, StreamExt};
use russh_sftp::client::{error::Error, rawsession::Limits, RawSftpSession};
use russh_sftp::extensions;
use russh_sftp::protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio_util::sync::CancellationToken;

use crate::error::AppError;
use crate::ssh::session::{ssh_request, SSH_REQUEST_TIMEOUT};
use crate::state::SharedSshHandle;

use super::{open_sftp_stream, overwrite};

const WINDOW: usize = 16;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const PROTOCOL_TIMEOUT_SECS: u64 = 30;
const DEFAULT_REQUEST: u64 = 32 * 1024;
const MAX_REQUEST: u64 = 64 * 1024;
const FOLDER_FILES: u64 = 3;

pub(super) enum ReadError {
    OversizedReply,
    Sftp(Error),
    Cancelled,
    Deadline,
    Drain,
}

impl ReadError {
    fn download_error(self) -> AppError {
        match self {
            Self::OversizedReply => {
                AppError::Sftp("Server returned more SFTP data than requested".into())
            }
            Self::Sftp(error) => sftp_error("Failed to read from remote file")(error),
            Self::Cancelled => AppError::TransferCancelled,
            Self::Deadline => AppError::Sftp("Timed out reading remote file".into()),
            Self::Drain => AppError::Sftp("Timed out draining in-flight SFTP requests".into()),
        }
    }
}

pub(super) struct BulkSession {
    session: RawSftpSession,
    read_len: u32,
    write_len: usize,
    write_packet_budget: u64,
    parallel_files: usize,
    upload_slots: Semaphore,
    fsync: bool,
    rename: overwrite::RenameCapabilities,
}

fn sftp_error(operation: &str) -> impl FnOnce(Error) -> AppError + '_ {
    move |error| AppError::Sftp(format!("{operation}: {error}"))
}

/// RawSftpSession writes to an independent queue before awaiting the response.
/// Dropping its request futures does not stop those packets from being sent.
async fn drain_requests(mut pending: impl Stream + Unpin, limit: Duration) -> Result<(), AppError> {
    tokio::time::timeout(limit, async { while pending.next().await.is_some() {} })
        .await
        .map_err(|_| AppError::Sftp("Timed out draining in-flight SFTP requests".into()))
}

impl BulkSession {
    /// Use a transfer-scoped subsystem; browsing and other consumers keep the
    /// shared high-level session. Servers that disallow another channel can
    /// still use sequential transfers on the original session.
    pub(super) async fn try_open(
        ssh: &SharedSshHandle,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, AppError> {
        let opened = ssh_request(cancel, SSH_REQUEST_TIMEOUT, async {
            Self::initialize(open_sftp_stream(ssh, cancel).await?).await
        })
        .await;
        match opened {
            Ok(session) => Ok(Some(session)),
            Err(_) if cancel.is_cancelled() => Err(AppError::TransferCancelled),
            Err(error) => {
                tracing::debug!("Using sequential SFTP fallback: {error}");
                Ok(None)
            }
        }
    }

    pub(super) async fn initialize(
        stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    ) -> Result<Self, AppError> {
        let mut session = RawSftpSession::new(stream);
        let version = session
            .init()
            .await
            .map_err(sftp_error("Failed to initialize SFTP transfer channel"))?;
        session.set_timeout(PROTOCOL_TIMEOUT_SECS);
        let mut limits = Limits::default();
        let mut packet_len = None;
        if version
            .extensions
            .get(extensions::LIMITS)
            .is_some_and(|value| value == "1")
        {
            let advertised = session
                .limits()
                .await
                .map_err(sftp_error("Failed to negotiate SFTP limits"))?;
            packet_len = (advertised.max_packet_len > 0).then_some(advertised.max_packet_len);
            limits = Limits::from(advertised);
        }
        // Leave space in advertised packets for protocol headers; WRITE also
        // includes the handle, so the exact write payload is computed at OPEN.
        let read_len = limits
            .read_len
            .unwrap_or(DEFAULT_REQUEST)
            .min(MAX_REQUEST)
            .min(packet_len.unwrap_or(u64::MAX).saturating_sub(16))
            .max(1) as u32;
        let write_len = limits.write_len.unwrap_or(DEFAULT_REQUEST).min(MAX_REQUEST) as usize;
        let write_packet_budget = packet_len.unwrap_or(u64::MAX).saturating_sub(25);
        let parallel_files = limits
            .open_handles
            .unwrap_or(FOLDER_FILES)
            .min(FOLDER_FILES) as usize;
        session.set_limits(limits);
        Ok(Self {
            session,
            read_len,
            write_len,
            write_packet_budget,
            parallel_files,
            upload_slots: Semaphore::new(parallel_files),
            fsync: version
                .extensions
                .get(extensions::FSYNC)
                .is_some_and(|value| value == "1"),
            rename: overwrite::RenameCapabilities::from(&version),
        })
    }

    pub(super) fn rename_capabilities(&self) -> overwrite::RenameCapabilities {
        self.rename
    }

    pub(super) async fn reserve_upload(
        &self,
        cancel: &CancellationToken,
    ) -> Result<SemaphorePermit<'_>, AppError> {
        super::cancellable(cancel, async {
            self.upload_slots
                .acquire()
                .await
                .map_err(|_| AppError::NotConnected)
        })
        .await
    }

    pub(super) fn raw(&self) -> &RawSftpSession {
        &self.session
    }

    pub(super) async fn fstat(&self, handle: &SftpHandle) -> Result<FileAttributes, Error> {
        Ok(self.session.fstat(handle).await?.attrs)
    }

    pub(super) fn parallel_files(&self) -> usize {
        self.parallel_files
    }

    #[cfg(test)]
    pub(super) async fn open(&self, path: &str, flags: OpenFlags) -> Result<SftpHandle, Error> {
        self.open_with_attrs(path, flags, FileAttributes::empty())
            .await
    }

    pub(super) async fn open_with_attrs(
        &self,
        path: &str,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<SftpHandle, Error> {
        Ok(self.session.open(path, flags, attrs).await?.handle)
    }

    pub(super) async fn finish(&self, handle: SftpHandle, writing: bool) -> Result<(), Error> {
        let sync = if writing && self.fsync {
            self.session.fsync(&handle).await.map(|_| ())
        } else {
            Ok(())
        };
        let close = self.session.close(handle).await;
        sync.and(close.map(|_| ()))
    }

    async fn read_range(
        &self,
        handle: &SftpHandle,
        start: u64,
        len: u32,
        stop: &CancellationToken,
    ) -> Result<Vec<u8>, ReadError> {
        let mut data = Vec::new();
        while data.len() < len as usize && !stop.is_cancelled() {
            let remaining = len - data.len() as u32;
            match self
                .session
                .read(handle, start + data.len() as u64, remaining)
                .await
            {
                Ok(response) if response.data.len() > remaining as usize => {
                    return Err(ReadError::OversizedReply);
                }
                Ok(response) if response.data.is_empty() => break,
                Ok(response) if data.is_empty() && response.data.len() == remaining as usize => {
                    return Ok(response.data);
                }
                Ok(response) => data.extend_from_slice(&response.data),
                Err(Error::Status(status)) if status.status_code == StatusCode::Eof => break,
                Err(error) => return Err(ReadError::Sftp(error)),
            }
        }
        Ok(data)
    }

    /// Read exactly the stamped size and probe EOF, without speculative reads
    /// beyond that size. The ordered bounded window shares short-read handling
    /// with downloads without changing their growth/EOF policy.
    pub(super) async fn verify_read(
        &self,
        handle: &SftpHandle,
        size: usize,
        deadline: tokio::time::Instant,
        cancel: &CancellationToken,
        mut accept: impl FnMut(usize, &[u8]) -> bool,
    ) -> Result<bool, ReadError> {
        let stop = cancel.child_token();
        let mut pending = FuturesOrdered::new();
        let result = async {
            let mut next = 0;
            let mut consumed = 0;
            while consumed < size {
                while next < size && pending.len() < WINDOW && !stop.is_cancelled() {
                    let len = (size - next).min(self.read_len as usize);
                    pending.push_back(self.read_range(handle, next as u64, len as u32, &stop));
                    next += len;
                }
                let data = tokio::select! {
                    biased;
                    _ = stop.cancelled() => return Err(ReadError::Cancelled),
                    _ = tokio::time::sleep_until(deadline) => return Err(ReadError::Deadline),
                    data = pending.next() => data.expect("bytes remaining in verification window")?,
                };
                let expected = (size - consumed).min(self.read_len as usize);
                if data.len() != expected || !accept(consumed, &data) {
                    return Ok(false);
                }
                consumed += expected;
            }
            Ok(true)
        }
        .await;
        stop.cancel();
        // A verifier may close the handle and inspect/restore the same path
        // next. Wait for each issued READ's full protocol reply budget.
        drain_requests(pending, Duration::from_secs(PROTOCOL_TIMEOUT_SECS))
            .await
            .map_err(|_| ReadError::Drain)?;
        if !result? {
            return Ok(false);
        }
        if cancel.is_cancelled() {
            return Err(ReadError::Cancelled);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(ReadError::Deadline);
        }
        // Once sent, wait for this read's bounded protocol reply before CLOSE.
        match self.session.read(handle, size as u64, 1).await {
            Err(Error::Status(status)) if status.status_code == StatusCode::Eof => Ok(true),
            Err(error) => Err(ReadError::Sftp(error)),
            Ok(_) => Ok(false),
        }
    }

    pub(super) async fn download(
        &self,
        handle: &SftpHandle,
        local: &mut tokio::fs::File,
        size_hint: Option<u64>,
        cancel: &CancellationToken,
        progress: impl Fn(u64),
    ) -> Result<(), AppError> {
        let stop = cancel.child_token();
        let mut pending = FuturesOrdered::new();
        let result = async {
            // Consume EOF in offset order even when replies are reordered.
            // Restrict speculation for small files, without trusting the size as EOF.
            let step = self.read_len as u64;
            let max_ranges = u64::MAX / step;
            let first_ranges = size_hint.map_or(max_ranges, |size| {
                (size / step).saturating_add(1).min(max_ranges)
            });
            let mut next = 0;
            let mut end = first_ranges * step;
            loop {
                while !stop.is_cancelled() && next < end && pending.len() < WINDOW {
                    pending.push_back(self.read_range(handle, next, self.read_len, &stop));
                    next += step;
                }
                let data = tokio::select! {
                    biased;
                    _ = stop.cancelled() => return Err(AppError::TransferCancelled),
                    data = pending.next() => data.transpose().map_err(ReadError::download_error)?,
                };
                let Some(data) = data else {
                    // The file grew beyond the original estimate.
                    if end / step == max_ranges {
                        return Err(AppError::Sftp("SFTP file offset overflow".into()));
                    }
                    end = max_ranges * step;
                    continue;
                };
                if !data.is_empty() {
                    super::cancellable(&stop, async {
                        local.write_all(&data).await.map_err(AppError::Io)
                    })
                    .await?;
                    progress(data.len() as u64);
                }
                if data.len() < self.read_len as usize {
                    return Ok(());
                }
            }
        }
        .await;
        // Even on EOF some speculative reads can be pending. Do not start
        // more requests (including short-read retries) during the drain.
        stop.cancel();
        drain_requests(pending, DRAIN_TIMEOUT).await.and(result)
    }

    async fn write_chunk(
        &self,
        handle: &SftpHandle,
        offset: u64,
        data: Vec<u8>,
        stop: &CancellationToken,
    ) -> Result<u64, AppError> {
        // A queued future that hasn't sent its packet yet must not do so
        // while draining. Once sent, keep polling it to its reply.
        if stop.is_cancelled() {
            return Ok(0);
        }
        self.write_confirmed(handle, offset, data)
            .await
            .map_err(sftp_error("Failed to write to remote file"))
    }

    // Unlike AsyncWrite::write on a high-level SFTP file, this awaits the
    // WRITE status, not just enqueueing the request. Callers can count the
    // bytes (or check the file's contents) only after this succeeds.
    pub(super) async fn write_confirmed(
        &self,
        handle: &SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<u64, Error> {
        let n = data.len() as u64;
        self.session.write(handle, offset, data).await?;
        Ok(n)
    }

    pub(super) fn read_len(&self) -> u32 {
        self.read_len
    }

    pub(super) fn write_len(&self, handle: &SftpHandle) -> usize {
        (self.write_len as u64)
            .min(
                self.write_packet_budget
                    .saturating_sub(handle.as_bytes().len() as u64),
            )
            .max(1) as usize
    }

    pub(super) async fn upload(
        &self,
        handle: &SftpHandle,
        mut local: tokio::fs::File,
        cancel: &CancellationToken,
        progress: impl Fn(u64),
    ) -> Result<u64, AppError> {
        let len = self.write_len(handle);
        let stop = cancel.child_token();
        let mut pending = FuturesUnordered::new();
        let result = async {
            let mut offset = 0;
            let mut eof = false;
            let mut buffer = vec![0; len];
            while !eof || !pending.is_empty() {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return Err(AppError::TransferCancelled),
                    reply = pending.next(), if !pending.is_empty() => {
                        progress(reply.expect("pending write")?);
                    }
                    n = local.read(&mut buffer), if !eof && pending.len() < WINDOW => {
                        let n = n.map_err(AppError::Io)?;
                        eof = n == 0;
                        if !eof {
                            let mut data = std::mem::replace(&mut buffer, vec![0; len]);
                            data.truncate(n);
                            pending.push(self.write_chunk(handle, offset, data, &stop));
                            offset += n as u64;
                        }
                    }
                }
            }
            Ok(offset)
        }
        .await;
        stop.cancel();
        drain_requests(pending, DRAIN_TIMEOUT).await.and(result)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;
    use std::time::Duration;

    use russh_sftp::protocol::{Data, Handle, Packet, Status, Version};
    use tokio::io::DuplexStream;

    use super::*;

    async fn request(peer: &mut DuplexStream) -> Packet {
        let len = peer.read_u32().await.unwrap() as usize;
        let mut bytes = vec![0; len];
        peer.read_exact(&mut bytes).await.unwrap();
        Packet::try_from(&mut bytes.into()).unwrap()
    }

    async fn reply(peer: &mut DuplexStream, kind: u8, response: impl serde::Serialize) {
        let bytes = russh_sftp::ser::to_bytes(&response).unwrap();
        peer.write_u32(bytes.len() as u32 + 1).await.unwrap();
        peer.write_u8(kind).await.unwrap();
        peer.write_all(&bytes).await.unwrap();
    }

    async fn status(peer: &mut DuplexStream, id: u32, status_code: StatusCode) {
        reply(
            peer,
            101,
            Status {
                id,
                status_code,
                error_message: String::new(),
                language_tag: String::new(),
            },
        )
        .await;
    }

    async fn init_and_open(peer: &mut DuplexStream, flags: OpenFlags) {
        assert!(matches!(request(peer).await, Packet::Init(_)));
        reply(peer, 2, Version::new()).await;
        let Packet::Open(open) = request(peer).await else {
            panic!("expected OPEN")
        };
        assert_eq!(open.pflags.bits(), flags.bits());
        reply(
            peer,
            102,
            Handle {
                id: open.id,
                handle: "file".into(),
            },
        )
        .await;
    }

    #[tokio::test]
    async fn verification_waits_for_a_late_read_reply_before_close() {
        let (stream, mut peer) = tokio::io::duplex(128 * 1024);
        let client = async {
            let bulk = BulkSession::initialize(stream).await.unwrap();
            let handle = bulk.open("file", OpenFlags::READ).await.unwrap();
            let result = bulk
                .verify_read(
                    &handle,
                    2 * DEFAULT_REQUEST as usize,
                    tokio::time::Instant::now() + Duration::from_secs(10),
                    &CancellationToken::new(),
                    |_, _| false,
                )
                .await;
            bulk.finish(handle, false).await.unwrap();
            assert!(matches!(result, Ok(false)));
        };
        let server = async {
            init_and_open(&mut peer, OpenFlags::READ).await;
            let Packet::Read(first) = request(&mut peer).await else {
                panic!("expected READ")
            };
            let Packet::Read(second) = request(&mut peer).await else {
                panic!("expected READ")
            };
            reply(
                &mut peer,
                103,
                Data {
                    id: first.id,
                    data: vec![0; first.len as usize],
                },
            )
            .await;
            assert!(
                tokio::time::timeout(Duration::from_millis(2200), request(&mut peer))
                    .await
                    .is_err(),
                "CLOSE was sent while a verification READ was pending"
            );
            status(&mut peer, second.id, StatusCode::Eof).await;
            let Packet::Close(close) = request(&mut peer).await else {
                panic!("expected CLOSE")
            };
            status(&mut peer, close.id, StatusCode::Ok).await;
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(client, server);
        })
        .await
        .unwrap();
    }

    fn fixture() -> Vec<u8> {
        (0..WINDOW * DEFAULT_REQUEST as usize)
            .map(|i| ((i / 29) % 251) as u8)
            .collect()
    }

    #[tokio::test]
    async fn download_pipelines_one_handle_and_reassembles_short_out_of_order_reads() {
        let (stream, mut peer) = tokio::io::duplex(128 * 1024);
        let expected = fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("download");
        let bytes = Cell::new(0);
        let client = async {
            let bulk = BulkSession::initialize(stream).await.unwrap();
            let handle = bulk.open("/file", OpenFlags::READ).await.unwrap();
            let mut file = tokio::fs::File::create(&path).await.unwrap();
            bulk.download(
                &handle,
                &mut file,
                Some(expected.len() as u64),
                &CancellationToken::new(),
                |n| bytes.set(bytes.get() + n),
            )
            .await
            .unwrap();
            file.flush().await.unwrap();
            bulk.finish(handle, false).await.unwrap();
        };
        let server = async {
            init_and_open(&mut peer, OpenFlags::READ).await;
            let mut window = Vec::new();
            // Do not acknowledge anything until the full window has arrived.
            for index in 0..WINDOW {
                let Packet::Read(read) = request(&mut peer).await else {
                    panic!("expected READ")
                };
                assert_eq!(read.handle.as_bytes(), b"file");
                assert_eq!(read.offset, index as u64 * DEFAULT_REQUEST);
                assert_eq!(read.len, DEFAULT_REQUEST as u32);
                window.push(read);
            }
            for read in window.into_iter().rev() {
                let start = read.offset as usize;
                let len = if start == 0 { 17 } else { read.len as usize };
                reply(
                    &mut peer,
                    103,
                    Data {
                        id: read.id,
                        data: expected[start..start + len].to_vec(),
                    },
                )
                .await;
            }
            let mut retried = false;
            loop {
                match request(&mut peer).await {
                    Packet::Read(read) if read.offset == 17 => {
                        assert!(!retried);
                        retried = true;
                        assert_eq!(read.len, DEFAULT_REQUEST as u32 - 17);
                        reply(
                            &mut peer,
                            103,
                            Data {
                                id: read.id,
                                data: expected[17..DEFAULT_REQUEST as usize].to_vec(),
                            },
                        )
                        .await;
                    }
                    Packet::Read(read) => {
                        assert_eq!(read.offset, expected.len() as u64);
                        status(&mut peer, read.id, StatusCode::Eof).await;
                    }
                    Packet::Close(close) => {
                        assert!(retried);
                        status(&mut peer, close.id, StatusCode::Ok).await;
                        break;
                    }
                    packet => panic!("unexpected {packet:?}"),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(client, server);
        })
        .await
        .expect("read window did not complete");
        assert_eq!(bytes.get(), expected.len() as u64);
        assert_eq!(tokio::fs::read(path).await.unwrap(), expected);
    }

    #[tokio::test]
    async fn upload_pipelines_writes_at_distinct_offsets_before_acknowledgment() {
        let (stream, mut peer) = tokio::io::duplex(128 * 1024);
        let expected = fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("upload");
        tokio::fs::write(&path, &expected).await.unwrap();
        let bytes = Cell::new(0);
        let flags = OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE;
        let client = async {
            let bulk = BulkSession::initialize(stream).await.unwrap();
            let handle = bulk.open("/file", flags).await.unwrap();
            let file = tokio::fs::File::open(path).await.unwrap();
            bulk.upload(&handle, file, &CancellationToken::new(), |n| {
                bytes.set(bytes.get() + n)
            })
            .await
            .unwrap();
            bulk.finish(handle, true).await.unwrap();
        };
        let server = async {
            init_and_open(&mut peer, flags).await;
            let mut ids = Vec::new();
            for index in 0..WINDOW {
                let Packet::Write(write) = request(&mut peer).await else {
                    panic!("expected WRITE")
                };
                let start = index * DEFAULT_REQUEST as usize;
                assert_eq!(write.handle.as_bytes(), b"file");
                assert_eq!(write.offset, start as u64);
                assert_eq!(
                    write.data,
                    &expected[start..start + DEFAULT_REQUEST as usize]
                );
                ids.push(write.id);
            }
            assert_eq!(bytes.get(), 0);
            for id in ids.into_iter().rev() {
                status(&mut peer, id, StatusCode::Ok).await;
            }
            let Packet::Close(close) = request(&mut peer).await else {
                panic!("expected CLOSE")
            };
            assert_eq!(bytes.get(), expected.len() as u64);
            status(&mut peer, close.id, StatusCode::Ok).await;
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(client, server);
        })
        .await
        .expect("write window did not complete");
    }

    // Give the client a chance to fail before we release a held server reply.
    async fn assert_not_finished(done: &Cell<bool>, phase: &str) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!done.get(), "transfer finished before {phase}");
    }

    async fn cancel_open_file(writing: bool) {
        use super::super::{
            download_open_file, upload_open_file, Progress, TransferFile, UPLOAD_FLAGS,
        };

        let (stream, mut peer) = tokio::io::duplex(128 * 1024);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        if writing {
            let mut contents = fixture();
            contents.extend(fixture());
            tokio::fs::write(&path, contents).await.unwrap();
        }
        let flags = if writing {
            UPLOAD_FLAGS
        } else {
            OpenFlags::READ
        };
        let cancel = CancellationToken::new();
        let done = Cell::new(false);
        let client = async {
            let bulk = BulkSession::initialize(stream).await.unwrap();
            let handle = bulk.open("/file", flags).await.unwrap();
            let file = TransferFile::Pipeline(&bulk, handle);
            let channel = tauri::ipc::Channel::new(|_| Ok(()));
            let progress = Progress::new(&channel, uuid::Uuid::nil(), 0);
            let result = if writing {
                upload_open_file(
                    file,
                    tokio::fs::File::open(&path).await.unwrap(),
                    &progress,
                    &cancel,
                )
                .await
            } else {
                download_open_file(file, &path, None, &progress, &cancel).await
            };
            done.set(true);
            result
        };
        let server = async {
            init_and_open(&mut peer, flags).await;
            let mut ids = Vec::new();
            for _ in 0..WINDOW {
                let packet = request(&mut peer).await;
                assert!(matches!(
                    (&packet, writing),
                    (Packet::Write(_), true) | (Packet::Read(_), false)
                ));
                ids.push(packet.get_request_id());
            }
            cancel.cancel();
            assert!(
                tokio::time::timeout(Duration::from_millis(20), peer.read_u8())
                    .await
                    .is_err(),
                "client sent additional requests before the in-flight replies arrived"
            );
            assert!(
                !done.get(),
                "transfer finished before pending requests were acknowledged"
            );
            for id in ids {
                status(
                    &mut peer,
                    id,
                    if writing {
                        StatusCode::Ok
                    } else {
                        StatusCode::Eof
                    },
                )
                .await;
            }
            let Packet::Close(close) = request(&mut peer).await else {
                panic!("expected CLOSE, not another data request")
            };
            assert_eq!(close.handle.as_bytes(), b"file");
            assert_not_finished(&done, "CLOSE was acknowledged").await;
            status(&mut peer, close.id, StatusCode::Ok).await;
            // The dedicated subsystem is now done; not even a queued write may follow CLOSE.
            let mut extra = [0; 1];
            assert_eq!(peer.read(&mut extra).await.unwrap(), 0);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(client, server)
        })
        .await
        .expect("cancel did not drain and close the handle");
        assert!(
            matches!(result, Err(AppError::TransferCancelled)),
            "{result:?}"
        );
        assert_eq!(path.exists(), writing);
    }

    #[tokio::test]
    async fn cancelled_upload_drains_writes_and_closes_before_returning() {
        cancel_open_file(true).await;
    }

    #[tokio::test]
    async fn cancelled_download_drains_reads_and_closes_before_returning() {
        cancel_open_file(false).await;
    }

    #[tokio::test]
    async fn unacknowledged_writes_time_out_and_still_attempt_close() {
        use super::super::{upload_open_file, Progress, TransferFile, UPLOAD_FLAGS};

        let (stream, mut peer) = tokio::io::duplex(128 * 1024);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        tokio::fs::write(&path, fixture()).await.unwrap();
        let cancel = CancellationToken::new();
        let client = async {
            let bulk = BulkSession::initialize(stream).await.unwrap();
            let handle = bulk.open("/file", UPLOAD_FLAGS).await.unwrap();
            let channel = tauri::ipc::Channel::new(|_| Ok(()));
            let progress = Progress::new(&channel, uuid::Uuid::nil(), 0);
            upload_open_file(
                TransferFile::Pipeline(&bulk, handle),
                tokio::fs::File::open(path).await.unwrap(),
                &progress,
                &cancel,
            )
            .await
        };
        let server = async {
            init_and_open(&mut peer, UPLOAD_FLAGS).await;
            for _ in 0..WINDOW {
                assert!(matches!(request(&mut peer).await, Packet::Write(_)));
            }
            cancel.cancel();
            // The server never acknowledges any WRITE requests.
            let Packet::Close(close) = request(&mut peer).await else {
                panic!("expected CLOSE")
            };
            assert_eq!(close.handle.as_bytes(), b"file");
            status(&mut peer, close.id, StatusCode::Ok).await;
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(client, server)
        })
        .await
        .expect("drain timeout did not lead to CLOSE");
        assert!(
            matches!(result, Err(AppError::Sftp(ref error)) if error == "Timed out draining in-flight SFTP requests")
        );
    }

    async fn download_close_event(create_fails: bool, cancel_during_close: bool) {
        use super::super::{download_open_file, finish_transfer, Progress, TransferFile};

        let (stream, mut peer) = tokio::io::duplex(128 * 1024);
        let dir = tempfile::tempdir().unwrap();
        let path = if create_fails {
            dir.path().to_path_buf()
        } else {
            dir.path().join("download")
        };
        let cancel = CancellationToken::new();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let channel = tauri::ipc::Channel::new({
            let events = events.clone();
            move |body| {
                let tauri::ipc::InvokeResponseBody::Json(body) = body else {
                    panic!("expected JSON")
                };
                events
                    .lock()
                    .unwrap()
                    .push(serde_json::from_str::<serde_json::Value>(&body).unwrap());
                Ok(())
            }
        });
        let id = uuid::Uuid::nil();
        let done = Cell::new(false);
        let client = async {
            let bulk = BulkSession::initialize(stream).await.unwrap();
            let handle = bulk.open("/file", OpenFlags::READ).await.unwrap();
            let progress = Progress::new(&channel, id, 0);
            let result = download_open_file(
                TransferFile::Pipeline(&bulk, handle),
                &path,
                Some(0),
                &progress,
                &cancel,
            )
            .await;
            done.set(true);
            finish_transfer(result, id, &channel)
        };
        let server = async {
            init_and_open(&mut peer, OpenFlags::READ).await;
            if !create_fails {
                let Packet::Read(read) = request(&mut peer).await else {
                    panic!("expected READ")
                };
                status(&mut peer, read.id, StatusCode::Eof).await;
            }
            let Packet::Close(close) = request(&mut peer).await else {
                panic!("expected CLOSE")
            };
            assert_eq!(close.handle.as_bytes(), b"file");
            if cancel_during_close {
                cancel.cancel();
                assert_not_finished(&done, "CLOSE was acknowledged").await;
            }
            status(
                &mut peer,
                close.id,
                if create_fails || cancel_during_close {
                    StatusCode::Ok
                } else {
                    StatusCode::PermissionDenied
                },
            )
            .await;
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(client, server)
        })
        .await
        .expect("download did not close its handle");
        let error = result.unwrap_err();
        if create_fails {
            assert!(matches!(error, AppError::Io(_)));
            assert!(path.is_dir());
        } else if cancel_during_close {
            assert!(matches!(error, AppError::TransferCancelled));
            assert!(!path.exists());
        } else {
            assert!(matches!(error, AppError::Sftp(_)));
            assert!(error.to_string().contains("Permission denied"));
        }
        assert_eq!(
            *events.lock().unwrap(),
            [serde_json::json!({
                "event": "failed", "data": { "transferId": id, "error": error.to_string() }
            })]
        );
    }

    #[tokio::test]
    async fn local_create_failure_closes_the_open_remote_handle() {
        download_close_event(true, false).await;
    }

    #[tokio::test]
    async fn download_close_error_emits_failed_not_completed() {
        download_close_event(false, false).await;
    }

    #[tokio::test]
    async fn cancel_during_download_close_waits_for_ack_and_emits_failed() {
        download_close_event(false, true).await;
    }
}

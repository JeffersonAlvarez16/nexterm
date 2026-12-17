//! Bounded per-handle SFTP transfers. russh-sftp 2.1.1's high-level `File`
//! only polls one read/write future at a time and keeps its handle private.

use std::sync::Arc;

use futures_util::{stream, StreamExt, TryStreamExt};
use russh_sftp::client::{error::Error, rawsession::Limits, RawSftpSession};
use russh_sftp::extensions;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::error::AppError;
use crate::ssh::session::{ssh_request, SSH_REQUEST_TIMEOUT};
use crate::state::SharedSshHandle;

use super::open_sftp_stream;

const WINDOW: usize = 16;
const DEFAULT_REQUEST: u64 = 32 * 1024;
const MAX_REQUEST: u64 = 64 * 1024;
const FOLDER_FILES: u64 = 3;

pub(super) struct BulkSession {
    session: RawSftpSession,
    read_len: u32,
    write_len: usize,
    write_packet_budget: u64,
    parallel_files: usize,
    fsync: bool,
}

fn sftp_error(operation: &str) -> impl FnOnce(Error) -> AppError + '_ {
    move |error| AppError::Sftp(format!("{operation}: {error}"))
}

impl BulkSession {
    /// Use a transfer-scoped subsystem; browsing and other consumers keep the
    /// shared high-level session. Servers that disallow another channel keep
    /// using that original session, rather than failing the transfer.
    pub(super) async fn try_open(ssh: &SharedSshHandle, cancel: &CancellationToken) -> Result<Option<Self>, AppError> {
        let opened = ssh_request(cancel, SSH_REQUEST_TIMEOUT, async {
            Self::initialize(open_sftp_stream(ssh, cancel).await?).await
        }).await;
        match opened {
            Ok(session) => Ok(Some(session)),
            Err(_) if cancel.is_cancelled() => Err(AppError::TransferCancelled),
            Err(error) => {
                tracing::debug!("Using sequential SFTP fallback: {error}");
                Ok(None)
            }
        }
    }

    async fn initialize(stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static) -> Result<Self, AppError> {
        let mut session = RawSftpSession::new(stream);
        let version = session.init().await.map_err(sftp_error("Failed to initialize SFTP transfer channel"))?;
        session.set_timeout(30).await;
        let mut limits = Limits::default();
        let mut packet_len = None;
        if version.extensions.get(extensions::LIMITS).is_some_and(|value| value == "1") {
            let advertised = session.limits().await.map_err(sftp_error("Failed to negotiate SFTP limits"))?;
            packet_len = (advertised.max_packet_len > 0).then_some(advertised.max_packet_len);
            limits = Limits::from(advertised);
        }
        // Leave space in advertised packets for protocol headers; WRITE also
        // includes the handle, so the exact write payload is computed at OPEN.
        let read_len = limits.read_len.unwrap_or(DEFAULT_REQUEST).min(MAX_REQUEST)
            .min(packet_len.unwrap_or(u64::MAX).saturating_sub(16)).max(1) as u32;
        let write_len = limits.write_len.unwrap_or(DEFAULT_REQUEST).min(MAX_REQUEST) as usize;
        let write_packet_budget = packet_len.unwrap_or(u64::MAX).saturating_sub(25);
        let parallel_files = limits.open_handles.unwrap_or(FOLDER_FILES).min(FOLDER_FILES) as usize;
        session.set_limits(Arc::new(limits));
        Ok(Self {
            session, read_len, write_len, write_packet_budget, parallel_files,
            fsync: version.extensions.get(extensions::FSYNC).is_some_and(|value| value == "1"),
        })
    }

    pub(super) fn parallel_files(&self) -> usize { self.parallel_files }

    pub(super) async fn open(&self, path: &str, flags: OpenFlags) -> Result<String, Error> {
        Ok(self.session.open(path, flags, FileAttributes::empty()).await?.handle)
    }

    pub(super) async fn finish(&self, handle: String, writing: bool) -> Result<(), Error> {
        let sync = if writing && self.fsync { self.session.fsync(handle.as_str()).await.map(|_| ()) } else { Ok(()) };
        let close = self.session.close(handle).await;
        sync.and(close.map(|_| ()))
    }

    async fn read_range(&self, handle: &str, start: u64) -> Result<Vec<u8>, AppError> {
        let mut data = Vec::new();
        while data.len() < self.read_len as usize {
            let remaining = self.read_len - data.len() as u32;
            match self.session.read(handle, start + data.len() as u64, remaining).await {
                Ok(response) if response.data.len() > remaining as usize => {
                    return Err(AppError::Sftp("Server returned more SFTP data than requested".into()));
                }
                Ok(response) if response.data.is_empty() => break,
                Ok(response) if data.is_empty() && response.data.len() == remaining as usize => return Ok(response.data),
                Ok(response) => data.extend_from_slice(&response.data),
                Err(Error::Status(status)) if status.status_code == StatusCode::Eof => break,
                Err(error) => return Err(sftp_error("Failed to read from remote file")(error)),
            }
        }
        Ok(data)
    }

    pub(super) async fn download(&self, handle: &str, local: &mut tokio::fs::File, size_hint: Option<u64>, progress: impl Fn(u64)) -> Result<(), AppError> {
        // Consume the first EOF in offset order even if replies are reordered.
        // Restrict speculation for small files; a stale size never truncates a file.
        let step = self.read_len as u64;
        let mut offset = 0;
        let max_ranges = u64::MAX / step;
        let mut range_count = size_hint.map_or(max_ranges, |size| (size / step).saturating_add(1).min(max_ranges));
        loop {
            let ranges = stream::iter(0..range_count)
                .map(move |index| self.read_range(handle, offset + index * step))
                .buffered(WINDOW);
            tokio::pin!(ranges);
            while let Some(data) = ranges.try_next().await? {
                if !data.is_empty() {
                    local.write_all(&data).await.map_err(AppError::Io)?;
                    progress(data.len() as u64);
                }
                if data.len() < self.read_len as usize { return Ok(()); }
            }
            // The file grew beyond the last speculative range. Read to EOF.
            offset = offset.checked_add(range_count.saturating_mul(step))
                .ok_or_else(|| AppError::Sftp("SFTP file offset overflow".into()))?;
            range_count = (u64::MAX - offset) / step;
            if range_count == 0 { return Err(AppError::Sftp("SFTP file offset overflow".into())); }
        }
    }

    pub(super) async fn upload(&self, handle: &str, local: tokio::fs::File, progress: impl Fn(u64)) -> Result<(), AppError> {
        let len = (self.write_len as u64).min(self.write_packet_budget.saturating_sub(handle.len() as u64)).max(1) as usize;
        let chunks = stream::try_unfold((local, 0u64), move |(mut local, offset): (tokio::fs::File, u64)| async move {
            let mut data = vec![0; len];
            let n = local.read(&mut data).await.map_err(AppError::Io)?;
            if n == 0 { return Ok(None); }
            data.truncate(n);
            Ok(Some(((offset, data), (local, offset + n as u64))))
        });
        let writes = chunks.map_ok(|(offset, data)| async move {
            let n = data.len() as u64;
            self.session.write(handle, offset, data).await.map_err(sftp_error("Failed to write to remote file"))?;
            Ok::<_, AppError>(n)
        }).try_buffer_unordered(WINDOW);
        tokio::pin!(writes);
        while let Some(acknowledged) = writes.try_next().await? { progress(acknowledged); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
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
        reply(peer, 101, Status {
            id, status_code, error_message: String::new(), language_tag: String::new(),
        }).await;
    }

    async fn init_and_open(peer: &mut DuplexStream, flags: OpenFlags) {
        assert!(matches!(request(peer).await, Packet::Init(_)));
        reply(peer, 2, Version::new()).await;
        let Packet::Open(open) = request(peer).await else { panic!("expected OPEN") };
        assert_eq!(open.pflags.bits(), flags.bits());
        reply(peer, 102, Handle { id: open.id, handle: "file".into() }).await;
    }

    fn fixture() -> Vec<u8> {
        (0..WINDOW * DEFAULT_REQUEST as usize).map(|i| ((i / 29) % 251) as u8).collect()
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
            bulk.download(&handle, &mut file, Some(expected.len() as u64), |n| bytes.set(bytes.get() + n))
                .await.unwrap();
            file.flush().await.unwrap();
            bulk.finish(handle, false).await.unwrap();
        };
        let server = async {
            init_and_open(&mut peer, OpenFlags::READ).await;
            let mut window = Vec::new();
            // Do not acknowledge anything until the full window has arrived.
            for index in 0..WINDOW {
                let Packet::Read(read) = request(&mut peer).await else { panic!("expected READ") };
                assert_eq!(read.handle, "file");
                assert_eq!(read.offset, index as u64 * DEFAULT_REQUEST);
                assert_eq!(read.len, DEFAULT_REQUEST as u32);
                window.push(read);
            }
            for read in window.into_iter().rev() {
                let start = read.offset as usize;
                let len = if start == 0 { 17 } else { read.len as usize };
                reply(&mut peer, 103, Data { id: read.id, data: expected[start..start + len].to_vec() }).await;
            }
            let mut retried = false;
            loop {
                match request(&mut peer).await {
                    Packet::Read(read) if read.offset == 17 => {
                        assert!(!retried);
                        retried = true;
                        assert_eq!(read.len, DEFAULT_REQUEST as u32 - 17);
                        reply(&mut peer, 103, Data { id: read.id, data: expected[17..DEFAULT_REQUEST as usize].to_vec() }).await;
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
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(client, server); })
            .await.expect("read window did not complete");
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
            bulk.upload(&handle, file, |n| bytes.set(bytes.get() + n)).await.unwrap();
            bulk.finish(handle, true).await.unwrap();
        };
        let server = async {
            init_and_open(&mut peer, flags).await;
            let mut ids = Vec::new();
            for index in 0..WINDOW {
                let Packet::Write(write) = request(&mut peer).await else { panic!("expected WRITE") };
                let start = index * DEFAULT_REQUEST as usize;
                assert_eq!(write.handle, "file");
                assert_eq!(write.offset, start as u64);
                assert_eq!(write.data, &expected[start..start + DEFAULT_REQUEST as usize]);
                ids.push(write.id);
            }
            assert_eq!(bytes.get(), 0);
            for id in ids.into_iter().rev() {
                status(&mut peer, id, StatusCode::Ok).await;
            }
            let Packet::Close(close) = request(&mut peer).await else { panic!("expected CLOSE") };
            assert_eq!(bytes.get(), expected.len() as u64);
            status(&mut peer, close.id, StatusCode::Ok).await;
        };
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(client, server); })
            .await.expect("write window did not complete");
    }
}

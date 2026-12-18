//! Desktop directory browsing: its own SFTP channel, bounded reads and IPC batches.

use std::{collections::BTreeMap, future::Future, sync::Weak};

use super::*;
use futures_util::stream::{self, FuturesOrdered};
use russh_sftp::client::{error::Error, RawSftpSession};
use russh_sftp::protocol::{FileAttributes, FileType as RemoteFileType, StatusCode};
use tokio::sync::{oneshot, OwnedSemaphorePermit, Semaphore, TryAcquireError};

const READDIR_WINDOW: usize = 16;
const STAT_WINDOW: usize = 8;
pub(crate) const BATCH_SIZE: usize = 1_024;

pub(super) fn normalize_path(path: &str) -> String {
    // Do not collapse `..`: its meaning may depend on symlink traversal.
    let mut normal = String::with_capacity(path.len());
    for component in path.split('/').filter(|part| !part.is_empty()) {
        if !normal.is_empty() || path.starts_with('/') {
            normal.push('/');
        }
        normal.push_str(component);
    }
    if normal.is_empty() && path.starts_with('/') {
        normal.push('/');
    }
    normal
}

type SshChannel = russh::Channel<russh::client::Msg>;
type OpeningSlot = (Weak<crate::state::SessionSsh>, Weak<Semaphore>);

fn opening_slot(ssh: &SharedSshHandle) -> Arc<Semaphore> {
    static SLOTS: Mutex<BTreeMap<usize, OpeningSlot>> = Mutex::new(BTreeMap::new());
    let mut slots = SLOTS.lock().unwrap();
    slots.retain(|_, (_, slot)| slot.strong_count() > 0);
    let key = Arc::as_ptr(ssh) as usize;
    if let Some(slot) = slots.get(&key).and_then(|(_, permit)| permit.upgrade()) {
        return slot;
    }
    let slot = Arc::new(Semaphore::new(1));
    slots.insert(key, (Arc::downgrade(ssh), Arc::downgrade(&slot)));
    slot
}

pub(super) struct ListingChannel {
    channel: Option<SshChannel>,
    permit: Option<OwnedSemaphorePermit>,
}

impl Drop for ListingChannel {
    fn drop(&mut self) {
        if let Some(channel) = self.channel.take() {
            let permit = self.permit.take();
            tokio::spawn(async move {
                // Keep the opening slot until CLOSE has been queued.
                let _permit = permit;
                let _ = channel.close().await;
            });
        }
    }
}

// russh only constructs the receiver when channel_open_session observes the
// server's confirmation. Keep polling the wire request if the listing stops
// waiting, but allow only one such pending open per connection.
pub(super) async fn acquire_listing_channel<F>(
    slot: Arc<Semaphore>,
    request: impl FnOnce(CancellationToken) -> F + Send + 'static,
) -> Result<ListingChannel, AppError>
where
    F: Future<Output = Result<SshChannel, AppError>> + Send + 'static,
{
    let permit = slot.try_acquire_owned().map_err(|error| match error {
        TryAcquireError::NoPermits => {
            AppError::Sftp("Dedicated SFTP listing channel is busy".into())
        }
        TryAcquireError::Closed => AppError::NotConnected,
    })?;
    let (send, receive) = oneshot::channel();
    let abandoned = CancellationToken::new();
    let _abandon_on_drop = abandoned.clone().drop_guard();
    tokio::spawn(async move {
        if abandoned.is_cancelled() {
            return;
        }
        let result = request(abandoned).await.map(|channel| ListingChannel {
            channel: Some(channel),
            permit: Some(permit),
        });
        // The guard closes a late channel both here and if a successfully
        // queued result is discarded when the receiver is cancelled.
        let _ = send.send(result);
    });
    receive.await.map_err(|_| AppError::NotConnected)?
}

pub(crate) async fn open(
    ssh: &SharedSshHandle,
    cancel: &CancellationToken,
) -> Result<RawSftpSession, AppError> {
    let slot = opening_slot(ssh);
    let ssh = ssh.clone();
    ssh_request(cancel, SSH_REQUEST_TIMEOUT, async {
        let mut opened = acquire_listing_channel(slot, move |abandoned| async move {
            let ssh = tokio::select! {
                biased;
                _ = abandoned.cancelled() => return Err(AppError::NotConnected),
                ssh = ssh.read() => ssh,
            };
            // russh 0.50.4 borrows the handle until CHANNEL_OPEN completes.
            // Keep this read lock to close late confirmations; if the peer
            // never replies, it can remain held until the transport closes.
            ssh.channel_open_session().await.map_err(AppError::Ssh)
        })
        .await?;
        opened
            .channel
            .as_ref()
            .unwrap()
            .request_subsystem(true, "sftp")
            .await
            .map_err(|err| AppError::Sftp(format!("Failed to request SFTP subsystem: {err}")))?;
        let stream = opened.channel.take().unwrap().into_stream();
        drop(opened);
        initialize(stream).await
    })
    .await
}

pub(super) async fn initialize(
    transport: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
) -> Result<RawSftpSession, AppError> {
    let session = RawSftpSession::new(transport);
    session
        .init()
        .await
        .map_err(|err| AppError::Sftp(format!("Failed to initialize SFTP listing: {err}")))?;
    session.set_timeout(30).await;
    Ok(session)
}

#[derive(Default)]
struct Timing {
    readdir: Duration,
    metadata: Duration,
    symlinks: usize,
    entries: usize,
    reads: usize,
}

impl Timing {
    fn report(&self, request_id: uuid::Uuid, mode: &str, successful: bool) {
        tracing::info!(target: crate::SFTP_LISTING_LOG_TARGET, %request_id, mode, successful,
            entries = self.entries, readdir_replies = self.reads, symlinks = self.symlinks,
            readdir_ms = self.readdir.as_millis() as u64, metadata_ms = self.metadata.as_millis() as u64,
            "SFTP listing read phases");
    }
}

pub(crate) trait BatchSink: Send {
    fn send_batch(
        &mut self,
        entries: Vec<FileEntry>,
    ) -> impl Future<Output = Result<(), AppError>> + Send;
}

#[derive(Clone, Copy)]
enum Lookup<'a> {
    Raw(&'a RawSftpSession),
    Shared(&'a SftpSession),
}

impl Lookup<'_> {
    async fn stat(self, path: String) -> Result<FileAttributes, Error> {
        match self {
            Self::Raw(session) => session.stat(path).await.map(|response| response.attrs),
            Self::Shared(session) => session.metadata(path).await,
        }
    }
}

async fn emit_batch(
    mut entries: Vec<FileEntry>,
    lookup: Lookup<'_>,
    sink: &mut impl BatchSink,
    timing: &mut Timing,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let start = Instant::now();
    {
        let links: Vec<_> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.file_type == FileType::Symlink)
            .map(|(index, entry)| (index, entry.path.clone()))
            .collect();
        let results = stream::iter(links.into_iter().map(|(index, path)| async move {
            if cancel.is_cancelled() {
                return None;
            }
            let target = match lookup.stat(path).await {
                Ok(attrs) if attrs.file_type().is_dir() => "directory",
                Ok(_) => "file",
                Err(_) => "broken",
            };
            Some((index, target))
        }))
        .buffer_unordered(STAT_WINDOW);
        futures_util::pin_mut!(results);
        while let Some(result) = results.next().await {
            if let Some((index, target)) = result {
                timing.symlinks += 1;
                entries[index].link_target = Some(target.to_owned());
            }
        }
    }
    timing.metadata += start.elapsed();
    if cancel.is_cancelled() {
        return Err(AppError::TransferCancelled);
    }
    timing.entries += entries.len();
    sink.send_batch(entries).await
}

fn is_entry(name: &str) -> bool {
    name != "." && name != ".."
}

fn list_error(path: &str, error: Error) -> AppError {
    AppError::Sftp(format!("Failed to list directory '{path}': {error}"))
}

pub(crate) async fn stream_raw(
    session: RawSftpSession,
    path: &str,
    request_id: uuid::Uuid,
    cancel: &CancellationToken,
    sink: &mut impl BatchSink,
) -> Result<(), AppError> {
    let mut timing = Timing::default();
    let path = normalize_path(path);
    let result = cancellable(cancel, read_raw(&session, &path, cancel, sink, &mut timing)).await;
    // Dropping this private subsystem closes the stream even with unanswered
    // read-only requests. Never abort a shared subsystem to cancel a listing.
    drop(session);
    timing.report(request_id, "pipelined", result.is_ok());
    result
}

async fn read_raw(
    session: &RawSftpSession,
    path: &str,
    cancel: &CancellationToken,
    sink: &mut impl BatchSink,
    timing: &mut Timing,
) -> Result<(), AppError> {
    let start = Instant::now();
    let opened = session.opendir(path).await;
    timing.readdir += start.elapsed();
    let handle = opened.map_err(|e| list_error(path, e))?.handle;
    let mut pending = FuturesOrdered::new();
    let mut eof = false;
    let mut batch = Vec::with_capacity(BATCH_SIZE);
    let mut first = true;
    let lookup = Lookup::Raw(session);

    loop {
        // Consume replies in request order. Once EOF arrives, drain the rest of
        // the window without replenishing it, and only then send CLOSE.
        while !eof && pending.len() < READDIR_WINDOW {
            pending.push_back(session.readdir(handle.as_str()));
        }
        let start = Instant::now();
        let reply = pending.next().await;
        timing.readdir += start.elapsed();
        match reply {
            Some(Ok(page)) => {
                timing.reads += 1;
                for file in page
                    .files
                    .into_iter()
                    .filter(|file| is_entry(&file.filename))
                {
                    let entry_path = remote_join(path, &file.filename);
                    let file_type = match file.attrs.file_type() {
                        RemoteFileType::Dir => FileType::Directory,
                        RemoteFileType::Symlink => FileType::Symlink,
                        RemoteFileType::File => FileType::File,
                        RemoteFileType::Other => FileType::Other,
                    };
                    let mut entry = attrs_to_file_entry(file.filename, entry_path, &file.attrs);
                    // READDIR type is a POSIX mode field, not independent bits.
                    // Match the high-level listing for special files as well.
                    if entry.file_type != file_type {
                        entry.permissions_str =
                            format_unix_permissions(entry.permissions, &file_type);
                        entry.file_type = file_type;
                    }
                    batch.push(entry);
                    if batch.len() == BATCH_SIZE {
                        let entries = std::mem::replace(&mut batch, Vec::with_capacity(BATCH_SIZE));
                        emit_batch(entries, lookup, sink, timing, cancel).await?;
                        first = false;
                    }
                }
                // Do not wait for a full IPC batch to display the first rows.
                if first && !batch.is_empty() {
                    let entries = std::mem::replace(&mut batch, Vec::with_capacity(BATCH_SIZE));
                    emit_batch(entries, lookup, sink, timing, cancel).await?;
                    first = false;
                }
            }
            Some(Err(Error::Status(status))) if status.status_code == StatusCode::Eof => eof = true,
            Some(Err(error)) => return Err(list_error(path, error)),
            None => break,
        }
    }
    let start = Instant::now();
    let closed = session.close(handle.clone()).await;
    timing.readdir += start.elapsed();
    closed.map_err(|e| list_error(path, e))?;
    if !batch.is_empty() {
        emit_batch(batch, lookup, sink, timing, cancel).await?;
    }
    Ok(())
}

pub(crate) async fn stream_shared(
    session: Arc<SftpSession>,
    path: &str,
    request_id: uuid::Uuid,
    cancel: &CancellationToken,
    sink: &mut impl BatchSink,
) -> Result<(), AppError> {
    let mut timing = Timing::default();
    let path = normalize_path(path);
    let start = Instant::now();
    let read = {
        let session = session.clone();
        let path = path.clone();
        // Compatibility fallback: the high-level session hides its raw reader.
        // Cancellation stops delivery, not this READDIR walk. Overlapping calls
        // may still enumerate independently until the shared session can use
        // the raw reader without changing other session consumers.
        tokio::spawn(async move { session.read_dir(path).await })
    };
    let listing = cancellable(cancel, async {
        read.await
            .map_err(|_| AppError::Sftp("SFTP directory read stopped".into()))?
            .map_err(|err| list_error(&path, err))
    })
    .await;
    timing.readdir = start.elapsed();
    let result = async {
        let mut entries = listing?.map(|entry| dir_entry_to_file_entry(&entry, &path));
        let lookup = Lookup::Shared(&session);
        loop {
            let batch: Vec<_> = entries.by_ref().take(BATCH_SIZE).collect();
            if batch.is_empty() {
                break;
            }
            // Let the at-most-eight in-flight STAT replies drain on the shared
            // channel; no new requests are queued once navigation cancels.
            emit_batch(batch, lookup, sink, &mut timing, cancel).await?;
        }
        Ok(())
    }
    .await;
    timing.report(request_id, "shared", result.is_ok());
    result
}

//! Save one already-validated payload, independently of ordinary SFTP uploads.
use std::time::Duration;

use chrono::Utc;
use futures_util::{stream::FuturesUnordered, StreamExt};
use russh_sftp::{
    client::{error::Error, RawSftpSession},
    protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode},
};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use super::{
    bulk::{BulkSession, ReadError},
    is_no_such_file,
    overwrite::{self, FileStamp},
    EXCLUSIVE_WRITE,
};

pub type ContentHash = [u8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct SavedMetadata {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// Unix permission and special bits, excluding the file type.
    pub mode: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct MetadataChange {
    pub file: SavedMetadata,
    pub backup: SavedMetadata,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Confirmations {
    /// Authorize only this exact remote version at the start of an attempt.
    pub allow_remote_change: Option<ContentHash>,
    /// Authorize only the exact resulting metadata for both files.
    pub allow_metadata_change: Option<MetadataChange>,
}

pub struct Replacement<'a> {
    pub path: &'a str,
    /// Canonical target observed when opening, if the caller recorded it.
    pub opened_canonical_path: Option<&'a str>,
    pub opened: &'a [u8],
    pub new: &'a [u8],
    pub confirmations: Confirmations,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPaths {
    pub destination: String,
    /// Where the requested path now resolves if it moved during publication.
    pub current_link_target: Option<String>,
    pub temporary: Option<String>,
    pub backup: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// Explicit permission denial. Generic SFTP v3 FAILURE is `Other`.
    PermissionOrSpace,
    TooLarge,
    NotRegularFile,
    Other,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Saved {
        backup_path: String,
    },
    RemoteChanged {
        path: String,
        /// Absent if a stable regular-file version could not be observed.
        sha256: Option<ContentHash>,
        link_moved: bool,
        backup_path: Option<String>,
    },
    MetadataNotPreserved {
        path: String,
        detail: String,
        change: MetadataChange,
        /// False if the observed state must not be published even on confirmation.
        can_confirm: bool,
    },
    Failed {
        path: String,
        kind: FailureKind,
        detail: String,
    },
    Cancelled {
        path: String,
        backup_path: Option<String>,
    },
    /// Do not blindly retry. Check the destination and any reported artifacts.
    Uncertain {
        paths: RecoveryPaths,
        detail: String,
    },
}

/// D3's archive limit. There is at most one additional full-file buffer.
pub const MAX_BYTES: usize = 200 * 1024 * 1024;
const PREPARE_TIME: Duration = Duration::from_secs(20 * 60);
const RECOVERY_READ_BASE: Duration = Duration::from_secs(2 * 60);
const RECOVERY_READ_MAX: Duration = Duration::from_secs(20 * 60);
const RECOVERY_PER_BLOCK: Duration = Duration::from_millis(50);
const PUBLISH_VERIFY_TIME: Duration = Duration::from_secs(10 * 60);
const BACKUP_NAMES: u32 = 100;
const MODE_BITS: u32 = 0o7777;
const PRIVATE_MODE: u32 = 0o600;
const WRITE_WINDOW: usize = 16;

// Budget for a slow server even if it only processes one negotiated READ
// block per round trip. The base covers metadata calls, EOF and short reads.
fn recovery_read_time(bulk: &BulkSession, bytes: usize) -> Duration {
    let blocks = bytes.div_ceil(bulk.read_len() as usize);
    RECOVERY_READ_BASE
        .saturating_add(
            RECOVERY_PER_BLOCK.saturating_mul(u32::try_from(blocks).unwrap_or(u32::MAX)),
        )
        .min(RECOVERY_READ_MAX)
}

/// Save using a dedicated, open SSH SFTP subsystem stream (before SFTP INIT).
/// The caller verifies the archive before calling; this function verifies the
/// bytes over SFTP. Progress reports increments for acknowledged new-payload
/// writes, excluding the backup. Await the result even if cancelling: dropping
/// the future cannot recall a sent SFTP request or complete cleanup.
pub async fn replace(
    channel: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    input: Replacement<'_>,
    progress: impl FnMut(u64) + Send,
    cancel: &CancellationToken,
) -> Outcome {
    let budget = Budget::new(cancel, PREPARE_TIME);
    let mut attempt = Attempt::new(input.path);
    let result = async {
        budget.check()?;
        if input.opened.len().max(input.new.len()) > MAX_BYTES {
            return Err(Fault::TooLarge);
        }
        let bulk = super::cancellable(cancel, async {
            tokio::time::timeout(Duration::from_secs(30), BulkSession::initialize(channel))
                .await
                .map_err(|_| crate::error::AppError::Sftp("Timed out negotiating SFTP".into()))?
        })
        .await
        .map_err(|error| match error {
            crate::error::AppError::TransferCancelled => Fault::Cancelled,
            _ => Fault::other(error.to_string()),
        })?;
        let result = save(&bulk, &input, &mut attempt, &budget, progress).await;
        if let Err(fault) = result {
            return Err(attempt.clean_up(&bulk, fault).await);
        }
        result
    }
    .await;
    match result {
        Ok(backup_path) => Outcome::Saved { backup_path },
        Err(fault) => attempt.outcome(fault),
    }
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static TEST_CLOCK: std::sync::Arc<std::sync::atomic::AtomicU64>;
}

fn budget_now() -> Instant {
    let now = Instant::now();
    #[cfg(test)]
    if let Ok(seconds) =
        TEST_CLOCK.try_with(|clock| clock.load(std::sync::atomic::Ordering::Relaxed))
    {
        return now + Duration::from_secs(seconds);
    }
    now
}

struct Budget<'a> {
    cancel: &'a CancellationToken,
    deadline: Instant,
}

impl<'a> Budget<'a> {
    fn new(cancel: &'a CancellationToken, time: Duration) -> Self {
        Self {
            cancel,
            deadline: budget_now() + time,
        }
    }

    fn check(&self) -> Result<(), Fault> {
        super::check_transfer_cancelled(self.cancel).map_err(|_| Fault::Cancelled)?;
        if budget_now() >= self.deadline {
            return Err(Fault::other(
                "Timed out preparing or verifying the replacement",
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
enum Fault {
    Changed {
        sha256: Option<ContentHash>,
        link_moved: bool,
    },
    Metadata {
        detail: String,
        change: MetadataChange,
        can_confirm: bool,
    },
    NotRegular,
    TooLarge,
    Cancelled,
    Failed(FailureKind, String),
    Uncertain(String),
}

impl Fault {
    fn other(detail: impl Into<String>) -> Self {
        Self::Failed(FailureKind::Other, detail.into())
    }

    fn changed(sha256: Option<ContentHash>, link_moved: bool) -> Self {
        Self::Changed { sha256, link_moved }
    }

    fn sftp(operation: &str, path: &str, error: Error) -> Self {
        let kind = if matches!(&error, Error::Status(s) if s.status_code == StatusCode::PermissionDenied)
        {
            FailureKind::PermissionOrSpace
        } else {
            FailureKind::Other
        };
        Self::Failed(kind, format!("{operation} '{path}': {error}"))
    }

    fn detail(&self) -> &str {
        match self {
            Self::Changed { .. } => "The remote file changed",
            Self::Metadata { detail, .. } | Self::Failed(_, detail) | Self::Uncertain(detail) => {
                detail
            }
            Self::NotRegular => "Destination is not a regular file",
            Self::TooLarge => "File exceeds the 200 MiB save limit",
            Self::Cancelled => "Save cancelled",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Content {
    size: usize,
    sha256: ContentHash,
}

impl Content {
    fn of(bytes: &[u8]) -> Self {
        Self {
            size: bytes.len(),
            sha256: Sha256::digest(bytes).into(),
        }
    }
}

#[derive(Clone, Copy)]
struct Evidence {
    stamp: FileStamp,
    content: Content,
}

impl Evidence {
    async fn verify(
        self,
        bulk: &BulkSession,
        path: &str,
        budget: &Budget<'_>,
    ) -> Result<bool, Fault> {
        self.verify_with_close(bulk, path, budget, true).await
    }

    async fn verify_with_close(
        self,
        bulk: &BulkSession,
        path: &str,
        budget: &Budget<'_>,
        require_close: bool,
    ) -> Result<bool, Fault> {
        let mut hash = Sha256::new();
        let read = inspect(
            bulk,
            path,
            self.stamp,
            self.content.size,
            budget,
            require_close,
            |_, data| {
                hash.update(data);
                true
            },
        )
        .await?;
        Ok(read && ContentHash::from(hash.finalize()) == self.content.sha256)
    }
}

struct Artifact {
    path: String,
    evidence: Option<Evidence>,
    complete: bool,
}

impl Artifact {
    fn new(path: String) -> Self {
        Self {
            path,
            evidence: None,
            complete: false,
        }
    }

    async fn verified(&self, bulk: &BulkSession, budget: &Budget<'_>) -> Result<bool, Fault> {
        match self.evidence {
            Some(proof) => proof.verify(bulk, &self.path, budget).await,
            None => Ok(false),
        }
    }

    async fn removal_check(&self, bulk: &BulkSession, budget: &Budget<'_>) -> RemovalCheck {
        if let Some(proof) = self.evidence {
            // This handle was opened only to read. An explicit rejection of
            // CLOSE does not alter the bytes we read or authorize any write.
            if matches!(
                proof
                    .verify_with_close(bulk, &self.path, budget, false)
                    .await,
                Ok(true)
            ) {
                return RemovalCheck::Matching(proof);
            }
        }
        if overwrite::absent(bulk.raw(), &self.path).await {
            RemovalCheck::Absent
        } else {
            RemovalCheck::Unknown
        }
    }
}

enum RemovalCheck {
    Matching(Evidence),
    Absent,
    Unknown,
}

struct Attempt {
    destination: String,
    current_link_target: Option<String>,
    stage: Option<Artifact>,
    backup: Option<Artifact>,
    keep_stage: bool,
    keep_backup: bool,
}

impl Attempt {
    fn new(path: &str) -> Self {
        Self {
            destination: path.into(),
            current_link_target: None,
            stage: None,
            backup: None,
            keep_stage: false,
            keep_backup: false,
        }
    }

    async fn clean_up(&mut self, bulk: &BulkSession, fault: Fault) -> Fault {
        let cancel = CancellationToken::new();
        let stage_bytes = self
            .stage
            .as_ref()
            .filter(|_| !self.keep_stage)
            .and_then(|stage| stage.evidence)
            .map_or(0, |proof| proof.content.size);
        let backup_bytes = self
            .backup
            .as_ref()
            .filter(|_| !self.keep_backup)
            .map_or(0, |backup| {
                backup.evidence.map_or(0, |proof| {
                    proof.content.size * if backup.complete { 2 } else { 1 }
                })
            });
        let budget = Budget::new(
            &cancel,
            recovery_read_time(bulk, stage_bytes + backup_bytes),
        );
        let mut uncertain = false;
        let raw = bulk.raw();
        if let Some(stage) = self.stage.as_ref().filter(|_| !self.keep_stage) {
            let removed = match stage.removal_check(bulk, &budget).await {
                RemovalCheck::Matching(proof) => {
                    !overwrite::cleanup_stage(raw, &stage.path, Some(proof.stamp)).await
                }
                RemovalCheck::Absent => true,
                RemovalCheck::Unknown => false,
            };
            if removed {
                self.stage = None;
            } else {
                uncertain = true;
            }
        }
        if let Some(backup) = self.backup.as_ref().filter(|_| !self.keep_backup) {
            match backup.removal_check(bulk, &budget).await {
                RemovalCheck::Absent => self.backup = None,
                RemovalCheck::Unknown => uncertain = true,
                RemovalCheck::Matching(proof) => {
                    let removable = if backup.complete {
                        // Read the destination immediately before cleanup; the
                        // presence or stamp of a regular file is not evidence
                        // that the backed-up version still exists there.
                        match observe(bulk, &self.destination, &budget, |_, _| {}).await {
                            Ok(observed) => {
                                let original_exists = observed.is_some_and(|original| {
                                    original.proof.content == proof.content
                                });
                                if !original_exists
                                    && !matches!(fault, Fault::Changed { .. } | Fault::Cancelled)
                                {
                                    uncertain = true;
                                }
                                original_exists
                            }
                            Err(_) => {
                                uncertain = true;
                                false
                            }
                        }
                    } else {
                        // An incomplete copy is not our only complete recovery file.
                        true
                    };
                    if removable {
                        if overwrite::cleanup_stage(raw, &backup.path, Some(proof.stamp)).await {
                            uncertain = true;
                        } else {
                            self.backup = None;
                        }
                    }
                }
            }
        }
        if uncertain {
            Fault::Uncertain(format!(
                "{}; could not safely confirm cleanup of remote artifacts",
                fault.detail()
            ))
        } else {
            fault
        }
    }

    fn outcome(self, fault: Fault) -> Outcome {
        let path = self.destination;
        let backup_path = self.backup.map(|item| item.path);
        match fault {
            Fault::Changed { sha256, link_moved } => Outcome::RemoteChanged {
                path,
                sha256,
                link_moved,
                backup_path,
            },
            Fault::Metadata {
                detail,
                change,
                can_confirm,
            } => Outcome::MetadataNotPreserved {
                path,
                detail,
                change,
                can_confirm,
            },
            Fault::Cancelled => Outcome::Cancelled { path, backup_path },
            Fault::Uncertain(detail) => Outcome::Uncertain {
                paths: RecoveryPaths {
                    destination: path,
                    current_link_target: self.current_link_target,
                    temporary: self.stage.map(|item| item.path),
                    backup: backup_path,
                },
                detail,
            },
            Fault::Failed(kind, detail) => Outcome::Failed { path, kind, detail },
            Fault::TooLarge | Fault::NotRegular => Outcome::Failed {
                path,
                kind: if matches!(fault, Fault::TooLarge) {
                    FailureKind::TooLarge
                } else {
                    FailureKind::NotRegularFile
                },
                detail: fault.detail().into(),
            },
        }
    }
}

async fn resolve(raw: &RawSftpSession, path: &str) -> Result<String, Fault> {
    let reply = raw.realpath(path).await.map_err(|error| {
        if is_no_such_file(&error) {
            Fault::changed(None, false)
        } else {
            Fault::sftp("Resolve", path, error)
        }
    })?;
    if let [file] = reply.files.as_slice() {
        if let Ok(resolved) = std::str::from_utf8(file.filename.as_bytes()) {
            if resolved.starts_with('/') && !resolved.ends_with('/') && !resolved.contains('\0') {
                return Ok(resolved.into());
            }
        }
    }
    Err(Fault::other(format!(
        "No usable canonical remote pathname for '{path}'"
    )))
}

/// Refuse an oversized LSTAT/FSTAT before reading, and require a regular file
/// with enough attributes to detect changes and guard cleanup.
fn snapshot(attrs: &FileAttributes) -> Result<(FileStamp, usize), Fault> {
    if attrs
        .permissions
        .is_some_and(|mode| mode & 0o170000 != 0o100000)
    {
        return Err(Fault::NotRegular);
    }
    let stamp = FileStamp::from_attrs(attrs)
        .ok_or_else(|| Fault::other("Missing regular-file metadata"))?;
    let size = attrs.size.expect("file stamp includes size");
    if size > MAX_BYTES as u64 {
        return Err(Fault::TooLarge);
    }
    Ok((stamp, size as usize))
}

/// Consume at most the stamped length plus an EOF probe. An early EOF or extra
/// byte is a mismatch, even when the server previously reported the right size.
async fn read_content(
    bulk: &BulkSession,
    path: &str,
    handle: &SftpHandle,
    size: usize,
    budget: &Budget<'_>,
    mut accept: impl FnMut(usize, &[u8]) -> bool,
) -> Result<bool, Fault> {
    budget.check()?;
    let deadline = Instant::now() + budget.deadline.saturating_duration_since(budget_now());
    let read = bulk
        .verify_read(handle, size, deadline, budget.cancel, |offset, data| {
            budget.check().is_ok() && accept(offset, data)
        })
        .await
        .map_err(|error| match error {
            ReadError::Cancelled => Fault::Cancelled,
            ReadError::Deadline => Fault::other(format!("Timed out reading '{path}'")),
            ReadError::Drain => {
                Fault::other(format!("Could not drain verification reads for '{path}'"))
            }
            ReadError::OversizedReply => Fault::other(format!(
                "Server returned more data than requested for '{path}'"
            )),
            ReadError::Sftp(error) => Fault::sftp("Read", path, error),
        })?;
    budget.check()?;
    Ok(read)
}

async fn inspect(
    bulk: &BulkSession,
    path: &str,
    stamp: FileStamp,
    size: usize,
    budget: &Budget<'_>,
    require_close: bool,
    accept: impl FnMut(usize, &[u8]) -> bool,
) -> Result<bool, Fault> {
    budget.check()?;
    let handle = match bulk
        .open_with_attrs(path, OpenFlags::READ, FileAttributes::empty())
        .await
    {
        Ok(handle) => handle,
        Err(error) if is_no_such_file(&error) => return Ok(false),
        Err(error) => return Err(Fault::sftp("Open for verification", path, error)),
    };
    let result = async {
        budget.check()?;
        let attrs = bulk
            .fstat(&handle)
            .await
            .map_err(|error| Fault::sftp("Stat open file", path, error))?;
        if FileStamp::from_attrs(&attrs) != Some(stamp) {
            return Ok(false);
        }
        if !read_content(bulk, path, &handle, size, budget, accept).await? {
            return Ok(false);
        }
        let attrs = bulk
            .fstat(&handle)
            .await
            .map_err(|error| Fault::sftp("Restat open file", path, error))?;
        Ok(FileStamp::from_attrs(&attrs) == Some(stamp))
    }
    .await;
    let close = bulk.finish(handle, false).await;
    let matched = result?;
    if let Err(error) = close {
        if require_close || overwrite::uncertain(&error) {
            return Err(Fault::sftp("Close verified file", path, error));
        }
    }
    budget.check()?;
    if !matched {
        return Ok(false);
    }
    lstat_matches(bulk.raw(), path, stamp).await
}

async fn lstat_matches(raw: &RawSftpSession, path: &str, stamp: FileStamp) -> Result<bool, Fault> {
    match raw.lstat(path).await {
        Ok(reply) => Ok(FileStamp::from_attrs(&reply.attrs) == Some(stamp)),
        Err(error) if is_no_such_file(&error) => Ok(false),
        Err(error) => Err(Fault::sftp("Verify pathname", path, error)),
    }
}

struct Observation {
    attrs: FileAttributes,
    proof: Evidence,
}

/// Observe the named file under a fresh stamp. Unlike validating a known
/// artifact, this can identify a new version with different attributes.
async fn observe(
    bulk: &BulkSession,
    path: &str,
    budget: &Budget<'_>,
    mut consume: impl FnMut(usize, &[u8]),
) -> Result<Option<Observation>, Fault> {
    budget.check()?;
    let raw = bulk.raw();
    let attrs = match raw.lstat(path).await {
        Ok(reply) => reply.attrs,
        Err(error) if is_no_such_file(&error) => return Ok(None),
        Err(error) => return Err(Fault::sftp("Stat for observation", path, error)),
    };
    let (stamp, size) = snapshot(&attrs)?;
    let mut hash = Sha256::new();
    let stable = inspect(bulk, path, stamp, size, budget, true, |_, data| {
        consume(size, data);
        hash.update(data);
        true
    })
    .await?;
    if stable {
        Ok(Some(Observation {
            attrs,
            proof: Evidence {
                stamp,
                content: Content {
                    size,
                    sha256: hash.finalize().into(),
                },
            },
        }))
    } else if overwrite::absent(raw, path).await {
        Ok(None)
    } else {
        Err(Fault::Uncertain(format!(
            "Could not read a stable version of '{path}'"
        )))
    }
}

async fn current_hash(bulk: &BulkSession, path: &str, budget: &Budget<'_>) -> Option<ContentHash> {
    observe(bulk, path, budget, |_, _| {})
        .await
        .ok()
        .flatten()
        .map(|observed| observed.proof.content.sha256)
}

struct Copies<'a> {
    bulk: &'a BulkSession,
    original: SavedMetadata,
    budget: &'a Budget<'a>,
}

impl Copies<'_> {
    async fn create(
        &self,
        tracked: &mut Option<Artifact>,
        path: String,
        bytes: &[u8],
        expected: Content,
        mut progress: impl FnMut(u64),
    ) -> Result<bool, Fault> {
        self.budget.check()?;
        let bulk = self.bulk;
        let raw = bulk.raw();
        let handle = match bulk
            .open_with_attrs(
                &path,
                EXCLUSIVE_WRITE | OpenFlags::READ,
                permissions(PRIVATE_MODE),
            )
            .await
        {
            Ok(handle) => handle,
            Err(error) if overwrite::uncertain(&error) => {
                *tracked = Some(Artifact::new(path.clone()));
                return Err(Fault::sftp("Create exclusive private file", &path, error));
            }
            Err(error) => {
                if raw.lstat(&path).await.is_ok() {
                    return Ok(false);
                }
                return Err(Fault::sftp("Create exclusive private file", &path, error));
            }
        };
        let artifact = tracked.insert(Artifact::new(path.clone()));
        let mut write_unsettled = false;
        let result = async {
            let attrs = self.attrs(&path, &handle).await?;
            snapshot(&attrs)?;
            if SavedMetadata::from(&attrs).mode & !PRIVATE_MODE != 0 {
                return Err(Fault::other(format!(
                    "Exclusive file '{path}' was not created private"
                )));
            }
            self.write_copy(&path, &handle, bytes, &mut progress, &mut write_unsettled)
                .await?;
            let (stamp, size) = snapshot(&self.attrs(&path, &handle).await?)?;
            if size != expected.size {
                return Err(Fault::other(format!(
                    "Write did not produce the expected length for '{path}'"
                )));
            }
            // Record the expected version after all WRITE statuses, not an
            // observed hash. Both finalization and cleanup read and compare
            // it before trusting the copy. This avoids an immediate duplicate
            // of the full private read just before changing its metadata.
            artifact.evidence = Some(Evidence {
                stamp,
                content: expected,
            });
            artifact.complete = true;
            self.budget.check()
        }
        .await;
        if result.is_err() && !write_unsettled && artifact.evidence.is_none() {
            // A failed write can leave a prefix behind. Fingerprint the known
            // handle, without confusing the partial copy with a recovery copy.
            let cancel = CancellationToken::new();
            let recovery = Budget::new(&cancel, recovery_read_time(bulk, expected.size));
            if let Ok(proof) = self.capture(&path, &handle, &recovery).await {
                artifact.complete = proof.content == expected;
                artifact.evidence = Some(proof);
            }
        }
        let close = bulk
            .finish(handle, result.is_ok())
            .await
            .map_err(|error| Fault::sftp("Finish", &path, error));
        result?;
        close?;
        self.budget.check()?;
        Ok(true)
    }

    async fn write_copy(
        &self,
        path: &str,
        handle: &SftpHandle,
        bytes: &[u8],
        progress: &mut impl FnMut(u64),
        unsettled: &mut bool,
    ) -> Result<(), Fault> {
        let stop = CancellationToken::new();
        let stop = &stop;
        let mut pending = FuturesUnordered::new();
        let mut chunks = bytes.chunks(self.bulk.write_len(handle));
        let mut offset = 0_u64;
        let mut fault = None;
        loop {
            if fault.is_none() {
                fault = self.budget.check().err();
            }
            if fault.is_some() {
                stop.cancel();
            } else {
                while pending.len() < WRITE_WINDOW {
                    let Some(chunk) = chunks.next() else { break };
                    let at = offset;
                    offset += chunk.len() as u64;
                    pending.push(async move {
                        // An unpolled future has not sent anything yet. Do not
                        // start it if a different WRITE failed while it waited.
                        if stop.is_cancelled() || self.budget.check().is_err() {
                            return None;
                        }
                        Some(self.bulk.write_confirmed(handle, at, chunk.to_vec()).await)
                    });
                }
            }
            if pending.is_empty() {
                break;
            }
            let reply = if fault.is_some() {
                pending.next().await
            } else {
                tokio::select! {
                    biased;
                    _ = self.budget.cancel.cancelled() => continue,
                    _ = tokio::time::sleep_until(self.budget.deadline) => continue,
                    reply = pending.next() => reply,
                }
            };
            match reply.flatten() {
                Some(Ok(count)) if fault.is_none() => progress(count),
                Some(Err(error)) => {
                    *unsettled |= overwrite::uncertain(&error);
                    if fault.is_none() {
                        fault = Some(Fault::sftp("Write", path, error));
                    }
                }
                _ => {}
            }
        }
        // No issued request future was dropped. Only now may the caller stat,
        // close or clean up this artifact. Lost replies still mark it uncertain.
        fault.map_or(Ok(()), Err)
    }

    async fn attrs(&self, path: &str, handle: &SftpHandle) -> Result<FileAttributes, Fault> {
        self.bulk
            .fstat(handle)
            .await
            .map_err(|error| Fault::sftp("Stat open file", path, error))
    }

    async fn capture(
        &self,
        path: &str,
        handle: &SftpHandle,
        budget: &Budget<'_>,
    ) -> Result<Evidence, Fault> {
        budget.check()?;
        let (stamp, size) = snapshot(&self.attrs(path, handle).await?)?;
        let mut hash = Sha256::new();
        let read = read_content(self.bulk, path, handle, size, budget, |_, data| {
            hash.update(data);
            true
        })
        .await?;
        if !read || FileStamp::from_attrs(&self.attrs(path, handle).await?) != Some(stamp) {
            return Err(Fault::other(format!(
                "Could not read consistent bytes from '{path}'"
            )));
        }
        Ok(Evidence {
            stamp,
            content: Content {
                size,
                sha256: hash.finalize().into(),
            },
        })
    }

    async fn finalize(&self, file: &mut Artifact) -> Result<AppliedMetadata, Fault> {
        let bulk = self.bulk;
        self.budget.check()?;
        let handle = bulk
            .open_with_attrs(&file.path, OpenFlags::READ, FileAttributes::empty())
            .await
            .map_err(|error| Fault::sftp("Open for final metadata", &file.path, error))?;
        let result = async {
            let before = self.attrs(&file.path, &handle).await?;
            let expected = file.evidence.expect("verified private copy");
            let actual = self.capture(&file.path, &handle, self.budget).await?;
            if FileStamp::from_attrs(&before) != Some(expected.stamp)
                || actual.stamp != expected.stamp
                || actual.content != expected.content
            {
                return Err(Fault::Uncertain(format!(
                    "Private copy '{}' changed before setting its metadata",
                    file.path
                )));
            }
            self.set_metadata(file, &handle, SavedMetadata::from(&before))
                .await
        }
        .await;
        let close = bulk
            .finish(handle, false)
            .await
            .map_err(|error| Fault::sftp("Close after setting metadata", &file.path, error));
        let applied = result?;
        close?;
        Ok(applied)
    }

    async fn set_metadata(
        &self,
        file: &mut Artifact,
        handle: &SftpHandle,
        mut actual: SavedMetadata,
    ) -> Result<AppliedMetadata, Fault> {
        let original = self.original;
        let mut sealed = false;
        if !actual.same_identity(original) {
            if let Some((uid, gid)) = original.uid.zip(original.gid) {
                // Do not allow the eventual owner to read the stage before
                // final permissions are applied, including during chown.
                if actual.uid != Some(uid) && actual.mode != 0 {
                    actual = self.set_attrs(file, handle, permissions(0)).await?;
                    sealed = actual.mode == 0;
                }
                if actual.uid == Some(uid) || actual.mode == 0 {
                    let owner = FileAttributes {
                        uid: Some(uid),
                        gid: Some(gid),
                        ..FileAttributes::empty()
                    };
                    actual = self.set_attrs(file, handle, owner).await?;
                }
            }
        }
        let intended = actual.safe_mode(original);
        if actual.mode != intended {
            actual = self.set_attrs(file, handle, permissions(intended)).await?;
        }
        // Recompute from observed identity, not from assumed results of chown.
        let safe = !(sealed && actual.mode == 0) && actual.mode & !actual.safe_mode(original) == 0;
        Ok(AppliedMetadata { actual, safe })
    }

    async fn set_attrs(
        &self,
        file: &mut Artifact,
        handle: &SftpHandle,
        desired: FileAttributes,
    ) -> Result<SavedMetadata, Fault> {
        self.budget.check()?;
        if let Err(error) = self.bulk.raw().fsetstat(handle, desired).await {
            if overwrite::uncertain(&error) {
                return Err(Fault::sftp("Set metadata", &file.path, error));
            }
            // An explicit rejection can still have applied some attributes.
        }
        let observed = self.attrs(&file.path, handle).await?;
        let (stamp, size) = snapshot(&observed)?;
        let proof = file.evidence.as_mut().expect("verified private copy");
        if size != proof.content.size {
            return Err(Fault::Uncertain(format!(
                "Size changed while setting metadata of '{}'",
                file.path
            )));
        }
        proof.stamp = stamp;
        self.budget.check()?;
        Ok(SavedMetadata::from(&observed))
    }
}

impl From<&FileAttributes> for SavedMetadata {
    fn from(attrs: &FileAttributes) -> Self {
        Self {
            uid: attrs.uid,
            gid: attrs.gid,
            mode: attrs.permissions.expect("regular-file stamp includes mode") & MODE_BITS,
        }
    }
}

impl SavedMetadata {
    fn identity_known(self) -> bool {
        self.uid.is_some() && self.gid.is_some()
    }

    fn same_identity(self, original: Self) -> bool {
        self.identity_known() && (self.uid, self.gid) == (original.uid, original.gid)
    }

    fn safe_mode(self, original: Self) -> u32 {
        let mut mode = original.mode;
        if self.gid.is_none() || self.gid != original.gid {
            // Members of the old group may now fall into 'other'. They
            // must not inherit permissions previously denied to their class.
            mode &= !0o070;
            mode &= 0o7770 | ((original.mode >> 3) & 0o007);
        }
        if self.uid.is_none() || self.uid != original.uid {
            // The old owner may fall into either lower class. POSIX selects
            // a single class, so a lower class could originally allow more.
            let owner_bits = (original.mode >> 6) & 0o007;
            mode &= 0o7700 | (owner_bits << 3) | owner_bits;
        }
        if !self.same_identity(original) {
            mode &= !0o6000;
        }
        mode
    }
}

struct AppliedMetadata {
    actual: SavedMetadata,
    safe: bool,
}

fn permissions(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        ..FileAttributes::empty()
    }
}

fn check_metadata(
    original: SavedMetadata,
    stage: AppliedMetadata,
    backup: AppliedMetadata,
    confirmed: Option<MetadataChange>,
) -> Result<(), Fault> {
    let change = MetadataChange {
        file: stage.actual,
        backup: backup.actual,
    };
    let preserved = change
        == (MetadataChange {
            file: original,
            backup: original,
        })
        && original.identity_known();
    let identity_known = [original, change.file, change.backup]
        .into_iter()
        .all(SavedMetadata::identity_known);
    let can_confirm = identity_known && stage.safe && backup.safe;
    if can_confirm && confirmed.map_or(preserved, |approval| approval == change) {
        return Ok(());
    }
    let owner_access_reduced = [change.file, change.backup]
        .iter()
        .any(|attrs| original.mode & !attrs.mode & 0o700 != 0);
    let detail = if !identity_known {
        "The server did not report an owner or group needed to confirm these metadata changes"
    } else if !can_confirm {
        "The file or backup would keep the temporary seal or unsafe permissions; this cannot be confirmed"
    } else if owner_access_reduced {
        "The resulting permissions give the owner less access than the original"
    } else {
        "The resulting file or backup metadata differs from the original or the confirmed result"
    };
    Err(Fault::Metadata {
        detail: detail.into(),
        change,
        can_confirm,
    })
}

async fn save(
    bulk: &BulkSession,
    input: &Replacement<'_>,
    attempt: &mut Attempt,
    budget: &Budget<'_>,
    progress: impl FnMut(u64),
) -> Result<String, Fault> {
    let raw = bulk.raw();
    let path = resolve(raw, input.path).await?;
    attempt.destination.clone_from(&path);
    if input
        .opened_canonical_path
        .is_some_and(|opened| opened != path)
    {
        let hash = current_hash(bulk, &path, budget).await;
        budget.check()?;
        return Err(Fault::changed(hash, true));
    }
    let caps = bulk.rename_capabilities();
    if !caps.posix && !caps.plain_no_replace() {
        return Err(Fault::other(
            "Server does not advertise a known no-replace SFTP rename implementation",
        ));
    }
    let mut current = Vec::new();
    let observed = observe(bulk, &path, budget, |size, data| {
        if current.capacity() == 0 {
            current.reserve_exact(size);
        }
        current.extend_from_slice(data);
    })
    .await?
    .ok_or_else(|| Fault::changed(None, false))?;
    let original = observed.proof;
    let remote_accepted = input
        .confirmations
        .allow_remote_change
        .map_or(current == input.opened, |sha| {
            sha == original.content.sha256
        });
    if !remote_accepted {
        return Err(Fault::changed(Some(original.content.sha256), false));
    }
    let metadata = SavedMetadata::from(&observed.attrs);
    let copies = Copies {
        bulk,
        original: metadata,
        budget,
    };
    let staged = overwrite::sibling(&path, "save");
    if !copies
        .create(
            &mut attempt.stage,
            staged,
            input.new,
            Content::of(input.new),
            progress,
        )
        .await?
    {
        return Err(Fault::other(
            "Exclusive temporary filename is already in use",
        ));
    }
    let backup = prepare_backup(&copies, attempt, &path, &current, original.content).await?;
    let backup_metadata = match attempt.backup.as_mut() {
        Some(backup) => {
            let result = copies.finalize(backup).await?;
            // Read the finalized backup first; don't make the payload
            // accessible while reading and checking the backup.
            if result.safe {
                verify_copy(backup, bulk, budget).await?;
            }
            result
        }
        None => AppliedMetadata {
            actual: metadata,
            safe: true,
        },
    };
    // Keep the stage private through the original and backup checks, and
    // change its permissions only in the final pre-publication phase.
    let stage = attempt.stage.as_mut().expect("stage created");
    let stage_metadata = copies.finalize(stage).await?;
    check_metadata(
        metadata,
        stage_metadata,
        backup_metadata,
        input.confirmations.allow_metadata_change,
    )?;

    verify_copy(stage, bulk, budget).await?;

    // This is the last full read before publication. A writer could have
    // changed the destination without changing the stamp during either copy's
    // metadata checks and read-back.
    let second = observe(bulk, &path, budget, |_, _| {}).await?;
    check_link(bulk, input.path, &path, budget).await?;
    if !second.as_ref().is_some_and(|file| {
        file.proof.stamp == original.stamp && file.proof.content == original.content
    }) {
        return Err(Fault::changed(
            second.map(|file| file.proof.content.sha256),
            false,
        ));
    }
    if !stage
        .evidence
        .expect("stage verified")
        .stamp
        .matches(raw, &stage.path)
        .await
    {
        return Err(Fault::Uncertain(format!(
            "Temporary file '{}' changed before publication",
            stage.path
        )));
    }
    if let Some(artifact) = &attempt.backup {
        let proof = artifact.evidence.expect("backup verified");
        if !lstat_matches(raw, &artifact.path, proof.stamp).await? {
            return Err(Fault::Uncertain(format!(
                "Backup '{backup}' changed before publication"
            )));
        }
    } else if !overwrite::absent(raw, &backup).await {
        return Err(Fault::other(format!(
            "Backup name '{backup}' is no longer free"
        )));
    }

    let unchanged = lstat_matches(raw, &path, original.stamp).await?;
    // Resolve again after the final artifact checks, before sending a rename.
    check_link(bulk, input.path, &path, budget).await?;
    if !unchanged {
        return Err(Fault::changed(None, false));
    }
    budget.check()?;
    publish(bulk, input.path, attempt, original, backup).await
}

async fn check_link(
    bulk: &BulkSession,
    requested: &str,
    expected: &str,
    budget: &Budget<'_>,
) -> Result<(), Fault> {
    let resolved = resolve(bulk.raw(), requested).await?;
    if resolved != expected {
        let hash = current_hash(bulk, &resolved, budget).await;
        budget.check()?;
        return Err(Fault::changed(hash, true));
    }
    Ok(())
}

async fn verify_copy(
    file: &Artifact,
    bulk: &BulkSession,
    budget: &Budget<'_>,
) -> Result<(), Fault> {
    if file.verified(bulk, budget).await? {
        Ok(())
    } else {
        Err(Fault::Uncertain(format!(
            "Bytes or metadata of '{}' changed",
            file.path
        )))
    }
}

async fn prepare_backup(
    copies: &Copies<'_>,
    attempt: &mut Attempt,
    path: &str,
    current: &[u8],
    expected: Content,
) -> Result<String, Fault> {
    let bulk = copies.bulk;
    let stem = format!("{path}.nexterm-{}", Utc::now().format("%Y%m%d-%H%M%S"));
    for sequence in 0..BACKUP_NAMES {
        copies.budget.check()?;
        let candidate = if sequence == 0 {
            format!("{stem}.bak")
        } else {
            format!("{stem}-{sequence}.bak")
        };
        if bulk.rename_capabilities().posix {
            if copies
                .create(
                    &mut attempt.backup,
                    candidate.clone(),
                    current,
                    expected,
                    |_| {},
                )
                .await?
            {
                return Ok(candidate);
            }
        } else {
            match bulk.raw().lstat(&candidate).await {
                Err(error) if is_no_such_file(&error) => return Ok(candidate),
                Err(error) => return Err(Fault::sftp("Check backup name", &candidate, error)),
                Ok(_) => continue,
            }
        }
    }
    Err(Fault::other(format!(
        "All backup names for '{stem}' are in use"
    )))
}

async fn publish(
    bulk: &BulkSession,
    requested: &str,
    attempt: &mut Attempt,
    original: Evidence,
    backup: String,
) -> Result<String, Fault> {
    // No caller cancellation after this point, including between fallback renames.
    let raw = bulk.raw();
    let path = &attempt.destination;
    let stage = attempt.stage.as_ref().expect("stage created");
    let staged = stage.evidence.expect("stage verified");
    let atomic = bulk.rename_capabilities().posix;
    let cancel = CancellationToken::new();
    let recovery = Budget::new(&cancel, PUBLISH_VERIFY_TIME);
    if !atomic {
        // There is no protocol guarantee that an arbitrary server advertising
        // OpenSSH extensions actually implements v3 no-replace RENAME.
        let moved = raw.rename(path, &backup).await;
        if let Err(error) = &moved {
            if !overwrite::uncertain(error) {
                return Err(Fault::sftp(
                    "Move original to backup",
                    &backup,
                    error.clone(),
                ));
            }
        }
        attempt.keep_backup = true;
        attempt.backup = Some(Artifact {
            path: backup.clone(),
            evidence: Some(original),
            complete: true,
        });
        if let Err(error) = moved {
            let destination = original.verify(bulk, path, &recovery).await;
            let backed_up = original.verify(bulk, &backup, &recovery).await;
            if matches!(destination, Ok(false)) && matches!(backed_up, Ok(true)) {
                let fault = Fault::sftp("Lost reply moving original to backup", &backup, error);
                return Err(restore(bulk, attempt, original, &recovery, fault).await);
            }
            return Err(Fault::Uncertain(format!(
                "Lost reply moving '{path}' to its backup: {error}"
            )));
        }
        if !matches!(original.verify(bulk, &backup, &recovery).await, Ok(true))
            || !overwrite::absent(raw, path).await
        {
            return Err(Fault::Uncertain(
                "Could not read back the original at the backup path".into(),
            ));
        }
        if !matches!(stage.verified(bulk, &recovery).await, Ok(true)) {
            let fault = Fault::other(format!(
                "Temporary file '{}' changed before publishing",
                stage.path
            ));
            return Err(restore(bulk, attempt, original, &recovery, fault).await);
        }
    }

    let replied = if atomic {
        overwrite::posix_rename(raw, &stage.path, path).await
    } else {
        raw.rename(&stage.path, path).await.map(drop)
    };
    if let Err(error) = replied {
        if !overwrite::uncertain(&error) {
            let fault = Fault::sftp("Publish temporary file to", path, error);
            return Err(if atomic {
                fault
            } else {
                restore(bulk, attempt, original, &recovery, fault).await
            });
        }
    }
    attempt.keep_stage = true;
    attempt.keep_backup = true;

    // Even an acknowledged rename is not evidence about the destination's
    // contents. Read both names, and do not infer identity from a stamp alone.
    let new_matches = matches!(staged.verify(bulk, path, &recovery).await, Ok(true));
    let backup_matches = matches!(
        attempt
            .backup
            .as_ref()
            .expect("backup exists before publishing")
            .verified(bulk, &recovery)
            .await,
        Ok(true)
    );
    let stage_absent = overwrite::absent(raw, &stage.path).await;
    match resolve(raw, requested).await {
        Ok(now) if now != *path => {
            let detail = format!("'{requested}' moved from '{path}' to '{now}' during publication");
            attempt.current_link_target = Some(now);
            return Err(Fault::Uncertain(detail));
        }
        Err(fault) => {
            return Err(Fault::Uncertain(format!(
                "Could not resolve '{requested}' after publication to '{path}': {}",
                fault.detail()
            )))
        }
        _ => {}
    }
    if new_matches && backup_matches && stage_absent && staged.stamp.matches(raw, path).await {
        Ok(backup)
    } else {
        Err(Fault::Uncertain(format!(
            "Could not verify publication to '{path}' and its backup"
        )))
    }
}

async fn restore(
    bulk: &BulkSession,
    attempt: &mut Attempt,
    original: Evidence,
    budget: &Budget<'_>,
    failure: Fault,
) -> Fault {
    let raw = bulk.raw();
    let path = &attempt.destination;
    let backup = attempt
        .backup
        .as_ref()
        .expect("original moved before restoration");
    if matches!(backup.verified(bulk, budget).await, Ok(true))
        && overwrite::can_restore(raw, path, bulk.rename_capabilities()).await
    {
        let reply = raw.rename(&backup.path, path).await;
        if (reply.is_ok() || matches!(&reply, Err(error) if overwrite::uncertain(error)))
            && matches!(original.verify(bulk, path, budget).await, Ok(true))
            && overwrite::absent(raw, &backup.path).await
        {
            attempt.backup = None;
            return failure;
        }
    }
    Fault::Uncertain(format!(
        "{}; could not safely restore '{path}' from the backup",
        failure.detail()
    ))
}

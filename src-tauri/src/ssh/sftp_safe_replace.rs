//! Save one already-validated payload, independently of ordinary SFTP uploads.
use std::time::Duration;

use chrono::Utc;
use russh_sftp::{
    client::{error::Error, RawSftpSession},
    protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use super::{
    bulk::BulkSession,
    is_no_such_file,
    overwrite::{self, FileStamp},
    EXCLUSIVE_WRITE,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct Confirmations {
    /// Accept the server snapshot taken at the start of this attempt only.
    pub allow_remote_change: bool,
    pub allow_metadata_change: bool,
}

pub struct Replacement<'a> {
    pub path: &'a str,
    pub opened: &'a [u8],
    pub new: &'a [u8],
    pub confirmations: Confirmations,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPaths {
    pub destination: String,
    pub temporary: Option<String>,
    pub backup: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// SFTP v3 has no specific disk-full status. Servers can use generic FAILURE.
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
    },
    MetadataNotPreserved {
        path: String,
        detail: String,
    },
    Failed {
        path: String,
        kind: FailureKind,
        detail: String,
    },
    Cancelled {
        path: String,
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
const RECOVERY_READ_TIME: Duration = Duration::from_secs(2 * 60);
const BACKUP_NAMES: u32 = 100;
const MODE_BITS: u32 = 0o7777;
const PRIVATE_MODE: u32 = 0o600;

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
            return Err(attempt.clean_up(bulk.raw(), fault).await);
        }
        result
    }
    .await;
    match result {
        Ok(backup_path) => Outcome::Saved { backup_path },
        Err(fault) => attempt.outcome(fault),
    }
}

struct Budget<'a> {
    cancel: &'a CancellationToken,
    deadline: Instant,
}

impl<'a> Budget<'a> {
    fn new(cancel: &'a CancellationToken, time: Duration) -> Self {
        Self {
            cancel,
            deadline: Instant::now() + time,
        }
    }

    fn check(&self) -> Result<(), Fault> {
        super::check_transfer_cancelled(self.cancel).map_err(|_| Fault::Cancelled)?;
        if Instant::now() >= self.deadline {
            return Err(Fault::other(
                "Timed out preparing or verifying the replacement",
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
enum Fault {
    Changed,
    Metadata(String),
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

    fn sftp(operation: &str, path: &str, error: Error) -> Self {
        let kind = if matches!(&error, Error::Status(s) if matches!(s.status_code, StatusCode::PermissionDenied | StatusCode::Failure))
        {
            FailureKind::PermissionOrSpace
        } else {
            FailureKind::Other
        };
        Self::Failed(kind, format!("{operation} '{path}': {error}"))
    }

    fn detail(&self) -> &str {
        match self {
            Self::Changed => "The remote file changed",
            Self::Metadata(detail) | Self::Failed(_, detail) | Self::Uncertain(detail) => detail,
            Self::NotRegular => "Destination is not a regular file",
            Self::TooLarge => "File exceeds the 200 MiB save limit",
            Self::Cancelled => "Save cancelled",
        }
    }
}

struct Artifact {
    path: String,
    stamp: Option<FileStamp>,
}

impl Artifact {
    fn new(path: String) -> Self {
        Self { path, stamp: None }
    }

    async fn intact(&self, raw: &RawSftpSession) -> bool {
        match self.stamp {
            Some(stamp) => stamp.matches(raw, &self.path).await,
            None => false,
        }
    }
}

struct Attempt {
    destination: String,
    stage: Option<Artifact>,
    backup: Option<Artifact>,
    keep_stage: bool,
    keep_backup: bool,
}

impl Attempt {
    fn new(path: &str) -> Self {
        Self {
            destination: path.into(),
            stage: None,
            backup: None,
            keep_stage: false,
            keep_backup: false,
        }
    }

    async fn clean_up(&mut self, raw: &RawSftpSession, fault: Fault) -> Fault {
        let mut left_files = false;
        if let Some(stage) = &self.stage {
            if !self.keep_stage {
                if overwrite::cleanup_stage(raw, &stage.path, stage.stamp).await {
                    left_files = true;
                } else {
                    self.stage = None;
                }
            }
        }
        if let Some(backup) = &self.backup {
            if !self.keep_backup {
                // Do not remove a copy that might be the only remaining original.
                let destination_exists = raw
                    .lstat(&self.destination)
                    .await
                    .is_ok_and(|reply| FileStamp::from_attrs(&reply.attrs).is_some());
                if destination_exists
                    && !overwrite::cleanup_stage(raw, &backup.path, backup.stamp).await
                {
                    self.backup = None;
                } else {
                    left_files = true;
                }
            }
        }
        if left_files {
            Fault::Uncertain(format!(
                "{}; could not confirm cleanup of remote artifacts",
                fault.detail()
            ))
        } else {
            fault
        }
    }

    fn outcome(self, fault: Fault) -> Outcome {
        let path = self.destination;
        match fault {
            Fault::Changed => Outcome::RemoteChanged { path },
            Fault::Metadata(detail) => Outcome::MetadataNotPreserved { path, detail },
            Fault::Cancelled => Outcome::Cancelled { path },
            Fault::Uncertain(detail) => Outcome::Uncertain {
                paths: RecoveryPaths {
                    destination: path,
                    temporary: self.stage.map(|item| item.path),
                    backup: self.backup.map(|item| item.path),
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
            Fault::Changed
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
    let mut offset = 0;
    loop {
        budget.check()?;
        let remaining = size - offset;
        let len = remaining.clamp(1, bulk.read_len() as usize) as u32;
        let reply = bulk.raw().read(handle, offset as u64, len).await;
        budget.check()?;
        match reply {
            Ok(reply)
                if reply.data.len() <= remaining
                    && !reply.data.is_empty()
                    && reply.data.len() <= len as usize =>
            {
                if !accept(offset, &reply.data) {
                    return Ok(false);
                }
                offset += reply.data.len();
            }
            Ok(_) => return Ok(false),
            Err(Error::Status(status)) if status.status_code == StatusCode::Eof => {
                return Ok(remaining == 0)
            }
            Err(error) => return Err(Fault::sftp("Read", path, error)),
        }
    }
}

async fn inspect(
    bulk: &BulkSession,
    path: &str,
    stamp: FileStamp,
    size: usize,
    budget: &Budget<'_>,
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
    let close = bulk
        .finish(handle, false)
        .await
        .map_err(|error| Fault::sftp("Close verified file", path, error));
    let matched = result?;
    close?;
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

fn matches_bytes(expected: &[u8]) -> impl FnMut(usize, &[u8]) -> bool + '_ {
    |offset, data| expected.get(offset..offset + data.len()) == Some(data)
}

/// Form private, exclusive copies, keep the handle's last known stamp for
/// cleanup, and never trust WRITE enqueueing, a size alone, or CLOSE alone.
struct Copies<'a> {
    bulk: &'a BulkSession,
    original: &'a FileAttributes,
    budget: &'a Budget<'a>,
    allow_metadata_change: bool,
}

impl Copies<'_> {
    async fn create(
        &self,
        tracked: &mut Option<Artifact>,
        path: String,
        bytes: &[u8],
        mut progress: impl FnMut(u64),
    ) -> Result<bool, Fault> {
        self.budget.check()?;
        let bulk = self.bulk;
        let raw = bulk.raw();
        let attrs = FileAttributes {
            permissions: Some(PRIVATE_MODE),
            ..FileAttributes::empty()
        };
        let handle = match bulk
            .open_with_attrs(&path, EXCLUSIVE_WRITE | OpenFlags::READ, attrs)
            .await
        {
            Ok(handle) => handle,
            Err(error) if overwrite::uncertain(&error) => {
                // OPEN may have created a file. Without its handle, don't unlink it.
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
            let attrs = self.fstat(artifact, &handle).await?;
            if attrs.permissions.expect("file stamp includes mode") & MODE_BITS & !PRIVATE_MODE != 0
            {
                return Err(Fault::other(format!(
                    "Exclusive file '{path}' was not created private"
                )));
            }
            let mut offset = 0;
            for chunk in bytes.chunks(bulk.write_len(&handle)) {
                self.budget.check()?;
                let count = bulk
                    .write_confirmed(&handle, offset, chunk.to_vec())
                    .await
                    .map_err(|error| {
                        write_unsettled = overwrite::uncertain(&error);
                        Fault::sftp("Write", &path, error)
                    })?;
                offset += count;
                progress(count);
            }
            self.budget.check()?;
            let attrs = self.fstat(artifact, &handle).await?;
            if !artifact
                .stamp
                .is_some_and(|stamp| stamp.has_size(bytes.len() as u64))
                || !read_content(
                    bulk,
                    &path,
                    &handle,
                    bytes.len(),
                    self.budget,
                    matches_bytes(bytes),
                )
                .await?
            {
                return Err(Fault::other(format!("Read-back did not match '{path}'")));
            }
            self.set_metadata(artifact, &handle, attrs).await?;
            if !artifact
                .stamp
                .is_some_and(|stamp| stamp.has_size(bytes.len() as u64))
            {
                return Err(Fault::other(format!(
                    "Size changed while setting metadata of '{path}'"
                )));
            }
            Ok(())
        }
        .await;
        if result.is_err() && !write_unsettled {
            // A rejected WRITE may have written some bytes before failing.
            // Snapshot the actual handle, not whatever is now at the pathname.
            let _ = self.fstat(artifact, &handle).await;
        }
        let close = bulk
            .finish(handle, result.is_ok())
            .await
            .map_err(|error| Fault::sftp("Finish", &path, error));
        if write_unsettled {
            // No trustworthy snapshot after that WRITE, even if CLOSE replied.
            artifact.stamp = None;
        }
        result?;
        close?;
        self.budget.check()?;
        Ok(true)
    }

    async fn fstat(
        &self,
        file: &mut Artifact,
        handle: &SftpHandle,
    ) -> Result<FileAttributes, Fault> {
        let attrs = self
            .bulk
            .fstat(handle)
            .await
            .map_err(|error| Fault::sftp("Stat open file", &file.path, error))?;
        file.stamp = FileStamp::from_attrs(&attrs);
        if file.stamp.is_none() {
            return Err(Fault::other(format!("No usable stamp for '{}'", file.path)));
        }
        Ok(attrs)
    }

    async fn set_metadata(
        &self,
        file: &mut Artifact,
        handle: &SftpHandle,
        mut attrs: FileAttributes,
    ) -> Result<(), Fault> {
        let original = self.original;
        let same_owner = |attrs: &FileAttributes| {
            original.uid.is_some()
                && original.gid.is_some()
                && (attrs.uid, attrs.gid) == (original.uid, original.gid)
        };
        if !same_owner(&attrs) {
            let mut reason = "Server did not report both owner and group".into();
            if let Some((uid, gid)) = original.uid.zip(original.gid) {
                // 0600 is private while we own the copy. Revoke even owner access
                // before transferring it to another user; set the final mode last.
                let can_transfer = if attrs.uid != Some(uid) && mode_of(&attrs) != 0 {
                    let result;
                    (attrs, result) = self.set_attrs(file, handle, permissions(0)).await?;
                    reason = format!(
                        "cannot make the copy inaccessible before changing owner: {}",
                        status_detail(&result)
                    );
                    mode_of(&attrs) == 0
                } else {
                    true
                };
                if can_transfer {
                    let owner = FileAttributes {
                        uid: Some(uid),
                        gid: Some(gid),
                        ..FileAttributes::empty()
                    };
                    let result;
                    (attrs, result) = self.set_attrs(file, handle, owner).await?;
                    reason = status_detail(&result);
                }
            }
            if !same_owner(&attrs) && !self.allow_metadata_change {
                return Err(Fault::Metadata(format!(
                    "Cannot keep owner and group of '{}': {reason}",
                    file.path
                )));
            }
        }
        let mode = mode_of(original);
        if mode_of(&attrs) != mode {
            let result;
            (attrs, result) = self.set_attrs(file, handle, permissions(mode)).await?;
            // Confirmation can accept a different mode, but not grant broader
            // group/other access or special bits than on the original.
            if mode_of(&attrs) != mode
                && (!self.allow_metadata_change || mode_of(&attrs) & !mode & 0o7077 != 0)
            {
                return Err(Fault::Metadata(format!(
                    "Cannot keep mode of '{}': {}",
                    file.path,
                    status_detail(&result)
                )));
            }
        }
        if !self.allow_metadata_change && !same_owner(&attrs) {
            return Err(Fault::Metadata(format!(
                "Owner or group changed when setting mode of '{}'",
                file.path
            )));
        }
        Ok(())
    }

    async fn set_attrs(
        &self,
        file: &mut Artifact,
        handle: &SftpHandle,
        desired: FileAttributes,
    ) -> Result<(FileAttributes, Result<(), Error>), Fault> {
        self.budget.check()?;
        let result = self.bulk.raw().fsetstat(handle, desired).await.map(drop);
        // Confirmation can accept an explicit refusal, not an in-flight change.
        if let Err(error) = &result {
            if overwrite::uncertain(error) {
                return Err(Fault::sftp("Set metadata", &file.path, error.clone()));
            }
        }
        let observed = self.fstat(file, handle).await?;
        self.budget.check()?;
        Ok((observed, result))
    }
}

fn mode_of(attrs: &FileAttributes) -> u32 {
    attrs.permissions.expect("file stamp includes mode") & MODE_BITS
}

fn permissions(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        ..FileAttributes::empty()
    }
}

fn status_detail(result: &Result<(), Error>) -> String {
    match result {
        Ok(()) => "server did not apply the requested attributes".into(),
        Err(error) => error.to_string(),
    }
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
    budget.check()?;
    let attrs = raw
        .lstat(&path)
        .await
        .map_err(|error| {
            if is_no_such_file(&error) {
                Fault::Changed
            } else {
                Fault::sftp("Stat destination", &path, error)
            }
        })?
        .attrs;
    let (original, size) = snapshot(&attrs)?;
    let mut current = Vec::with_capacity(size);
    if !inspect(bulk, &path, original, size, budget, |_, chunk| {
        current.extend_from_slice(chunk);
        true
    })
    .await?
        || (current != input.opened && !input.confirmations.allow_remote_change)
    {
        return Err(Fault::Changed);
    }
    let copies = Copies {
        bulk,
        original: &attrs,
        budget,
        allow_metadata_change: input.confirmations.allow_metadata_change,
    };
    let staged = overwrite::sibling(&path, "save");
    if !copies
        .create(&mut attempt.stage, staged, input.new, progress)
        .await?
    {
        return Err(Fault::other(
            "Exclusive temporary filename is already in use",
        ));
    }
    let atomic = bulk.rename_capabilities().posix;
    let stem = format!("{path}.nexterm-{}", Utc::now().format("%Y%m%d-%H%M%S"));
    let mut selected = None;
    for sequence in 0..BACKUP_NAMES {
        budget.check()?;
        let candidate = if sequence == 0 {
            format!("{stem}.bak")
        } else {
            format!("{stem}-{sequence}.bak")
        };
        if atomic {
            if copies
                .create(&mut attempt.backup, candidate.clone(), &current, |_| {})
                .await?
            {
                selected = Some(candidate);
                break;
            }
        } else {
            match raw.lstat(&candidate).await {
                Err(error) if is_no_such_file(&error) => {
                    selected = Some(candidate);
                    break;
                }
                Err(error) => return Err(Fault::sftp("Check backup name", &candidate, error)),
                Ok(_) => continue,
            }
        }
    }
    let backup = selected
        .ok_or_else(|| Fault::other(format!("All backup names for '{stem}' are in use")))?;
    budget.check()?;
    if resolve(raw, input.path).await? != path
        || !inspect(
            bulk,
            &path,
            original,
            current.len(),
            budget,
            matches_bytes(&current),
        )
        .await?
    {
        return Err(Fault::Changed);
    }
    budget.check()?;
    let stage = attempt.stage.as_ref().expect("stage created");
    if !stage.intact(raw).await {
        return Err(Fault::other(format!(
            "Temporary file '{}' changed or could not be verified",
            stage.path
        )));
    }
    if atomic {
        if !attempt
            .backup
            .as_ref()
            .expect("backup created")
            .intact(raw)
            .await
        {
            return Err(Fault::other(format!(
                "Backup '{backup}' changed or could not be verified"
            )));
        }
    } else if !overwrite::absent(raw, &backup).await {
        return Err(Fault::other(format!(
            "Backup name '{backup}' is no longer free"
        )));
    }
    if !lstat_matches(raw, &path, original).await? {
        return Err(Fault::Changed);
    }
    budget.check()?;
    publish(bulk, attempt, &current, original, backup, input.new).await
}

async fn publish(
    bulk: &BulkSession,
    attempt: &mut Attempt,
    current: &[u8],
    original: FileStamp,
    backup: String,
    new: &[u8],
) -> Result<String, Fault> {
    // No caller cancellation after this point, including between fallback renames.
    let raw = bulk.raw();
    let path = &attempt.destination;
    let stage = attempt.stage.as_ref().expect("stage created");
    let staged = stage.stamp.expect("verified stage stamp");
    let caps = bulk.rename_capabilities();
    let recovery_cancel = CancellationToken::new();
    let recovery_budget = Budget::new(&recovery_cancel, RECOVERY_READ_TIME);
    if !caps.posix {
        // Plain SFTP v3 RENAME is specified to refuse an existing destination.
        // There is no atomic no-replace capability probe for arbitrary servers.
        let moved = raw.rename(path, &backup).await;
        match moved {
            Ok(_) => {}
            Err(error) if overwrite::uncertain(&error) => {
                attempt.keep_backup = true;
                attempt.backup = Some(Artifact {
                    path: backup.clone(),
                    stamp: Some(original),
                });
                let at_destination = inspect(
                    bulk,
                    path,
                    original,
                    current.len(),
                    &recovery_budget,
                    matches_bytes(current),
                )
                .await;
                let at_backup = inspect(
                    bulk,
                    &backup,
                    original,
                    current.len(),
                    &recovery_budget,
                    matches_bytes(current),
                )
                .await;
                // A missing or unchanged destination alone does not prove that
                // a request with a lost reply cannot still take effect. Restore
                // only after reading the original at the backup name; never
                // go on to publish following an ambiguous first rename.
                if matches!(at_destination, Ok(false)) && matches!(at_backup, Ok(true)) {
                    let failure =
                        Fault::sftp("Lost reply moving original to backup", &backup, error);
                    return Err(restore(
                        bulk,
                        attempt,
                        current,
                        original,
                        &recovery_budget,
                        failure,
                    )
                    .await);
                }
                return Err(Fault::Uncertain(format!(
                    "Lost reply moving '{path}' to its backup: {error}"
                )));
            }
            Err(error) => return Err(Fault::sftp("Move original to backup", &backup, error)),
        }
        attempt.keep_backup = true;
        attempt.backup = Some(Artifact {
            path: backup.clone(),
            stamp: Some(original),
        });
        if !original.matches(raw, &backup).await || !overwrite::absent(raw, path).await {
            return Err(Fault::Uncertain(
                "Could not verify that the original moved to the backup".into(),
            ));
        }
        if !stage.intact(raw).await {
            let failure = Fault::other(format!(
                "Temporary file '{}' changed before publishing",
                stage.path
            ));
            return Err(restore(bulk, attempt, current, original, &recovery_budget, failure).await);
        }
    }
    let published = if caps.posix {
        overwrite::posix_rename(raw, &stage.path, path).await
    } else {
        raw.rename(&stage.path, path).await.map(drop)
    };
    let saved = match published {
        Ok(()) => staged.matches(raw, path).await,
        Err(error) if overwrite::uncertain(&error) => {
            // Compare the data, not just size/mtime. An identical old file at
            // the destination is not enough: our stage must also have moved.
            matches!(
                inspect(
                    bulk,
                    path,
                    staged,
                    new.len(),
                    &recovery_budget,
                    matches_bytes(new)
                )
                .await,
                Ok(true)
            ) && overwrite::absent(raw, &stage.path).await
        }
        Err(error) => {
            let failure = Fault::sftp("Publish temporary file to", path, error);
            return Err(if caps.posix {
                failure
            } else {
                restore(bulk, attempt, current, original, &recovery_budget, failure).await
            });
        }
    };
    attempt.keep_stage = true;
    attempt.keep_backup = true;
    if saved
        && attempt
            .backup
            .as_ref()
            .expect("backup exists before publication")
            .intact(raw)
            .await
    {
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
    current: &[u8],
    original: FileStamp,
    budget: &Budget<'_>,
    failure: Fault,
) -> Fault {
    let raw = bulk.raw();
    let path = &attempt.destination;
    let backup = attempt
        .backup
        .as_ref()
        .expect("original moved before restoration");
    // Share the overwrite path's conservative no-replace restoration policy.
    if backup.intact(raw).await
        && overwrite::can_restore(raw, path, bulk.rename_capabilities()).await
    {
        let restored = match raw.rename(&backup.path, path).await {
            Ok(_) => {
                original.matches(raw, path).await && overwrite::absent(raw, &backup.path).await
            }
            Err(error) if overwrite::uncertain(&error) => {
                matches!(
                    inspect(
                        bulk,
                        path,
                        original,
                        current.len(),
                        budget,
                        matches_bytes(current)
                    )
                    .await,
                    Ok(true)
                ) && overwrite::absent(raw, &backup.path).await
            }
            Err(_) => false,
        };
        if restored {
            attempt.backup = None;
            return failure;
        }
    }
    Fault::Uncertain(format!(
        "{}; could not safely restore '{path}' from the backup",
        failure.detail()
    ))
}

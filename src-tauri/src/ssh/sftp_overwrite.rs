//! Publish staged uploads and preserve recovery data on SFTP v3.
use russh_sftp::{
    client::{error::Error, RawSftpSession, SftpSession},
    protocol::{FileAttributes, Packet, StatusCode, Version},
};
use std::future::Future;
use uuid::Uuid;

const POSIX_RENAME: &str = "posix-rename@openssh.com";

#[derive(Clone, Copy)]
pub(crate) struct RenameCapabilities {
    pub posix: bool,
    restore_no_replace: bool,
}

impl RenameCapabilities {
    pub(super) fn plain_no_replace(self) -> bool {
        self.restore_no_replace
    }
}

impl From<&Version> for RenameCapabilities {
    fn from(version: &Version) -> Self {
        Self {
            posix: version
                .extensions
                .get(POSIX_RENAME)
                .is_some_and(|v| v == "1"),
            // For regular files OpenSSH's plain RENAME uses link + unlink,
            // so an existing destination makes restoration fail. These
            // extension names are a heuristic for OpenSSH-style behavior,
            // not a guarantee about arbitrary compatible implementations.
            restore_no_replace: version.extensions.contains_key("hardlink@openssh.com")
                || version.extensions.contains_key(POSIX_RENAME),
        }
    }
}

pub(crate) async fn posix_rename(sftp: &RawSftpSession, from: &str, to: &str) -> Result<(), Error> {
    let mut data = Vec::with_capacity(8 + from.len() + to.len());
    for path in [from, to] {
        data.extend_from_slice(&(path.len() as u32).to_be_bytes());
        data.extend_from_slice(path.as_bytes());
    }
    match sftp.extended(POSIX_RENAME, data).await? {
        Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
        Packet::Status(status) => Err(status.into()),
        _ => Err(Error::UnexpectedPacket),
    }
}

pub(crate) fn sibling(path: &str, prefix: &str) -> String {
    let name = format!(".nexterm-{prefix}-{}", Uuid::new_v4());
    match path.rsplit_once('/') {
        Some((parent, _)) => format!("{parent}/{name}"),
        None => name,
    }
}

pub(crate) trait Files: Sync {
    fn rename(&self, from: &str, to: &str) -> impl Future<Output = Result<(), Error>> + Send;
    fn remove(&self, path: &str) -> impl Future<Output = Result<(), Error>> + Send;
    fn lstat(&self, path: &str) -> impl Future<Output = Result<FileAttributes, Error>> + Send;
}

impl Files for SftpSession {
    async fn rename(&self, from: &str, to: &str) -> Result<(), Error> {
        self.rename(from, to).await
    }

    async fn remove(&self, path: &str) -> Result<(), Error> {
        self.remove_file(path).await
    }

    async fn lstat(&self, path: &str) -> Result<FileAttributes, Error> {
        self.symlink_metadata(path).await
    }
}

impl Files for RawSftpSession {
    async fn rename(&self, from: &str, to: &str) -> Result<(), Error> {
        self.rename(from, to).await.map(drop)
    }

    async fn remove(&self, path: &str) -> Result<(), Error> {
        self.remove(path).await.map(drop)
    }

    async fn lstat(&self, path: &str) -> Result<FileAttributes, Error> {
        self.lstat(path).await.map(|reply| reply.attrs)
    }
}

/// A conservative metadata match, not an inode identity: v3 exposes neither
/// a stable file ID nor conditional RENAME/REMOVE. Another writer can recreate
/// the same attributes or change a directory entry between LSTAT and use.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    size: u64,
    mtime: u32,
    permissions: u32,
    uid: Option<u32>,
    gid: Option<u32>,
}

impl FileStamp {
    pub(crate) fn from_attrs(attrs: &FileAttributes) -> Option<Self> {
        let permissions = attrs.permissions?;
        if permissions & 0o170000 != 0o100000 {
            return None;
        }
        Some(Self {
            size: attrs.size?,
            mtime: attrs.mtime?,
            permissions,
            uid: attrs.uid,
            gid: attrs.gid,
        })
    }

    pub(crate) fn has_size(self, bytes: u64) -> bool {
        self.size == bytes
    }

    pub(crate) async fn matches(self, sftp: &impl Files, path: &str) -> bool {
        matches!(sftp.lstat(path).await, Ok(attrs) if Self::from_attrs(&attrs) == Some(self))
    }
}

/// Return true when the stage could not be safely removed. Never unlink a
/// different file at the temporary pathname, even after cancellation.
pub(crate) async fn cleanup_stage(sftp: &impl Files, path: &str, stamp: Option<FileStamp>) -> bool {
    match sftp.lstat(path).await {
        Ok(attrs) if stamp.is_some() && FileStamp::from_attrs(&attrs) == stamp => sftp
            .remove(path)
            .await
            .is_err_and(|error| !super::is_no_such_file(&error)),
        Err(error) if super::is_no_such_file(&error) => false,
        _ => true,
    }
}

pub(super) async fn absent(sftp: &impl Files, path: &str) -> bool {
    matches!(sftp.lstat(path).await, Err(error) if super::is_no_such_file(&error))
}

pub(super) async fn can_restore(
    sftp: &impl Files,
    destination: &str,
    rename: RenameCapabilities,
) -> bool {
    rename.plain_no_replace() && absent(sftp, destination).await
}

pub(crate) fn uncertain(error: &Error) -> bool {
    !matches!(error, Error::Status(status) if !matches!(status.status_code,
        StatusCode::NoConnection | StatusCode::ConnectionLost))
}

pub(crate) enum SwapError<E> {
    Rejected(Error),
    Stopped(E),
    Uncertain { backup: String },
    Changed { backup: String, entry: &'static str },
}

/// Fallback only when atomic replacement was not advertised. The random
/// backup name is reserved to this attempt and rechecked immediately before
/// RENAME; it is not a server-side reservation. With v3 there is no way to
/// make the checks and renames one operation, or to ensure the server honors
/// RENAME's no-replacement rule. Leave recovery data untouched on doubt.
pub(crate) async fn replace<E>(
    sftp: &impl Files,
    staged: &str,
    stage_stamp: FileStamp,
    destination: &str,
    original: FileStamp,
    rename: RenameCapabilities,
    check: impl Fn() -> Result<(), E>,
) -> Result<bool, SwapError<E>> {
    let backup = sibling(destination, "backup");
    let changed = |entry| SwapError::Changed {
        backup: backup.clone(),
        entry,
    };
    if !absent(sftp, &backup).await {
        return Err(changed("recovery backup name"));
    }
    check().map_err(SwapError::Stopped)?;
    if let Err(error) = sftp.rename(destination, &backup).await {
        return Err(if uncertain(&error) {
            SwapError::Uncertain { backup }
        } else {
            SwapError::Rejected(error)
        });
    }
    if !original.matches(sftp, &backup).await {
        return Err(changed("recovery backup"));
    }

    let failure = if let Err(reason) = check() {
        SwapError::Stopped(reason)
    } else {
        if !absent(sftp, destination).await {
            return Err(changed("destination"));
        }
        if !stage_stamp.matches(sftp, staged).await {
            return Err(changed("temporary file"));
        }
        match check() {
            Err(reason) => SwapError::Stopped(reason),
            Ok(()) => match sftp.rename(staged, destination).await {
                Ok(()) => {
                    // Narrow the race further: do not discard the original if
                    // the path now names something other than our publication.
                    if !stage_stamp.matches(sftp, destination).await {
                        return Err(changed("published file"));
                    }
                    if !original.matches(sftp, &backup).await {
                        return Err(changed("recovery backup"));
                    }
                    let cleanup = sftp.remove(&backup).await;
                    if matches!(&cleanup, Err(error) if super::is_no_such_file(error)) {
                        return Err(changed("recovery backup"));
                    }
                    return Ok(cleanup.is_err());
                }
                // Publication may already have happened. Never restore over it.
                Err(error) if uncertain(&error) => return Err(SwapError::Uncertain { backup }),
                Err(error) => SwapError::Rejected(error),
            },
        }
    };

    // Restoration is cleanup, not a newly authorized write. An absent LSTAT
    // cannot authorize a replacing RENAME: a writer could create the target
    // before the server executes it. Preserve the backup on unknown servers.
    if !original.matches(sftp, &backup).await {
        return Err(changed("recovery backup"));
    }
    if can_restore(sftp, destination, rename).await
        && sftp.rename(&backup, destination).await.is_ok()
    {
        Err(failure)
    } else {
        Err(SwapError::Uncertain { backup })
    }
}

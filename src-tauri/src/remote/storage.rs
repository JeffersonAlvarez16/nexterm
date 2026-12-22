//! Bounded reads and prepared replacements in a verified private directory.
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

#[cfg(any(target_os = "macos", test))]
use crate::error::AppError;
use crate::fs_secure::{sync_parent_dir, ReplaceOutcome};
use tempfile::{NamedTempFile, TempDir};

use super::endpoint::{check_parent, uid};

pub(super) fn lock<T>(mutex: &Mutex<T>) -> io::Result<MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| io::Error::other("Remote storage lock poisoned"))
}

pub(super) fn check_staging_file(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.uid() == uid() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe phone settings staging file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn check_private_metadata(meta: &Metadata, label: &str) -> io::Result<()> {
    let problem = if !meta.is_file() || meta.uid() != uid() || meta.nlink() != 1 {
        "file"
    } else if meta.mode() & 0o7777 != 0o600 {
        "permissions"
    } else {
        return Ok(());
    };
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("Unsafe {label} {problem}"),
    ))
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn checked_private_file(path: &Path, label: &str) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            check_private_metadata(&meta, label)?;
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

// The caller validates the parent. Check the opened descriptor as well as the
// path, and bound the actual read even if the file grows after the size check.
pub(super) fn read_private_file(
    path: &Path,
    label: &str,
    limit: usize,
    bytes: &mut Vec<u8>,
) -> io::Result<bool> {
    // While a rename replaces the file, the path can still resolve to the old,
    // already unlinked inode until the writer runs again. Immediate retries can
    // all land in that window, so after a few of them wait for real time to pass.
    for attempt in 0..250 {
        if attempt >= 8 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let named = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            result => result?,
        };
        // A pathname lookup can also capture the just-unlinked inode.
        if named.nlink() == 0 {
            continue;
        }
        check_private_metadata(&named, label)?;
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let meta = file.metadata()?;
        // A concurrent rename can unlink the inode between open and fstat.
        // Reopen the replacement; never relax checks for a linked file.
        if meta.nlink() == 0 {
            continue;
        }
        check_private_metadata(&meta, label)?;
        if meta.len() <= limit as u64 {
            file.take(limit as u64 + 1).read_to_end(bytes)?;
            if bytes.len() <= limit {
                return Ok(true);
            }
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Oversized {label}"),
        ));
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "Remote file changed repeatedly",
    ))
}

/// Sync a staged replacement before touching any existing files. Rejected
/// nodes (including symlinks) are moved without following them into a private
/// sibling directory, never deleted or exposed through a less restrictive path.
pub(super) struct PreparedWrite {
    path: PathBuf,
    stage: NamedTempFile,
    backup: Option<TempDir>,
}

impl PreparedWrite {
    pub(super) fn new(path: &Path, data: &[u8], rejected: bool) -> io::Result<Self> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        check_parent(parent, true)?;
        let mut stage = NamedTempFile::new_in(parent)?;
        stage
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        stage.write_all(data)?;
        stage.as_file().sync_all()?;
        let backup = rejected
            .then(|| private_backup(path, "rejected"))
            .transpose()?;
        Ok(Self {
            path: path.to_owned(),
            stage,
            backup,
        })
    }

    pub(super) fn publish(self) -> io::Result<ReplaceOutcome> {
        let backup = self
            .backup
            .map(|dir| move_to_backup(&self.path, dir))
            .transpose()?;
        if let Err(error) = self.stage.persist(&self.path) {
            if let Some(backup) = backup {
                if fs::rename(&backup, &self.path).is_err() {
                    tracing::warn!("Could not restore rejected phone access file name");
                }
            }
            return Err(error.error);
        }
        let durable = backup.as_ref().map_or(Ok(()), |path| sync_parent_dir(path));
        Ok(match durable.and_then(|()| sync_parent_dir(&self.path)) {
            Ok(()) => ReplaceOutcome::Published,
            Err(error) => ReplaceOutcome::DurabilityUnconfirmed(error),
        })
    }

    /// Invalidate the registry durably before the vault can be deleted. Until
    /// that commit succeeds, keep the original directory entry for rollback.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn publish_before(
        self,
        commit: impl FnOnce() -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        let retain = self.backup.is_some();
        let backup = match fs::symlink_metadata(&self.path) {
            Ok(_) => Some(move_to_backup(
                &self.path,
                match self.backup {
                    Some(dir) => dir,
                    None => private_backup(&self.path, "rollback")?,
                },
            )?),
            Err(error) if error.kind() == io::ErrorKind::NotFound && !retain => None,
            Err(error) => return Err(error.into()),
        };
        let published = self.stage.persist(&self.path).map_err(|error| error.error);
        let replaced = published.is_ok();
        let result = published
            .and_then(|_| backup.as_ref().map_or(Ok(()), |path| sync_parent_dir(path)))
            .and_then(|()| sync_parent_dir(&self.path))
            .map_err(AppError::from)
            .and_then(|()| commit());
        if let Err(error) = result {
            let restored = match &backup {
                Some(old) => fs::rename(old, &self.path).and_then(|()| sync_parent_dir(old)),
                None if replaced => fs::remove_file(&self.path),
                None => Ok(()),
            };
            if restored.and_then(|()| sync_parent_dir(&self.path)).is_err() {
                tracing::warn!("Could not finish phone registry rollback");
                return Err(AppError::Other(
                    "Could not restore the phone registry after reset failed".into(),
                ));
            }
            if let Some(old) = &backup {
                cleanup_backup_dir(old);
            }
            return Err(error);
        }
        if let (false, Some(old)) = (retain, &backup) {
            if fs::remove_file(old).is_ok() {
                cleanup_backup_dir(old);
            } else {
                tracing::warn!("Could not remove private phone registry rollback copy");
            }
        }
        Ok(())
    }
}

fn private_backup(path: &Path, kind: &str) -> io::Result<TempDir> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let dir = tempfile::Builder::new()
        .prefix(&format!("{name}.{kind}-"))
        .tempdir_in(parent)?;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

fn move_to_backup(path: &Path, dir: TempDir) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    fs::rename(path, dir.path().join(name))?;
    // A failed rollback must leave the original intact in its private backup.
    Ok(dir.keep().join(name))
}

#[cfg(any(target_os = "macos", test))]
fn cleanup_backup_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        let _ = fs::remove_dir(parent);
    }
}

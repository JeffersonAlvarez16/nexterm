//! Bounded reads and prepared replacements in a verified private directory.
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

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
    for _ in 0..8 {
        if !checked_private_file(path, label)? {
            return Ok(false);
        }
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
        let backup = if rejected {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or(io::ErrorKind::InvalidInput)?;
            let backup = tempfile::Builder::new()
                .prefix(&format!("{name}.rejected-"))
                .tempdir_in(parent)?;
            fs::set_permissions(backup.path(), fs::Permissions::from_mode(0o700))?;
            Some(backup)
        } else {
            None
        };
        Ok(Self {
            path: path.to_owned(),
            stage,
            backup,
        })
    }

    pub(super) fn publish(self) -> io::Result<ReplaceOutcome> {
        let backup = if let Some(dir) = self.backup {
            let name = self.path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            fs::rename(&self.path, dir.path().join(name))?;
            Some(dir.keep().join(name))
        } else {
            None
        };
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
}

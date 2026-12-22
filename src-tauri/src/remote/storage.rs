//! Bounded reads from owner-only files under a verified private directory.
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

use super::endpoint::uid;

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
    if !checked_private_file(path, label)? {
        return Ok(false);
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    check_private_metadata(&meta, label)?;
    if meta.len() <= limit as u64 {
        file.take(limit as u64 + 1).read_to_end(bytes)?;
        if bytes.len() <= limit {
            return Ok(true);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Oversized {label}"),
    ))
}

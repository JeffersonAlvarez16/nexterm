//! Shared filesystem and peer checks for the listener and SSH bridge.

use std::{
    fs::{self, DirBuilder, Metadata},
    io,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt},
        net::SocketAddr,
    },
    path::{Component, Path, PathBuf},
    time::Duration,
};
use tokio::net::UnixStream;

pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);

pub(super) fn uid() -> libc::uid_t {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

pub(super) fn check_peer(stream: &UnixStream, expected_uid: libc::uid_t) -> io::Result<()> {
    // Tokio obtains the kernel credential via getpeereid / SO_PEERCRED.
    if stream.peer_cred()?.uid() != expected_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Remote control peer UID does not match",
        ));
    }
    Ok(())
}

pub(super) fn socket_path(data: &Path) -> io::Result<PathBuf> {
    socket_path_named(data, "control.sock")
}

pub(super) fn socket_path_named(data: &Path, filename: &str) -> io::Result<PathBuf> {
    let path = data.join("remote").join(filename);
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid remote control app data directory",
        ));
    }
    SocketAddr::from_pathname(&path)?;
    Ok(path)
}

pub(super) fn check_parent(parent: &Path, create: bool) -> io::Result<()> {
    // Walk top-down without following symlinks. Each ancestor must prevent other
    // users replacing its children; a sticky directory owned by root/us suffices.
    let ancestors: Vec<_> = parent.ancestors().collect();
    for dir in ancestors.into_iter().rev() {
        let meta = match fs::symlink_metadata(dir) {
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                match DirBuilder::new().mode(0o700).create(dir) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
                fs::symlink_metadata(dir)?
            }
            other => other?,
        };
        let mode = meta.mode() & 0o7777;
        let safe_mode = if dir == parent {
            meta.uid() == uid() && mode == 0o700
        } else {
            (meta.uid() == uid() || meta.uid() == 0) && (mode & 0o022 == 0 || mode & 0o1000 != 0)
        };
        if !meta.is_dir() || !safe_mode {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Unsafe remote control socket directory",
            ));
        }
    }
    Ok(())
}

pub(super) fn owned_socket(path: &Path) -> io::Result<Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.uid() != uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Remote control path is not an owned socket",
        ));
    }
    Ok(meta)
}

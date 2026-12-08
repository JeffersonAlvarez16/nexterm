use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Component, Path};

use sha2::{Digest, Sha256};

use crate::error::AppError;

/// Return only the digest of a local SFTP edit file, without granting frontend read access.
#[tauri::command]
pub async fn edit_temp_file_sha256(path: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || {
        // sftp_open_with_app writes files directly into this directory.
        let root = std::env::temp_dir().join("nexterm");
        hash_edit_file(&root, Path::new(&path))
    })
    .await
    .map_err(|err| AppError::Other(format!("Remote edit hash task failed: {err}")))?
    .map_err(AppError::Io)
}

fn invalid_edit_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Expected a regular file in the remote edit temp directory",
    )
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn hash_edit_file(root: &Path, path: &Path) -> io::Result<String> {
    // Resolve aliases for the OS temp directory (e.g. macOS /var), never for
    // the application directory itself.
    let parent = root
        .parent()
        .ok_or_else(invalid_edit_path)?
        .canonicalize()?;
    let canonical_root = parent.join(root.file_name().ok_or_else(invalid_edit_path)?);
    let relative = path
        .strip_prefix(root)
        .or_else(|_| path.strip_prefix(&canonical_root))
        .map_err(|_| invalid_edit_path())?;
    let mut components = relative.components();
    let (Some(Component::Normal(name)), None) = (components.next(), components.next()) else {
        return Err(invalid_edit_path());
    };
    #[cfg(windows)]
    if name.to_string_lossy().contains(':') {
        // NTFS alternate data streams are not edit files.
        return Err(invalid_edit_path());
    }

    let dir = fs::symlink_metadata(&canonical_root)?;
    if !dir.is_dir() || is_link(&dir) {
        return Err(invalid_edit_path());
    }
    let candidate = canonical_root.join(name);
    let entry = fs::symlink_metadata(&candidate)?;
    if !entry.is_file() || is_link(&entry) {
        return Err(invalid_edit_path());
    }
    if candidate.canonicalize()?.parent() != Some(canonical_root.as_path()) {
        return Err(invalid_edit_path());
    }

    let mut file = open_edit_file(&canonical_root, name)?;
    let entry = file.metadata()?;
    if !entry.is_file() || is_link(&entry) {
        return Err(invalid_edit_path());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if entry.nlink() != 1 {
            return Err(invalid_edit_path());
        }
    }
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(unix)]
fn open_edit_file(root: &Path, name: &OsStr) -> io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    // Pin the directory and refuse symlinks on both opens. Nonblocking mode
    // keeps a replacement FIFO from blocking before the handle is validated.
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)?;
    let name = CString::new(name.as_bytes()).map_err(|_| invalid_edit_path())?;
    // SAFETY: dir and name remain live through the call. No mode argument is
    // needed without O_CREAT; on success the descriptor belongs to us.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh, owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(windows)]
fn open_edit_file(root: &Path, name: &OsStr) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    // Hold the directory open without delete sharing while opening the leaf.
    let dir = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(root)?;
    let entry = dir.metadata()?;
    if !entry.is_dir() || is_link(&entry) {
        return Err(invalid_edit_path());
    }
    // If the leaf was replaced by a reparse point, open the link itself;
    // hash_edit_file only reads after checking metadata on the opened handle.
    File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root.join(name))
}

#[cfg(not(any(unix, windows)))]
fn open_edit_file(_root: &Path, _name: &OsStr) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Safe remote edit hashing is unavailable on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::hash_edit_file;
    use std::{fs, io, path::Path};
    use tempfile::tempdir;

    fn assert_rejected(root: &Path, path: &Path) {
        let err = hash_edit_file(root, path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            err.to_string(),
            "Expected a regular file in the remote edit temp directory"
        );
    }

    #[test]
    fn hashes_a_regular_edit_file() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("nexterm");
        fs::create_dir(&root).unwrap();
        let file = root.join("report.txt");
        fs::write(&file, b"abc").unwrap();

        assert_eq!(
            hash_edit_file(&root, &file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn rejects_outside_paths_and_parent_traversal() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("nexterm");
        let sibling = temp.path().join("nexterm-other");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&sibling).unwrap();
        let outside = sibling.join("report.txt");
        fs::write(&outside, b"abc").unwrap();
        fs::write(root.join("report.txt"), b"abc").unwrap();

        assert_rejected(&root, &outside);
        assert_rejected(&root, &root.join("../nexterm-other/report.txt"));
        assert_rejected(&root, &root.join("../nexterm/report.txt"));
    }

    #[test]
    fn rejects_non_regular_files() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("nexterm");
        let dir = root.join("directory");
        fs::create_dir_all(&dir).unwrap();

        assert_rejected(&root, &dir);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_even_if_their_target_is_in_the_root() {
        use std::os::unix::fs::symlink;

        let temp = tempdir().unwrap();
        let root = temp.path().join("nexterm");
        fs::create_dir(&root).unwrap();
        let outside = temp.path().join("outside.txt");
        let inside = root.join("inside.txt");
        fs::write(&outside, b"abc").unwrap();
        fs::write(&inside, b"abc").unwrap();

        for target in [&outside, &inside] {
            let link = root
                .join(target.file_name().unwrap())
                .with_extension("link");
            symlink(target, &link).unwrap();
            assert_rejected(&root, &link);
        }

        let alias = temp.path().join("alias");
        symlink(&root, &alias).unwrap();
        assert_rejected(&alias, &alias.join("inside.txt"));
    }
}

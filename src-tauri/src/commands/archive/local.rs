//! Traverse from an open directory capability, rejecting links for every
//! component. Overwrite publishes a fresh, exclusively created file rather
//! than truncating an existing inode (which may have other hard links).

use crate::archive::{
    editor::{Rejection, Result},
    Limits,
};
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, File, OpenOptions},
};
use std::{
    ffi::{OsStr, OsString},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;

fn unsafe_path() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "unsafe_name")
}

pub(super) fn basename(path: &Path) -> Result<String> {
    path.file_name()
        .and_then(OsStr::to_str)
        .map(str::to_owned)
        .ok_or_else(|| Rejection::new("local_file"))
}

fn walk(mut dir: Dir, relative: &Path, create: bool) -> io::Result<Dir> {
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(unsafe_path());
        };
        if create {
            match dir.create_dir(name) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        dir = dir.open_dir_nofollow(name)?;
    }
    Ok(dir)
}

pub(super) fn root(path: &Path) -> io::Result<Dir> {
    if !path.is_absolute() {
        return Err(unsafe_path());
    }
    let mut anchor = PathBuf::new();
    let mut parts = path.components().peekable();
    while parts
        .peek()
        .is_some_and(|part| matches!(part, Component::RootDir | Component::Prefix(_)))
    {
        anchor.push(parts.next().ok_or_else(unsafe_path)?.as_os_str());
    }
    let root = Dir::open_ambient_dir(anchor, ambient_authority())?;
    walk(root, parts.collect::<PathBuf>().as_path(), false)
}

pub(super) fn read(path: &Path) -> Result<Vec<u8>> {
    let load = || -> io::Result<Vec<u8>> {
        let parent = path.parent().ok_or_else(unsafe_path)?;
        let name = path.file_name().ok_or_else(unsafe_path)?;
        let dir = root(parent)?;
        if !dir.symlink_metadata(name)?.is_file() {
            return Err(unsafe_path());
        }
        let mut opts = OpenOptions::new();
        opts.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NONBLOCK);
        }
        let file = dir.open_with(name, &opts)?;
        let info = file.metadata()?;
        if !info.is_file() {
            return Err(unsafe_path());
        }
        let limit = Limits::default().entry_bytes as u64;
        if info.len() > limit {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, "entry_limit"));
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, "entry_limit"));
        }
        Ok(bytes)
    };
    load().map_err(|error| {
        if error.kind() == io::ErrorKind::FileTooLarge {
            Rejection::new("entry_limit")
        } else {
            Rejection::detail("local_file", error)
        }
    })
}

fn checked_target(dir: &Dir, name: &OsStr) -> io::Result<bool> {
    match dir.symlink_metadata(name) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(unsafe_path()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub(super) fn extract(
    root: &Dir,
    relative: &Path,
    directory: bool,
    data: &[u8],
    overwrite: bool,
) -> io::Result<()> {
    if directory {
        return walk(root.try_clone()?, relative, true).map(|_| ());
    }
    extract_file(root, relative, overwrite, |file| file.write_all(data))
}

fn extract_file(
    root: &Dir,
    relative: &Path,
    overwrite: bool,
    write: impl FnMut(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    extract_file_with(
        root,
        relative,
        overwrite,
        write,
        |dir, from, to| dir.hard_link(from, dir, to),
        rename_exclusive,
    )
}

fn extract_file_with(
    root: &Dir,
    relative: &Path,
    overwrite: bool,
    mut write: impl FnMut(&mut File) -> io::Result<()>,
    link: impl FnOnce(&Dir, &OsStr, &OsStr) -> io::Result<()>,
    try_rename: impl FnOnce(&Dir, &OsStr, &OsStr) -> io::Result<bool>,
) -> io::Result<()> {
    let dir = walk(
        root.try_clone()?,
        relative.parent().ok_or_else(unsafe_path)?,
        true,
    )?;
    let name = relative.file_name().ok_or_else(unsafe_path)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true).follow(FollowSymlinks::No);
    let exists = checked_target(&dir, name)?;
    if exists && !overwrite {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let temp = OsString::from(format!(".nexterm-archive-{}.tmp", Uuid::new_v4()));
    let mut staged = dir.open_with(&temp, &opts)?;
    let written = write(&mut staged).and_then(|_| staged.sync_all());
    drop(staged);
    let published = written.and_then(|_| {
        if exists {
            checked_target(&dir, name)?;
            dir.rename(&temp, &dir, name)?;
            Ok(true)
        } else {
            match link(&dir, &temp, name) {
                Ok(()) => {
                    let _ = dir.remove_file(&temp);
                    Ok(true)
                }
                Err(err) if link_unavailable(&dir, &err) => try_rename(&dir, &temp, name),
                Err(err) => Err(err),
            }
        }
    });
    if matches!(published, Ok(true)) {
        return Ok(());
    }
    // Release the staged bytes before writing again on a space-limited volume.
    let _ = dir.remove_file(&temp);
    published?;

    // Only reach this branch when neither atomic primitive is supported.
    // Never open or remove a destination that we failed to create exclusively.
    let mut output = dir.open_with(name, &opts)?;
    let result = write(&mut output).and_then(|_| output.sync_all());
    if result.is_err() && still_names_file(&dir, name, &output) {
        let _ = dir.remove_file(name);
    }
    result
}

fn still_names_file(dir: &Dir, name: &OsStr, file: &File) -> bool {
    // Do not remove a different file now occupying the name.
    match (file.metadata(), dir.symlink_metadata(name)) {
        (Ok(created), Ok(current)) => {
            current.is_file() && created.dev() == current.dev() && created.ino() == current.ino()
        }
        _ => false,
    }
}

fn link_unavailable(_dir: &Dir, err: &io::Error) -> bool {
    let Some(code) = err.raw_os_error() else {
        return false;
    };
    #[cfg(target_os = "linux")]
    if code == libc::EPERM && is_linux_fat(_dir) {
        return true;
    }
    #[cfg(unix)]
    {
        [libc::ENOTSUP, libc::EOPNOTSUPP].contains(&code)
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED};
        [ERROR_INVALID_FUNCTION.0, ERROR_NOT_SUPPORTED.0].contains(&(code as u32))
    }
}

#[cfg(target_os = "linux")]
fn is_linux_fat(dir: &Dir) -> bool {
    use std::{mem::MaybeUninit, os::fd::AsRawFd};

    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the borrowed directory supplies a live fd; stat is writable.
    if unsafe { libc::fstatfs(dir.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return false;
    }
    // SAFETY: a successful fstatfs initialized the output structure.
    let filesystem = unsafe { stat.assume_init() };
    // Linux superblock magic for FAT and exFAT respectively.
    matches!(filesystem.f_type, 0x4d44 | 0x2011_bab0)
}

/// True when the capability-relative rename consumed the staging name. False
/// only when the kernel or filesystem cannot do an exclusive rename.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_exclusive(dir: &Dir, from: &OsStr, to: &OsStr) -> io::Result<bool> {
    use std::{ffi::CString, os::fd::AsRawFd, os::unix::ffi::OsStrExt};

    let from = CString::new(from.as_bytes()).map_err(|_| unsafe_path())?;
    let to = CString::new(to.as_bytes()).map_err(|_| unsafe_path())?;
    let fd = dir.as_raw_fd();
    // SAFETY: fd stays live through the call. Both strings are NUL-terminated
    // single components obtained from file_name() or the staging-name generator.
    let status = unsafe {
        #[cfg(target_os = "linux")]
        let status = libc::renameat2(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_NOREPLACE);
        #[cfg(target_os = "macos")]
        let status = libc::renameatx_np(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_EXCL);
        status
    };
    if status == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    // Linux also reports EINVAL if the filesystem doesn't recognize the
    // RENAME_NOREPLACE flag. Both operands are names in the same directory.
    #[cfg(target_os = "linux")]
    if err.raw_os_error() == Some(libc::EINVAL) {
        return Ok(false);
    }
    if err.raw_os_error() == Some(libc::ENOSYS) || link_unavailable(dir, &err) {
        Ok(false)
    } else {
        Err(err)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn rename_exclusive(_: &Dir, _: &OsStr, _: &OsStr) -> io::Result<bool> {
    Ok(false)
}

pub(super) fn skip_code(err: &io::Error) -> &'static str {
    #[cfg(unix)]
    if err.raw_os_error() == Some(libc::ELOOP) {
        return "unsafe_name";
    }
    match err.kind() {
        io::ErrorKind::InvalidInput => "unsafe_name",
        io::ErrorKind::NotADirectory | io::ErrorKind::IsADirectory => "name_collision",
        io::ErrorKind::AlreadyExists => "duplicate_name",
        io::ErrorKind::StorageFull => "space",
        _ => "io",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsupported_link() -> io::Error {
        #[cfg(unix)]
        let code = libc::ENOTSUP;
        #[cfg(windows)]
        let code = windows::Win32::Foundation::ERROR_NOT_SUPPORTED.0 as i32;
        io::Error::from_raw_os_error(code)
    }

    /// macOS keeps extended attributes in `._name` next to `name` on exFAT.
    /// Ignore only those companions, so our own leftovers still count.
    fn files(path: &Path) -> usize {
        std::fs::read_dir(path)
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                !name
                    .to_str()
                    .and_then(|name| name.strip_prefix("._"))
                    .is_some_and(|owner| path.join(owner).is_file())
            })
            .count()
    }

    #[test]
    fn extracts_to_a_filesystem_without_hard_links() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let root = root(&path).unwrap();
        let output = Path::new("new.txt");
        extract_file_with(
            &root,
            output,
            false,
            |file| file.write_all(b"complete"),
            |_, _, _| Err(unsupported_link()),
            |_, _, _| Ok(false),
        )
        .unwrap();
        assert_eq!(std::fs::read(path.join(output)).unwrap(), b"complete");
        assert_eq!(files(&path), 1);
    }

    #[test]
    fn unsupported_link_does_not_replace_a_destination_created_during_staging() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let root = root(&path).unwrap();
        let output = Path::new("existing.txt");
        let err = extract_file_with(
            &root,
            output,
            false,
            |file| file.write_all(b"archive bytes"),
            |_, _, _| {
                root.write(output, b"keep me")?;
                Err(unsupported_link())
            },
            |_, _, _| Ok(false),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(path.join(output)).unwrap(), b"keep me");
        assert_eq!(files(&path), 1);
    }

    #[test]
    fn full_disk_during_exclusive_fallback_leaves_no_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let root = root(&path).unwrap();
        let output = Path::new("new.txt");
        let mut writes = 0;
        let err = extract_file_with(
            &root,
            output,
            false,
            |file| {
                writes += 1;
                if writes == 1 {
                    file.write_all(b"complete")
                } else {
                    file.write_all(b"part")?;
                    Err(io::ErrorKind::StorageFull.into())
                }
            },
            |_, _, _| Err(unsupported_link()),
            |_, _, _| Ok(false),
        )
        .unwrap_err();
        assert_eq!(writes, 2);
        assert_eq!(skip_code(&err), "space");
        assert!(std::fs::read_dir(path).unwrap().next().is_none());
    }

    #[test]
    fn a_generic_link_failure_never_attempts_another_publish_method() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let root = root(&path).unwrap();
        #[cfg(unix)]
        let code = libc::EACCES;
        #[cfg(windows)]
        let code = windows::Win32::Foundation::ERROR_ACCESS_DENIED.0 as i32;
        let err = extract_file_with(
            &root,
            Path::new("new.txt"),
            false,
            |file| file.write_all(b"complete"),
            |_, _, _| Err(io::Error::from_raw_os_error(code)),
            |_, _, _| panic!("a generic failure must not fall back"),
        )
        .unwrap_err();
        assert_eq!(err.raw_os_error(), Some(code));
        assert!(std::fs::read_dir(path).unwrap().next().is_none());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn exclusive_rename_publishes_after_link_is_unsupported_without_replacing() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let root = root(&path).unwrap();
        let output = Path::new("new.txt");
        let mut writes = 0;
        extract_file_with(
            &root,
            output,
            false,
            |file| {
                writes += 1;
                file.write_all(b"complete")
            },
            |_, _, _| Err(unsupported_link()),
            rename_exclusive,
        )
        .unwrap();
        assert_eq!(writes, 1);
        assert_eq!(std::fs::read(path.join(output)).unwrap(), b"complete");

        let rival = Path::new("rival.txt");
        let err = extract_file_with(
            &root,
            rival,
            true,
            |file| file.write_all(b"do not publish"),
            |_, _, _| {
                root.write(rival, b"already there")?;
                Err(unsupported_link())
            },
            rename_exclusive,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(path.join(rival)).unwrap(), b"already there");
        assert_eq!(files(&path), 2);
    }

    #[test]
    fn full_disk_does_not_leave_a_partial_destination_and_retry_can_publish() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let root = root(&path).unwrap();
        let output = Path::new("new.txt");
        let error = extract_file(&root, output, false, |file| {
            file.write_all(b"part")?;
            Err(io::ErrorKind::StorageFull.into())
        })
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        assert_eq!(skip_code(&error), "space");
        assert!(std::fs::read_dir(&path).unwrap().next().is_none());
        extract(&root, output, false, b"complete", false).unwrap();
        assert_eq!(std::fs::read(path.join(output)).unwrap(), b"complete");
    }

    #[test]
    fn publishing_a_new_file_never_replaces_a_destination_created_during_staging() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let root = root(&path).unwrap();
        for overwrite in [false, true] {
            let name = format!("new-{overwrite}.txt");
            let output = Path::new(&name);
            let error = extract_file(&root, output, overwrite, |file| {
                file.write_all(b"archive bytes")?;
                root.write(output, b"other writer")
            })
            .unwrap_err();
            assert_eq!(skip_code(&error), "duplicate_name");
            assert_eq!(std::fs::read(path.join(output)).unwrap(), b"other writer");
        }
        assert_eq!(files(&path), 2);
    }
}

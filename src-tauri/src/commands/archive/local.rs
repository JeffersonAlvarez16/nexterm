//! Traverse from an open directory capability, rejecting links for every
//! component. Overwrite publishes a fresh, exclusively created file rather
//! than truncating an existing inode (which may have other hard links).

use crate::archive::{
    editor::{Rejection, Result},
    Limits,
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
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
    write: impl FnOnce(&mut cap_std::fs::File) -> io::Result<()>,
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
            dir.rename(&temp, &dir, name)
        } else {
            // A capability-relative hard link publishes complete bytes only
            // if the destination is still absent, without a check/rename race.
            dir.hard_link(&temp, &dir, name)
        }
    });
    if !exists || published.is_err() {
        let _ = dir.remove_file(&temp);
    }
    published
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
        assert_eq!(std::fs::read_dir(path).unwrap().count(), 2);
    }
}

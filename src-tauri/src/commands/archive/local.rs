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
    let dir = walk(
        root.try_clone()?,
        relative.parent().ok_or_else(unsafe_path)?,
        true,
    )?;
    let name = relative.file_name().ok_or_else(unsafe_path)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true).follow(FollowSymlinks::No);
    if !checked_target(&dir, name)? || !overwrite {
        return dir.open_with(name, &opts)?.write_all(data);
    }
    let temp = OsString::from(format!(".nexterm-archive-{}.tmp", Uuid::new_v4()));
    let mut staged = dir.open_with(&temp, &opts)?;
    let written = staged.write_all(data).and_then(|_| staged.flush());
    drop(staged);
    let published = written.and_then(|_| {
        checked_target(&dir, name)?;
        dir.rename(&temp, &dir, name)
    });
    if published.is_err() {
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
        _ => "io",
    }
}

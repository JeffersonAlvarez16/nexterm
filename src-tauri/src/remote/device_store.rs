//! Persistent pairing records. One file commits identity, keys and revocations together.
use crate::error::AppError;
use std::io;
use zeroize::Zeroizing;

pub(super) type ResetPlan<'a> =
    Box<dyn FnOnce(&mut dyn FnMut() -> Result<(), AppError>) -> Result<(), AppError> + 'a>;

pub(super) trait DeviceStore: Send + Sync {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError>;
    fn write(&self, data: &[u8]) -> Result<(), AppError>;
    fn confirm_durable(&self) -> Result<(), AppError> {
        Ok(())
    }
    // Only the macOS migration from the legacy keychain entry calls it.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn clear(&self) -> Result<(), AppError>;
    fn needs_repair(&self) -> Result<bool, AppError> {
        Ok(false)
    }
    fn prepare_reset(&self, repair_only: bool) -> Result<Option<ResetPlan<'_>>, AppError> {
        if repair_only {
            Ok(None)
        } else {
            Err(io::Error::from(io::ErrorKind::Unsupported).into())
        }
    }
}

#[cfg(any(target_os = "macos", test))]
mod file {
    use super::*;
    use crate::fs_secure::{secure_write_durable, sync_parent_dir, ReplaceOutcome};
    use std::{
        path::{Path, PathBuf},
        sync::{Arc, Mutex, Once},
    };

    use super::super::{
        endpoint::check_parent,
        pairing::Registry,
        storage::{checked_private_file, lock, read_private_file, PreparedWrite},
    };

    // A reset must not allow an undeletable legacy Keychain item to be re-imported.
    const RESET_MARKER: &[u8] = b"null";
    const LIMIT: usize = 1024 * 1024;
    const LABEL: &str = "remote device registry";

    pub(in crate::remote) struct FileStore {
        parent: PathBuf,
        path: PathBuf,
        legacy: Arc<dyn DeviceStore>,
        migrate_once: Once,
        io: Mutex<()>,
    }

    impl FileStore {
        pub(in crate::remote) fn new(data: &Path, legacy: Arc<dyn DeviceStore>) -> Self {
            let parent = data.join("remote");
            Self {
                path: parent.join("devices.json"),
                parent,
                legacy,
                migrate_once: Once::new(),
                io: Mutex::default(),
            }
        }

        fn import_legacy(&self) -> Result<(), AppError> {
            if self.read_current()?.is_some() {
                return Ok(());
            }
            if let Some(data) = self.legacy.read()? {
                // Invalid legacy bytes must not create an unreadable destination.
                Registry::decode(&data)?;
                match self.publish(&data)? {
                    ReplaceOutcome::Published => self.legacy.clear()?,
                    ReplaceOutcome::DurabilityUnconfirmed(error) => return Err(error.into()),
                }
            }
            Ok(())
        }

        fn read_current(&self) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
            match check_parent(&self.parent, false) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                result => result?,
            }
            let mut bytes = Zeroizing::new(Vec::new());
            Ok(read_private_file(&self.path, LABEL, LIMIT, &mut bytes)?.then_some(bytes))
        }

        fn damaged(&self) -> Result<bool, AppError> {
            match check_parent(&self.parent, false) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                result => result?,
            }
            match self.read_current() {
                Ok(Some(data)) if data.as_slice() != RESET_MARKER => {
                    Ok(Registry::decode(&data).is_err())
                }
                Ok(_) => Ok(false),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(error.into()),
                Err(_) => {
                    std::fs::symlink_metadata(&self.path)?;
                    Ok(true)
                }
            }
        }

        fn publish(&self, data: &[u8]) -> Result<ReplaceOutcome, AppError> {
            check_parent(&self.parent, true)?;
            if data.len() > LIMIT {
                return Err(AppError::Other("Oversized remote device registry".into()));
            }
            if let Some(existing) = self
                .read_current()?
                .filter(|data| data.as_slice() != RESET_MARKER)
            {
                Registry::decode(&existing)?;
            }
            checked_private_file(&self.path.with_extension("json.tmp"), LABEL)?;
            let outcome = secure_write_durable(&self.path, data)?;
            #[cfg(target_os = "macos")]
            exclude_from_backup(&self.path);
            Ok(outcome)
        }
    }

    impl DeviceStore for FileStore {
        fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
            let _io = lock(&self.io)?;
            self.migrate_once.call_once(|| {
                if self.import_legacy().is_err() {
                    tracing::warn!("Could not finish legacy remote device migration");
                }
            });
            Ok(self
                .read_current()
                .map_err(|err| AppError::Other(err.to_string()))?
                .filter(|data| data.as_slice() != RESET_MARKER))
        }

        fn write(&self, data: &[u8]) -> Result<(), AppError> {
            let _io = lock(&self.io)?;
            if let ReplaceOutcome::DurabilityUnconfirmed(_) = self.publish(data)? {
                // The replacement is already visible; do not deny a pairing that committed.
                tracing::warn!("Remote device registry is visible, but durability is unconfirmed");
            }
            Ok(())
        }

        fn confirm_durable(&self) -> Result<(), AppError> {
            Ok(sync_parent_dir(&self.path)?)
        }

        fn clear(&self) -> Result<(), AppError> {
            if let Some(invalidate) = self.prepare_reset(false)? {
                invalidate(&mut || Ok(()))?;
            }
            Ok(())
        }

        fn needs_repair(&self) -> Result<bool, AppError> {
            let _io = lock(&self.io)?;
            self.damaged()
        }

        fn prepare_reset(&self, repair_only: bool) -> Result<Option<ResetPlan<'_>>, AppError> {
            let io = lock(&self.io)?;
            let rejected = self.damaged()?;
            if repair_only && !rejected {
                return Ok(None);
            }
            let staged = PreparedWrite::new(&self.path, RESET_MARKER, rejected)?;
            Ok(Some(Box::new(move |commit| {
                let _io = io;
                staged.publish_before(commit)
            })))
        }
    }

    #[cfg(target_os = "macos")]
    fn exclude_from_backup(path: &Path) {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        // The Time Machine exclusion is a binary plist array: ["com.apple.backupd"].
        const VALUE: &[u8] = b"bplist00\xa1\x01_\x10\x11com.apple.backupd\x08\x0a\
            \x00\x00\x00\x00\x00\x00\x01\x01\x00\x00\x00\x00\x00\x00\x00\x02\
            \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x1e";
        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            return;
        };
        // SAFETY: the path and name are NUL-terminated; VALUE is valid for its length.
        let result = unsafe {
            libc::setxattr(
                path.as_ptr(),
                c"com.apple.metadata:com_apple_backup_excludeItem".as_ptr(),
                VALUE.as_ptr().cast(),
                VALUE.len(),
                0,
                libc::XATTR_NOFOLLOW,
            )
        };
        if result != 0 {
            tracing::warn!(error = %io::Error::last_os_error(), "Could not exclude remote device registry from Time Machine");
        }
    }
}

#[cfg(any(target_os = "macos", test))]
pub(super) use file::FileStore;

#[cfg(all(target_os = "macos", not(test)))]
pub(super) struct LegacyKeychain;

#[cfg(all(target_os = "macos", not(test)))]
impl LegacyKeychain {
    const SERVICE: &str = "com.jeffersonalvarez.nexterm";
    const ACCOUNT: &str = "remote.devices.v1";
    const ITEM_NOT_FOUND: i32 = -25300;

    fn without_interaction<T>(
        operation: impl FnOnce() -> security_framework::base::Result<T>,
    ) -> Result<Option<T>, AppError> {
        use security_framework::os::macos::keychain::SecKeychain;
        // This legacy login Keychain can prompt even with SecItem's per-query UI flags.
        // Restore the previous interaction policy as soon as this synchronous call returns.
        let run = || {
            let _no_ui = SecKeychain::user_interaction_allowed()?
                .then(SecKeychain::disable_user_interaction)
                .transpose()?;
            operation().map(Some)
        };
        match run() {
            Ok(data) => Ok(data),
            Err(error) if error.code() == Self::ITEM_NOT_FOUND => Ok(None),
            Err(error) => Err(AppError::Other(format!(
                "Legacy remote device Keychain error ({})",
                error.code()
            ))),
        }
    }
}

#[cfg(all(target_os = "macos", not(test)))]
impl DeviceStore for LegacyKeychain {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
        use security_framework::passwords::get_generic_password;
        Self::without_interaction(|| get_generic_password(Self::SERVICE, Self::ACCOUNT))
            .map(|result| result.map(Zeroizing::new))
    }

    fn write(&self, _: &[u8]) -> Result<(), AppError> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    fn clear(&self) -> Result<(), AppError> {
        use security_framework::passwords::delete_generic_password;
        Self::without_interaction(|| delete_generic_password(Self::SERVICE, Self::ACCOUNT))?;
        Ok(())
    }
}

pub(super) struct UnavailableStore;

impl DeviceStore for UnavailableStore {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
        if cfg!(target_os = "macos") {
            return Err(AppError::Other(
                "Remote app data directory is unavailable".into(),
            ));
        }
        Ok(None)
    }

    fn write(&self, _: &[u8]) -> Result<(), AppError> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    fn clear(&self) -> Result<(), AppError> {
        self.read().map(|_| ())
    }
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct MemoryStore {
    bytes: std::sync::Mutex<Option<Zeroizing<Vec<u8>>>>,
    pub fail_write: std::sync::atomic::AtomicBool,
    pub writes: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
impl DeviceStore for MemoryStore {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
        Ok(self.bytes.lock().unwrap().clone())
    }

    fn write(&self, data: &[u8]) -> Result<(), AppError> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.fail_write.load(Relaxed) {
            return Err(AppError::Other(
                "Injected device store write failure".into(),
            ));
        }
        *self.bytes.lock().unwrap() = Some(Zeroizing::new(data.to_vec()));
        self.writes.fetch_add(1, Relaxed);
        Ok(())
    }

    fn clear(&self) -> Result<(), AppError> {
        self.bytes.lock().unwrap().take();
        Ok(())
    }

    fn prepare_reset(&self, repair_only: bool) -> Result<Option<ResetPlan<'_>>, AppError> {
        Ok((!repair_only).then(|| {
            Box::new(|commit: &mut dyn FnMut() -> Result<(), AppError>| {
                let mut bytes = self.bytes.lock().unwrap();
                let previous = bytes.take();
                let result = commit();
                if result.is_err() {
                    *bytes = previous;
                }
                result
            }) as ResetPlan<'_>
        }))
    }
}

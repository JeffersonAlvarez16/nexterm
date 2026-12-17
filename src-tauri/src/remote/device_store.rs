//! Persistent pairing records. One file commits identity, keys and revocations together.
use crate::error::AppError;
use std::io;
use zeroize::Zeroizing;

pub(super) trait DeviceStore: Send + Sync {
    fn prepare(&self) {}
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError>;
    fn write(&self, data: &[u8]) -> Result<(), AppError>;
    fn confirm_durable(&self) -> Result<(), AppError> {
        Ok(())
    }
    fn clear(&self) -> Result<(), AppError>;
}

#[cfg(any(target_os = "macos", test))]
mod file {
    use super::*;
    use crate::fs_secure::{secure_write_durable, sync_parent_dir, ReplaceOutcome};
    use std::{
        fs::{self, Metadata},
        os::unix::fs::MetadataExt,
        path::{Path, PathBuf},
        sync::{Arc, Once},
    };

    use super::super::{
        endpoint::{check_parent, uid},
        pairing::Registry,
    };

    // A reset must not allow an undeletable legacy Keychain item to be re-imported.
    const RESET_MARKER: &[u8] = b"null";

    pub(in crate::remote) struct FileStore {
        parent: PathBuf,
        path: PathBuf,
        legacy: Arc<dyn DeviceStore>,
        migrate_once: Once,
    }

    impl FileStore {
        pub(in crate::remote) fn new(data: &Path, legacy: Arc<dyn DeviceStore>) -> Self {
            let parent = data.join("remote");
            Self {
                path: parent.join("devices.json"),
                parent,
                legacy,
                migrate_once: Once::new(),
            }
        }

        fn import_legacy(&self) -> Result<(), AppError> {
            if self.metadata()?.is_some() {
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

        fn metadata(&self) -> Result<Option<Metadata>, AppError> {
            match check_parent(&self.parent, false) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                result => {
                    result?;
                    checked_file(&self.path)
                }
            }
        }

        fn publish(&self, data: &[u8]) -> Result<ReplaceOutcome, AppError> {
            check_parent(&self.parent, true)?;
            checked_file(&self.path)?;
            checked_file(&self.path.with_extension("json.tmp"))?;
            let outcome = secure_write_durable(&self.path, data)?;
            #[cfg(target_os = "macos")]
            exclude_from_backup(&self.path);
            Ok(outcome)
        }
    }

    impl DeviceStore for FileStore {
        fn prepare(&self) {
            self.migrate_once.call_once(|| {
                if let Err(error) = self.import_legacy() {
                    tracing::warn!(%error, "Could not finish legacy remote device migration");
                }
            });
        }

        fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
            self.prepare();
            let Some(meta) = self.metadata()? else {
                return Ok(None);
            };
            if meta.mode() & 0o7777 != 0o600 {
                return Err(AppError::Other(
                    "Unsafe remote device registry permissions".into(),
                ));
            }
            let data = Zeroizing::new(fs::read(&self.path)?);
            Ok((data.as_slice() != RESET_MARKER).then_some(data))
        }

        fn write(&self, data: &[u8]) -> Result<(), AppError> {
            if let ReplaceOutcome::DurabilityUnconfirmed(error) = self.publish(data)? {
                // The replacement is already visible; do not deny a pairing that committed.
                tracing::warn!(%error, "Remote device registry is visible, but durability is unconfirmed");
            }
            Ok(())
        }

        fn confirm_durable(&self) -> Result<(), AppError> {
            Ok(sync_parent_dir(&self.path)?)
        }

        fn clear(&self) -> Result<(), AppError> {
            match self.publish(RESET_MARKER)? {
                ReplaceOutcome::Published => Ok(()),
                ReplaceOutcome::DurabilityUnconfirmed(error) => Err(error.into()),
            }
        }
    }

    fn checked_file(path: &Path) -> Result<Option<Metadata>, AppError> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && meta.uid() == uid() && meta.nlink() == 1 => {
                Ok(Some(meta))
            }
            Ok(_) => Err(AppError::Other("Unsafe remote device registry file".into())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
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
}

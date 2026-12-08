//! Persistent pairing records. One item commits identity, keys and revocations together.
use crate::error::AppError;
use zeroize::Zeroizing;

pub(super) trait DeviceStore: Send + Sync {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError>;
    fn write(&self, data: &[u8]) -> Result<(), AppError>;
    fn clear(&self) -> Result<(), AppError>;
}

#[cfg(all(target_os = "macos", not(test)))]
pub(super) struct KeychainStore;

#[cfg(all(target_os = "macos", not(test)))]
impl KeychainStore {
    // The Tauri bundle identifier and a versioned generic-password account name.
    const SERVICE: &str = "com.jeffersonalvarez.nexterm";
    const ACCOUNT: &str = "remote.devices.v1";
    const ITEM_NOT_FOUND: i32 = -25300;
}

#[cfg(all(target_os = "macos", not(test)))]
impl DeviceStore for KeychainStore {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
        use security_framework::passwords::get_generic_password;
        match get_generic_password(Self::SERVICE, Self::ACCOUNT) {
            Ok(data) => Ok(Some(Zeroizing::new(data))),
            Err(error) if error.code() == Self::ITEM_NOT_FOUND => Ok(None),
            Err(error) => Err(keychain_error(error)),
        }
    }

    fn write(&self, data: &[u8]) -> Result<(), AppError> {
        security_framework::passwords::set_generic_password(Self::SERVICE, Self::ACCOUNT, data)
            .map_err(keychain_error)
    }

    fn clear(&self) -> Result<(), AppError> {
        use security_framework::passwords::delete_generic_password;
        match delete_generic_password(Self::SERVICE, Self::ACCOUNT) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == Self::ITEM_NOT_FOUND => Ok(()),
            Err(error) => Err(keychain_error(error)),
        }
    }
}

#[cfg(all(target_os = "macos", not(test)))]
fn keychain_error(error: security_framework::base::Error) -> AppError {
    AppError::Other(format!("Remote device Keychain error ({})", error.code()))
}

#[cfg(not(any(target_os = "macos", test)))]
pub(super) struct UnsupportedStore;

#[cfg(not(any(target_os = "macos", test)))]
impl DeviceStore for UnsupportedStore {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
        Ok(None)
    }

    fn write(&self, _: &[u8]) -> Result<(), AppError> {
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported).into())
    }

    fn clear(&self) -> Result<(), AppError> {
        Ok(())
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

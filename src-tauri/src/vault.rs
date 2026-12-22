// vault.rs — Encrypted credential vault (replaces OS keychain)
//
// All SSH credentials are stored in an AES-256-GCM encrypted file,
// keyed by a master password via Argon2id key derivation.
//
// Vault file format (JSON on disk), version 2:
// {
//   "version": 2,
//   "salt": "<base64 32-byte salt>",
//   "kdf": { "algorithm": "argon2id", "m_cost": 65536, "t_cost": 3, "p_cost": 1 },
//   "verifier": "<base64 nonce(12) + ciphertext + tag(16)>",
//   "credentials": {
//     "<profile_id:type>": "<base64 nonce(12) + ciphertext + tag(16)>"
//   }
// }
//
// Legacy version 1 files (no `kdf`, no `verifier`) are still readable; the
// first successful unlock transparently re-encrypts them as version 2.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aes_gcm::aead::OsRng;
use argon2::Params;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::crypto;
use crate::error::AppError;
use crate::fs_secure;
use crate::secure_mem::LockedKey;

// The KDF + AEAD primitives now live in `crate::crypto`. The items the
// profile-export consumer references (`crate::vault::KdfParams`,
// `crate::vault::argon2_from_params`, `crate::vault::default_kdf_params`) are
// re-exported so that path keeps resolving without changes. `SALT_SIZE` is used
// internally by the `Vault` struct/signatures. vault.rs's public surface is
// unchanged. (`NONCE_SIZE` is imported directly in the test module where the
// v1-migration test still needs it.)
pub(crate) use crate::crypto::{argon2_from_params, default_kdf_params, KdfParams, SALT_SIZE};

/// Vault file name in the app data directory.
const VAULT_FILE: &str = "vault.json";

/// Current vault format version.
const VAULT_VERSION: u32 = 2;

/// Fixed plaintext encrypted under the derived key to verify the master
/// password independently of how many credentials the vault holds. The
/// AES-GCM auth tag also guards the verifier's integrity.
const VERIFIER_PLAINTEXT: &[u8] = b"nexterm-vault-verifier-v2";

// ─── Auto-Lock Decision Logic (pure cores) ──────────────

/// Default idle timeout before the vault auto-locks: 15 minutes.
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 900;

/// Pure decision core for idle auto-lock.
///
/// Returns `true` when the vault should be locked because it has been idle for
/// at least `timeout`. A `timeout` of zero disables auto-lock entirely (the
/// vault never auto-locks regardless of how long it has been idle).
///
/// This is deterministic and side-effect free so it can be unit-tested with
/// explicit `Duration` inputs — no sleeping, no clock reads.
pub fn idle_should_lock(idle_elapsed: Duration, timeout: Duration) -> bool {
    if timeout.is_zero() {
        return false;
    }
    idle_elapsed >= timeout
}

/// Pure decision core for OS-suspend detection via monotonic-clock gap.
///
/// Tauri 2.10 does not expose an OS suspend/resume signal (see the module-level
/// note on `spawn_auto_lock_task` callers), so we infer suspension by watching
/// for a jump in a monotonic timer: while the OS is asleep our periodic tick is
/// frozen, so when it resumes the observed gap between ticks is far larger than
/// the nominal `tick_interval`. A gap exceeding `tick_interval + slack` means
/// time was lost (suspend, debugger pause, or severe scheduling stall) and the
/// vault should be locked defensively.
///
/// Deterministic and side-effect free for unit testing with explicit inputs.
pub fn suspend_gap_detected(
    observed_gap: Duration,
    tick_interval: Duration,
    slack: Duration,
) -> bool {
    observed_gap > tick_interval.saturating_add(slack)
}

// ─── On-Disk Format ─────────────────────────────────────

/// On-disk shape. `kdf` and `verifier` are absent in legacy v1 files, so they
/// are optional here and presence drives the v1-vs-v2 branch in `unlock`.
/// `deny_unknown_fields` makes a corrupt or tampered file fail loudly at parse
/// time instead of silently ignoring junk/typo'd keys.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VaultFile {
    version: u32,
    salt: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    kdf: Option<KdfParams>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    verifier: Option<String>,
    credentials: HashMap<String, String>,
}

// ─── Vault ──────────────────────────────────────────────

pub struct Vault {
    file_path: PathBuf,
    // The in-memory derived key is wrapped in a `LockedKey`, which best-effort
    // `mlock`s (Unix) / `VirtualLock`s (Windows) the 32 bytes into RAM to keep
    // them out of swap/hibernation, and zeroizes them on drop. Best-effort:
    // `RLIMIT_MEMLOCK` / privileges may prevent locking (a warning is logged),
    // and it reduces but does not eliminate swap exposure.
    derived_key: Option<LockedKey>,
    salt: [u8; SALT_SIZE],
    kdf_params: KdfParams,
    credentials: HashMap<String, Vec<u8>>,
}

impl Drop for Vault {
    fn drop(&mut self) {
        self.lock();
    }
}

impl Vault {
    /// Check if vault file exists on disk.
    pub fn exists(data_dir: &Path) -> bool {
        data_dir.join(VAULT_FILE).exists()
    }

    /// Create a new vault with a master password.
    ///
    /// Generates a random salt, derives the encryption key via Argon2id,
    /// and writes an empty vault file to disk.
    pub fn create(data_dir: &Path, master_password: &str) -> Result<Self, AppError> {
        let file_path = data_dir.join(VAULT_FILE);

        // Generate random salt
        let mut salt = [0u8; SALT_SIZE];
        OsRng.fill_bytes(&mut salt);

        // Derive key with the current default KDF params
        let kdf_params = default_kdf_params();
        // Move the derived bytes into a LockedKey (best-effort mlock +
        // zero-on-drop); the Zeroizing source is wiped at end of scope.
        let derived_key = Self::derive_key(master_password, &salt, &kdf_params)?;

        let vault = Vault {
            file_path,
            derived_key: Some(LockedKey::new(*derived_key)),
            salt,
            kdf_params,
            credentials: HashMap::new(),
        };

        vault.create_on_disk(data_dir)?;

        Ok(vault)
    }

    /// Open an existing vault with the master password.
    ///
    /// For v2 vaults the password is validated by decrypting a fixed verifier
    /// (works regardless of credential count). v1 vaults are read with the
    /// legacy KDF params, validated against their credentials (when any), then
    /// transparently re-encrypted and rewritten as v2.
    pub fn unlock(data_dir: &Path, master_password: &str) -> Result<Self, AppError> {
        let file_path = data_dir.join(VAULT_FILE);

        let contents = std::fs::read_to_string(&file_path)
            .map_err(|e| AppError::VaultError(format!("Failed to read vault file: {e}")))?;

        let vault_file: VaultFile = serde_json::from_str(&contents)
            .map_err(|e| AppError::VaultError(format!("Corrupt vault file: {e}")))?;

        // Decode salt (shared by both formats)
        let salt_bytes = BASE64
            .decode(&vault_file.salt)
            .map_err(|e| AppError::VaultError(format!("Invalid salt encoding: {e}")))?;
        if salt_bytes.len() != SALT_SIZE {
            return Err(AppError::VaultError("Invalid salt length".to_string()));
        }
        let mut salt = [0u8; SALT_SIZE];
        salt.copy_from_slice(&salt_bytes);

        // Decode all credentials from base64 (shared by both formats)
        let mut credentials = HashMap::new();
        for (key, b64_val) in &vault_file.credentials {
            let bytes = BASE64.decode(b64_val).map_err(|e| {
                AppError::VaultError(format!("Invalid credential encoding for {key}: {e}"))
            })?;
            credentials.insert(key.clone(), bytes);
        }

        // Branch on the file shape: a v2 file carries `kdf` + `verifier`; a v1
        // file (version 1, no kdf/verifier) takes the legacy migration path.
        let vault = match (vault_file.version, &vault_file.kdf, &vault_file.verifier) {
            (VAULT_VERSION, Some(kdf), Some(verifier_b64)) => {
                let kdf_params = kdf.clone();
                let derived_key = Self::derive_key(master_password, &salt, &kdf_params)?;

                let vault = Vault {
                    file_path,
                    // best-effort mlock + zero-on-drop via LockedKey.
                    derived_key: Some(LockedKey::new(*derived_key)),
                    salt,
                    kdf_params,
                    credentials,
                };

                // Validate the password by decrypting the fixed verifier; an
                // AEAD failure means a wrong password (or tampered verifier).
                let verifier_bytes = BASE64
                    .decode(verifier_b64)
                    .map_err(|e| AppError::VaultError(format!("Invalid verifier encoding: {e}")))?;
                let plaintext = vault
                    .decrypt_raw(&verifier_bytes)
                    .map_err(|_| AppError::VaultWrongPassword)?;
                if plaintext != VERIFIER_PLAINTEXT {
                    return Err(AppError::VaultWrongPassword);
                }

                vault
            }
            (1, None, None) => Self::migrate_v1(file_path, master_password, salt, credentials)?,
            (version, _, _) => {
                return Err(AppError::VaultError(format!(
                    "Unsupported vault version: {version}"
                )));
            }
        };

        // Idempotent migration: re-apply owner-only access to the existing
        // vault file in case it was created by an older version of the app
        // that didn't tighten permissions, or before fs_secure existed.
        if let Err(e) = fs_secure::harden_existing(&vault.file_path) {
            tracing::warn!("Failed to harden existing vault file: {e}");
        }

        Ok(vault)
    }

    /// Read a legacy v1 vault: derive the key with the legacy Argon2 default
    /// params, validate the password against the existing credentials (when
    /// any exist), then re-key with the current default params and rewrite the
    /// file as v2 with a verifier.
    ///
    /// NOTE: an EMPTY v1 vault cannot validate the password (the pre-existing
    /// v1 limitation — there is nothing to decrypt), so we accept any password
    /// for it, migrate, and write the verifier going forward.
    fn migrate_v1(
        file_path: PathBuf,
        master_password: &str,
        salt: [u8; SALT_SIZE],
        legacy_credentials: HashMap<String, Vec<u8>>,
    ) -> Result<Self, AppError> {
        // Legacy v1 used `Argon2::default()` (m=19456, t=2, p=1).
        let legacy_params = KdfParams {
            algorithm: "argon2id".to_string(),
            m_cost: Params::DEFAULT_M_COST,
            t_cost: Params::DEFAULT_T_COST,
            p_cost: Params::DEFAULT_P_COST,
        };
        let legacy_key = Self::derive_key(master_password, &salt, &legacy_params)?;

        // Decrypt all credentials with the legacy key. A non-empty vault thus
        // validates the password here (an AEAD failure ⇒ wrong password).
        let legacy_vault = Vault {
            file_path: file_path.clone(),
            derived_key: Some(LockedKey::new(*legacy_key)),
            salt,
            kdf_params: legacy_params,
            credentials: legacy_credentials,
        };
        let mut plaintext_map: HashMap<String, String> = HashMap::new();
        for (key, encrypted) in &legacy_vault.credentials {
            let plain = legacy_vault
                .decrypt(encrypted)
                .map_err(|_| AppError::VaultWrongPassword)?;
            plaintext_map.insert(key.clone(), plain);
        }

        // Re-key with the current default params and a fresh salt, then
        // re-encrypt every credential. save_to_disk() writes the v2 file with
        // the verifier.
        let mut new_salt = [0u8; SALT_SIZE];
        OsRng.fill_bytes(&mut new_salt);
        let kdf_params = default_kdf_params();
        let new_key = Self::derive_key(master_password, &new_salt, &kdf_params)?;

        let mut vault = Vault {
            file_path,
            derived_key: Some(LockedKey::new(*new_key)),
            salt: new_salt,
            kdf_params,
            credentials: HashMap::new(),
        };
        for (key, plain) in &plaintext_map {
            let encrypted = vault.encrypt(plain)?;
            vault.credentials.insert(key.clone(), encrypted);
        }

        vault.save_to_disk()?;

        Ok(vault)
    }

    /// Store a credential (encrypt + save to disk).
    pub fn store(&mut self, key: &str, value: &str) -> Result<(), AppError> {
        let encrypted = self.encrypt(value)?;
        let mut credentials = self.credentials.clone();
        credentials.insert(key.to_owned(), encrypted);
        self.commit_credentials(credentials)
    }

    /// Get a credential (decrypt from memory).
    ///
    /// The decrypted plaintext is returned wrapped in `Zeroizing` so it is
    /// wiped from the heap when the caller drops it. Callers should keep it
    /// wrapped for as long as possible and avoid copying it into bare `String`s.
    pub fn get(&self, key: &str) -> Result<Option<Zeroizing<String>>, AppError> {
        match self.credentials.get(key) {
            Some(encrypted) => {
                let plaintext = self.decrypt(encrypted)?;
                Ok(Some(Zeroizing::new(plaintext)))
            }
            None => Ok(None),
        }
    }

    /// Check if a credential exists.
    pub fn has(&self, key: &str) -> bool {
        self.credentials.contains_key(key)
    }

    /// Delete a credential.
    pub fn delete(&mut self, key: &str) -> Result<(), AppError> {
        self.delete_keys([key])
    }

    /// Delete credential aliases in a single atomic update.
    pub fn delete_keys<'a>(
        &mut self,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), AppError> {
        let mut credentials = self.credentials.clone();
        for key in keys {
            credentials.remove(key);
        }
        self.commit_credentials(credentials)
    }

    /// Delete all credentials matching any key prefix in one atomic update.
    pub fn delete_by_prefixes(&mut self, prefixes: &[impl AsRef<str>]) -> Result<(), AppError> {
        if prefixes.is_empty() {
            return Ok(());
        }
        let mut credentials = self.credentials.clone();
        credentials.retain(|key, _| {
            !prefixes
                .iter()
                .any(|prefix| key.starts_with(prefix.as_ref()))
        });
        self.commit_credentials(credentials)
    }

    /// Sweep per-user credentials for one profile, leaving two-part legacy
    /// and bastion keys alone. Skip the disk write when nothing needs cleanup.
    pub(crate) fn delete_orphaned_user_credentials(
        &mut self,
        profile_id: uuid::Uuid,
        active_users: &HashSet<uuid::Uuid>,
    ) -> Result<(), AppError> {
        let prefix = format!("{profile_id}:");
        let stale: Vec<_> = self
            .credentials
            .keys()
            .filter(|key| {
                key.strip_prefix(&prefix)
                    .and_then(|rest| rest.split_once(':'))
                    .and_then(|(user, _)| uuid::Uuid::parse_str(user).ok())
                    .is_some_and(|user| !active_users.contains(&user))
            })
            .cloned()
            .collect();
        if stale.is_empty() {
            return Ok(());
        }
        self.delete_keys(stale.iter().map(String::as_str))
    }

    /// Change the master password — re-derive key and re-encrypt all credentials.
    pub fn change_master_password(&mut self, new_password: &str) -> Result<(), AppError> {
        let mut salt = [0u8; SALT_SIZE];
        OsRng.fill_bytes(&mut salt);
        let kdf_params = default_kdf_params();
        let new_key = Self::derive_key(new_password, &salt, &kdf_params)?;
        let mut replacement = Vault {
            file_path: self.file_path.clone(),
            derived_key: Some(LockedKey::new(*new_key)),
            salt,
            kdf_params,
            credentials: HashMap::with_capacity(self.credentials.len()),
        };

        for (key, encrypted) in &self.credentials {
            let plaintext = Zeroizing::new(self.decrypt(encrypted)?);
            let reencrypted = replacement.encrypt(&plaintext)?;
            replacement.credentials.insert(key.clone(), reencrypted);
        }

        replacement.save_to_disk()?;
        *self = replacement;
        Ok(())
    }

    /// Lock the vault — clear derived key from memory. Dropping the
    /// `LockedKey` zeroizes the key bytes and releases the memory lock.
    pub fn lock(&mut self) {
        self.derived_key = None;
    }

    /// Check if the vault is unlocked (has a derived key in memory).
    pub fn is_unlocked(&self) -> bool {
        self.derived_key.is_some()
    }

    // ─── Private Helpers ────────────────────────────────

    /// Derive a 32-byte key from password + salt using Argon2id with the
    /// supplied KDF params. Thin wrapper over [`crypto::derive_key`] kept so the
    /// existing `Self::derive_key(...)` call sites are untouched.
    fn derive_key(
        password: &str,
        salt: &[u8; SALT_SIZE],
        params: &KdfParams,
    ) -> Result<Zeroizing<[u8; 32]>, AppError> {
        crypto::derive_key(password, salt, params)
    }

    /// Encrypt raw bytes → nonce(12) + ciphertext + tag(16) under the vault key.
    fn encrypt_bytes(&self, plaintext: &[u8]) -> Result<Vec<u8>, AppError> {
        let key = self
            .derived_key
            .as_ref()
            .map(LockedKey::as_bytes)
            .ok_or(AppError::VaultLocked)?;
        crypto::encrypt_bytes(key, plaintext)
    }

    /// Encrypt a plaintext string → nonce(12) + ciphertext + tag(16).
    fn encrypt(&self, plaintext: &str) -> Result<Vec<u8>, AppError> {
        self.encrypt_bytes(plaintext.as_bytes())
    }

    /// Decrypt nonce(12) + ciphertext + tag(16) → raw plaintext bytes under the
    /// vault key.
    fn decrypt_raw(&self, data: &[u8]) -> Result<Vec<u8>, AppError> {
        let key = self
            .derived_key
            .as_ref()
            .map(LockedKey::as_bytes)
            .ok_or(AppError::VaultLocked)?;
        crypto::decrypt_raw(key, data)
    }

    /// Decrypt nonce(12) + ciphertext + tag(16) → plaintext string.
    fn decrypt(&self, data: &[u8]) -> Result<String, AppError> {
        let plaintext = self.decrypt_raw(data)?;
        String::from_utf8(plaintext)
            .map_err(|e| AppError::VaultError(format!("Invalid UTF-8 in credential: {e}")))
    }

    fn commit_credentials(
        &mut self,
        credentials: HashMap<String, Vec<u8>>,
    ) -> Result<(), AppError> {
        self.save_credentials(&credentials)?;
        self.credentials = credentials;
        Ok(())
    }

    fn serialize(&self, credentials: &HashMap<String, Vec<u8>>) -> Result<String, AppError> {
        // Encode credentials to base64
        let mut encoded_creds = HashMap::new();
        for (key, bytes) in credentials {
            encoded_creds.insert(key.clone(), BASE64.encode(bytes));
        }

        // Freshly encrypt the verifier under the current key (new nonce each
        // save) so the master password can be validated on the next unlock
        // regardless of credential count.
        let verifier = self.encrypt_bytes(VERIFIER_PLAINTEXT)?;

        let vault_file = VaultFile {
            version: VAULT_VERSION,
            salt: BASE64.encode(self.salt),
            kdf: Some(self.kdf_params.clone()),
            verifier: Some(BASE64.encode(&verifier)),
            credentials: encoded_creds,
        };

        serde_json::to_string_pretty(&vault_file)
            .map_err(|e| AppError::VaultError(format!("Failed to serialize vault: {e}")))
    }

    fn create_on_disk(&self, data_dir: &Path) -> Result<(), AppError> {
        Self::ensure_directory(data_dir)?;
        let json = self.serialize(&self.credentials)?;
        let write_error = |e| AppError::VaultError(format!("Failed to write vault: {e}"));

        // Stage with owner-only access, then publish without replacing an
        // existing path. A failed write never exposes a partial vault.
        let mut temp = tempfile::NamedTempFile::new_in(data_dir).map_err(write_error)?;
        fs_secure::harden_existing(temp.path()).map_err(write_error)?;
        temp.write_all(json.as_bytes()).map_err(write_error)?;
        if cfg!(unix) {
            temp.as_file().sync_all().map_err(write_error)?;
        }
        temp.persist_noclobber(&self.file_path).map_err(|e| {
            if e.error.kind() == io::ErrorKind::AlreadyExists {
                AppError::VaultError("Vault already exists".into())
            } else {
                write_error(e.error)
            }
        })?;
        fs_secure::sync_parent_dir(&self.file_path).map_err(write_error)
    }

    fn ensure_directory(dir: &Path) -> Result<(), AppError> {
        std::fs::create_dir_all(dir)
            .map_err(|e| AppError::VaultError(format!("Failed to create vault directory: {e}")))
    }

    fn save_to_disk(&self) -> Result<(), AppError> {
        self.save_credentials(&self.credentials)
    }

    /// Atomically replace the vault file with owner-only permissions.
    /// An error leaves the old file in place; once published, callers adopt
    /// the replacement even if a warning is logged about its durability.
    fn save_credentials(&self, credentials: &HashMap<String, Vec<u8>>) -> Result<(), AppError> {
        let json = self.serialize(credentials)?;
        if let Some(parent) = self.file_path.parent() {
            Self::ensure_directory(parent)?;
        }

        let outcome = fs_secure::secure_write_durable(&self.file_path, json.as_bytes())
            .map_err(|e| AppError::VaultError(format!("Failed to write vault: {e}")))?;
        if let fs_secure::ReplaceOutcome::DurabilityUnconfirmed(error) = outcome {
            tracing::warn!(%error, "Vault replacement is visible, but durability is unconfirmed");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The v1-migration test hand-builds a legacy vault file, so it needs the
    // raw AEAD + Argon2 types and the nonce size directly (these were trimmed
    // from the module's top-level imports when the primitives moved into
    // `crate::crypto`).
    use crate::crypto::NONCE_SIZE;
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    use argon2::Argon2;

    // ─── Auto-lock decision cores ───────────────────────

    #[test]
    fn idle_locks_when_elapsed_equals_timeout() {
        // Boundary: elapsed exactly at the timeout must lock.
        assert!(idle_should_lock(
            Duration::from_secs(900),
            Duration::from_secs(900)
        ));
    }

    #[test]
    fn idle_locks_when_elapsed_exceeds_timeout() {
        assert!(idle_should_lock(
            Duration::from_secs(901),
            Duration::from_secs(900)
        ));
    }

    #[test]
    fn idle_does_not_lock_before_timeout() {
        assert!(!idle_should_lock(
            Duration::from_secs(899),
            Duration::from_secs(900)
        ));
        assert!(!idle_should_lock(
            Duration::from_secs(0),
            Duration::from_secs(900)
        ));
    }

    #[test]
    fn idle_timeout_zero_disables_autolock() {
        // timeout == 0 means "never auto-lock", even after a huge idle gap.
        assert!(!idle_should_lock(
            Duration::from_secs(0),
            Duration::from_secs(0)
        ));
        assert!(!idle_should_lock(
            Duration::from_secs(u64::MAX / 2),
            Duration::from_secs(0)
        ));
    }

    #[test]
    fn suspend_gap_detected_when_gap_far_exceeds_interval() {
        // 5s tick + 2s slack tolerated; a 60s gap implies the OS was asleep.
        assert!(suspend_gap_detected(
            Duration::from_secs(60),
            Duration::from_secs(5),
            Duration::from_secs(2)
        ));
    }

    #[test]
    fn suspend_gap_not_detected_for_normal_jitter() {
        // A tick slightly late (within tick + slack) is normal scheduling
        // jitter, not a suspend — must not trigger.
        assert!(!suspend_gap_detected(
            Duration::from_secs(6),
            Duration::from_secs(5),
            Duration::from_secs(2)
        ));
        // Exactly at the tolerance boundary is still not a suspend.
        assert!(!suspend_gap_detected(
            Duration::from_secs(7),
            Duration::from_secs(5),
            Duration::from_secs(2)
        ));
    }

    #[test]
    fn audit_create_refuses_existing_vault() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "old-pass").unwrap();
        vault.store("profile:password", "original").unwrap();
        let path = dir.path().join(VAULT_FILE);
        let before = std::fs::read(&path).unwrap();

        let result = Vault::create(dir.path(), "new-pass").map(|_| ());
        assert!(
            matches!(result, Err(AppError::VaultError(ref msg)) if msg == "Vault already exists"),
            "{result:?}"
        );
        assert_eq!(std::fs::read(path).unwrap(), before);
        let reopened = Vault::unlock(dir.path(), "old-pass").unwrap();
        assert_eq!(
            reopened
                .get("profile:password")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("original")
        );
    }

    #[cfg(unix)]
    #[test]
    fn t1b_create_and_replace_keep_vault_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(VAULT_FILE);
        let mode = || std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let mut vault = Vault::create(dir.path(), "password").unwrap();
        assert_eq!(mode(), 0o600);
        vault.store("profile:password", "fixture").unwrap();
        assert_eq!(mode(), 0o600);
    }

    fn block_vault_write(dir: &Path) -> (Vec<u8>, PathBuf) {
        let before = std::fs::read(dir.join(VAULT_FILE)).unwrap();
        let blocker = dir.join("vault.json.tmp");
        std::fs::create_dir(&blocker).unwrap();
        (before, blocker)
    }

    #[test]
    fn audit_failed_store_does_not_replace_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "password").unwrap();
        vault.store("existing", "original").unwrap();
        let (before, _) = block_vault_write(dir.path());

        for key in ["existing", "new"] {
            assert!(
                matches!(vault.store(key, "changed"), Err(AppError::VaultError(ref msg)) if msg.starts_with("Failed to write vault: "))
            );
        }
        assert_eq!(
            vault
                .get("existing")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("original")
        );
        assert!(!vault.has("new"));
        assert_eq!(std::fs::read(dir.path().join(VAULT_FILE)).unwrap(), before);
    }

    #[test]
    fn audit_failed_delete_keeps_credential() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "password").unwrap();
        vault.store("profile:password", "original").unwrap();
        let (before, _) = block_vault_write(dir.path());

        assert!(
            matches!(vault.delete("profile:password"), Err(AppError::VaultError(ref msg)) if msg.starts_with("Failed to write vault: "))
        );
        assert_eq!(
            vault
                .get("profile:password")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("original")
        );
        assert_eq!(std::fs::read(dir.path().join(VAULT_FILE)).unwrap(), before);
    }

    #[test]
    fn audit_failed_prefix_delete_keeps_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "password").unwrap();
        for key in ["profile:password", "profile:other", "other:password"] {
            vault.store(key, key).unwrap();
        }
        let (before, _) = block_vault_write(dir.path());

        assert!(
            matches!(vault.delete_by_prefixes(&["profile:"]), Err(AppError::VaultError(ref msg)) if msg.starts_with("Failed to write vault: "))
        );
        for key in ["profile:password", "profile:other", "other:password"] {
            assert_eq!(
                vault.get(key).unwrap().as_deref().map(String::as_str),
                Some(key)
            );
        }
        assert_eq!(std::fs::read(dir.path().join(VAULT_FILE)).unwrap(), before);
    }

    #[test]
    fn audit_failed_password_change_keeps_original_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "old-pass").unwrap();
        vault.store("existing", "original").unwrap();
        let (before, blocker) = block_vault_write(dir.path());

        assert!(
            matches!(vault.change_master_password("new-pass"), Err(AppError::VaultError(ref msg)) if msg.starts_with("Failed to write vault: "))
        );
        assert!(vault.is_unlocked());
        assert_eq!(
            vault
                .get("existing")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("original")
        );
        assert_eq!(std::fs::read(dir.path().join(VAULT_FILE)).unwrap(), before);

        std::fs::remove_dir(blocker).unwrap();
        vault.store("later", "value").unwrap();
        let reopened = Vault::unlock(dir.path(), "old-pass").unwrap();
        assert_eq!(
            reopened
                .get("existing")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("original")
        );
        assert_eq!(
            reopened
                .get("later")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("value")
        );
        assert!(matches!(
            Vault::unlock(dir.path(), "new-pass"),
            Err(AppError::VaultWrongPassword)
        ));
    }

    fn read_vault_json(dir: &Path) -> serde_json::Value {
        let contents = std::fs::read_to_string(dir.join(VAULT_FILE)).unwrap();
        serde_json::from_str(&contents).unwrap()
    }

    #[test]
    fn unlock_empty_vault_rejects_wrong_password() {
        let dir = tempfile::tempdir().unwrap();
        {
            let _vault = Vault::create(dir.path(), "correct-horse").unwrap();
        }

        let result = Vault::unlock(dir.path(), "wrong").map(|_| ());
        assert!(
            matches!(result, Err(AppError::VaultWrongPassword)),
            "empty vault must reject a wrong master password, got {result:?}"
        );
    }

    #[test]
    fn unlock_empty_vault_accepts_correct_password() {
        let dir = tempfile::tempdir().unwrap();
        {
            let _vault = Vault::create(dir.path(), "correct-horse").unwrap();
        }

        let vault = Vault::unlock(dir.path(), "correct-horse").unwrap();
        assert!(vault.is_unlocked());
    }

    #[test]
    fn unlock_nonempty_rejects_wrong_password() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut vault = Vault::create(dir.path(), "correct-horse").unwrap();
            vault.store("p1:password", "s3cr3t").unwrap();
        }

        let result = Vault::unlock(dir.path(), "wrong").map(|_| ());
        assert!(
            matches!(result, Err(AppError::VaultWrongPassword)),
            "non-empty vault must reject a wrong master password, got {result:?}"
        );
    }

    #[test]
    fn unlock_nonempty_accepts_correct() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut vault = Vault::create(dir.path(), "correct-horse").unwrap();
            vault.store("p1:password", "s3cr3t").unwrap();
        }

        let vault = Vault::unlock(dir.path(), "correct-horse").unwrap();
        assert!(vault.is_unlocked());
        assert_eq!(
            vault.get("p1:password").unwrap().map(|z| z.to_string()),
            Some("s3cr3t".to_string())
        );
    }

    #[test]
    fn vault_file_persists_kdf_params() {
        let dir = tempfile::tempdir().unwrap();
        {
            let _vault = Vault::create(dir.path(), "correct-horse").unwrap();
        }

        let json = read_vault_json(dir.path());
        assert_eq!(json["version"], 2);
        assert_eq!(json["kdf"]["algorithm"], "argon2id");
        assert_eq!(json["kdf"]["m_cost"], 65536);
        assert_eq!(json["kdf"]["t_cost"], 3);
        assert_eq!(json["kdf"]["p_cost"], 1);
        let verifier = json["verifier"].as_str().unwrap();
        assert!(
            !verifier.is_empty(),
            "verifier must be present and non-empty"
        );
    }

    /// Hand-write a legacy v1 vault file (old shape: no `kdf`, no `verifier`),
    /// using the legacy Argon2 default params, and confirm `unlock` migrates it.
    #[test]
    fn v1_vault_migrates_to_v2() {
        let dir = tempfile::tempdir().unwrap();
        let password = "correct-horse";

        // Build a legacy v1 file by hand.
        let mut salt = [0u8; SALT_SIZE];
        OsRng.fill_bytes(&mut salt);
        let legacy_key = legacy_derive_key(password, &salt);

        // Encrypt one credential with the legacy key the same way v1 did.
        let plaintext = "s3cr3t";
        let cipher = Aes256Gcm::new_from_slice(&legacy_key).unwrap();
        let mut nonce_bytes = [0u8; NONCE_SIZE];
        OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ct = cipher.encrypt(nonce, plaintext.as_bytes()).unwrap();
        let mut blob = Vec::with_capacity(NONCE_SIZE + ct.len());
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&ct);

        let mut creds = HashMap::new();
        creds.insert("p1:password".to_string(), BASE64.encode(&blob));

        let v1 = serde_json::json!({
            "version": 1,
            "salt": BASE64.encode(salt),
            "credentials": creds,
        });
        std::fs::write(
            dir.path().join(VAULT_FILE),
            serde_json::to_string_pretty(&v1).unwrap(),
        )
        .unwrap();

        // Wrong password on a non-empty v1 vault must fail.
        let wrong = Vault::unlock(dir.path(), "nope").map(|_| ());
        assert!(
            matches!(wrong, Err(AppError::VaultWrongPassword)),
            "v1 unlock with wrong password must fail, got {wrong:?}"
        );

        // Correct password unlocks and decrypts the credential.
        let vault = Vault::unlock(dir.path(), password).unwrap();
        assert_eq!(
            vault.get("p1:password").unwrap().map(|z| z.to_string()),
            Some(plaintext.to_string())
        );
        drop(vault);

        // The file on disk has been upgraded to v2 with a verifier.
        let json = read_vault_json(dir.path());
        assert_eq!(json["version"], 2);
        assert!(json["verifier"].as_str().is_some_and(|v| !v.is_empty()));
        assert_eq!(json["kdf"]["m_cost"], 65536);

        // And it still opens with the correct password after migration.
        let reopened = Vault::unlock(dir.path(), password).unwrap();
        assert_eq!(
            reopened.get("p1:password").unwrap().map(|z| z.to_string()),
            Some(plaintext.to_string())
        );
    }

    #[test]
    fn change_master_password_rotates_verifier() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut vault = Vault::create(dir.path(), "old-pass").unwrap();
            vault.store("p1:password", "s3cr3t").unwrap();
            let salt_before = read_vault_json(dir.path())["salt"]
                .as_str()
                .unwrap()
                .to_string();
            vault.change_master_password("new-pass").unwrap();
            let salt_after = read_vault_json(dir.path())["salt"]
                .as_str()
                .unwrap()
                .to_string();
            assert_ne!(
                salt_before, salt_after,
                "salt must rotate on password change"
            );
        }

        // Old password no longer works.
        let old = Vault::unlock(dir.path(), "old-pass").map(|_| ());
        assert!(
            matches!(old, Err(AppError::VaultWrongPassword)),
            "old password must fail after change, got {old:?}"
        );

        // New password works and credential survives.
        let vault = Vault::unlock(dir.path(), "new-pass").unwrap();
        assert_eq!(
            vault.get("p1:password").unwrap().map(|z| z.to_string()),
            Some("s3cr3t".to_string())
        );
    }

    /// Derive a key with the legacy Argon2 default params (m=19456, t=2, p=1),
    /// matching how v1 vaults were created via `Argon2::default()`.
    fn legacy_derive_key(password: &str, salt: &[u8; SALT_SIZE]) -> [u8; 32] {
        let mut key = [0u8; 32];
        Argon2::default()
            .hash_password_into(password.as_bytes(), salt, &mut key)
            .unwrap();
        key
    }
}

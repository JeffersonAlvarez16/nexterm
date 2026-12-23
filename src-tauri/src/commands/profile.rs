// commands/profile.rs — Profile CRUD Tauri commands
//
// Handles: save_profile, load_profiles, delete_profile, get_profile,
//          export_profiles, import_profiles
//
// Credential storage is now handled by commands/vault.rs via the encrypted vault.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{Manager, State};
use uuid::Uuid;

use aes_gcm::aead::{Aead, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;

use crate::error::AppError;
use crate::profile::{self, AuthMethodConfig, ConnectionProfile, UserCredential};
use crate::state::{AppState, SessionState};
use crate::vault::Vault;

// ─── Helpers ────────────────────────────────────────────

/// Get the app data dir from the Tauri app handle
fn get_app_data_dir(app: &tauri::AppHandle) -> Option<std::path::PathBuf> {
    app.path().app_data_dir().ok()
}

// ─── Profile CRUD Commands ──────────────────────────────

#[tauri::command]
pub async fn save_profile(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    profile_data: ConnectionProfile,
) -> Result<Uuid, AppError> {
    save_profile_at(&state, get_app_data_dir(&app).as_ref(), profile_data).await
}

async fn save_profile_at(
    state: &AppState,
    app_data_dir: Option<&PathBuf>,
    mut profile_data: ConnectionProfile,
) -> Result<Uuid, AppError> {
    profile_data.validate()?;
    profile_data.updated_at = chrono::Utc::now();

    let mut profiles = state.profiles.lock().await;

    // Check if updating existing or creating new.
    let mut updated = profiles.clone();
    let mut removed_user = false;
    if let Some(existing) = updated.iter_mut().find(|p| p.id == profile_data.id) {
        removed_user = existing
            .users
            .iter()
            .any(|user| !profile_data.users.iter().any(|saved| saved.id == user.id));
        // Preserve display_order on update unless explicitly changed
        if profile_data.display_order == 0 && existing.display_order != 0 {
            profile_data.display_order = existing.display_order;
        }
        *existing = profile_data.clone();
    } else {
        // New profile — assign next available display_order
        let max_order = updated.iter().map(|p| p.display_order).max().unwrap_or(0);
        profile_data.display_order = max_order + 1;
        profile_data.created_at = chrono::Utc::now();
        updated.push(profile_data.clone());
    }

    // Match delete_profile_at: profiles first, then the vault, and only
    // remove credentials once the profile write has succeeded.
    let cleanup = {
        let mut guard = state.vault.lock().await;
        if removed_user
            && !guard.as_ref().is_some_and(Vault::is_unlocked)
            && (guard.is_some() || app_data_dir.is_some_and(|dir| Vault::exists(dir)))
        {
            return Err(AppError::VaultLocked);
        }
        profile::save_profiles_to_disk(&updated, app_data_dir)?;
        if let Some(vault) = guard.as_mut().filter(|vault| vault.is_unlocked()) {
            let active_users: HashSet<_> = updated
                .iter()
                .filter(|row| row.id == profile_data.id)
                .flat_map(|row| row.users.iter().map(|user| user.id))
                .collect();
            vault
                .delete_orphaned_user_credentials(profile_data.id, &active_users)
                .map_err(|e| {
                    AppError::ProfileError(format!(
                        "Profile saved, but failed to delete vault credentials: {e}"
                    ))
                })
        } else {
            Ok(())
        }
    };

    #[cfg(all(desktop, unix))]
    state.remote.sync_profiles(&updated).await;
    *profiles = updated;

    cleanup?;
    Ok(profile_data.id)
}

#[tauri::command]
pub async fn load_profiles(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ConnectionProfile>, AppError> {
    load_profiles_at(&state, get_app_data_dir(&app).as_ref()).await
}

pub(crate) async fn load_profiles_at(
    state: &AppState,
    app_data_dir: Option<&PathBuf>,
) -> Result<Vec<ConnectionProfile>, AppError> {
    // Keep disk load and publication ordered with save_profile_at.
    let mut profiles = state.profiles.lock().await;
    let loaded = profile::load_profiles_from_disk(app_data_dir)?;
    #[cfg(all(desktop, unix))]
    state.remote.sync_profiles(&loaded).await;
    *profiles = loaded.clone();

    Ok(loaded)
}

#[tauri::command]
pub async fn delete_profile(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    profile_id: Uuid,
) -> Result<(), AppError> {
    delete_profile_at(&state, get_app_data_dir(&app).as_ref(), profile_id).await
}

async fn delete_profile_at(
    state: &AppState,
    app_data_dir: Option<&PathBuf>,
    profile_id: Uuid,
) -> Result<(), AppError> {
    let mut profiles = state.profiles.lock().await;
    // Serialize this check with publication of a pending phone connection.
    {
        let sessions = state.sessions.lock().await;
        for session in sessions.values() {
            if session.profile.id == profile_id
                && !matches!(session.state, SessionState::Disconnected)
            {
                return Err(AppError::ProfileError(format!(
                    "Cannot delete profile: it has an active session ({}). Disconnect first.",
                    session.id
                )));
            }
        }
    }

    let mut updated = profiles.clone();
    let mut credential_ids = vec![profile_id];
    updated.retain(|p| {
        if p.id != profile_id {
            return true;
        }
        credential_ids.extend(p.jump_host.as_ref().map(|jump| jump.id));
        false
    });
    if updated.len() == profiles.len() {
        return Err(AppError::ProfileError(format!(
            "Profile not found: {profile_id}"
        )));
    }

    // Use the same lock order as export_profiles. Keeping the vault guard
    // prevents a lock/reset between the check and credential cleanup.
    let mut vault = state.vault.lock().await;
    let unlocked = vault.as_mut().filter(|vault| vault.is_unlocked());
    if unlocked.is_none() && app_data_dir.is_some_and(|dir| Vault::exists(dir)) {
        return Err(AppError::VaultLocked);
    }

    profile::save_profiles_to_disk(&updated, app_data_dir)?;
    #[cfg(all(desktop, unix))]
    state.remote.sync_profiles(&updated).await;
    *profiles = updated;

    // Do not remove credentials if the profile save failed. If the separate
    // vault write fails after the profile was saved, report the partial result.
    if let Some(vault) = unlocked {
        // Profile IDs and bastion IDs use the same vault namespace. Never
        // remove credentials from a namespace a remaining profile still uses.
        let prefixes: Vec<_> = credential_ids
            .into_iter()
            .filter(|id| {
                !profiles
                    .iter()
                    .any(|p| p.id == *id || p.jump_host.as_ref().is_some_and(|jump| jump.id == *id))
            })
            .map(|id| format!("{id}:"))
            .collect();
        vault.delete_by_prefixes(&prefixes).map_err(|e| {
            AppError::ProfileError(format!(
                "Profile deleted, but failed to delete vault credentials: {e}"
            ))
        })?;
    }
    Ok(())
}

#[tauri::command]
pub async fn get_profile(
    state: State<'_, AppState>,
    profile_id: Uuid,
) -> Result<ConnectionProfile, AppError> {
    get_profile_for(&state, profile_id).await
}

async fn get_profile_for(
    state: &AppState,
    profile_id: Uuid,
) -> Result<ConnectionProfile, AppError> {
    let profiles = state.profiles.lock().await;
    profiles
        .iter()
        .find(|p| p.id == profile_id)
        .cloned()
        .ok_or_else(|| AppError::ProfileError(format!("Profile not found: {profile_id}")))
}

// ─── Reorder Profiles ───────────────────────────────

#[tauri::command]
pub async fn reorder_profiles(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    profile_ids: Vec<Uuid>,
) -> Result<(), AppError> {
    reorder_profiles_at(&state, get_app_data_dir(&app).as_ref(), &profile_ids).await
}

async fn reorder_profiles_at(
    state: &AppState,
    app_data_dir: Option<&PathBuf>,
    profile_ids: &[Uuid],
) -> Result<(), AppError> {
    let mut profiles = state.profiles.lock().await;
    let mut updated = profiles.clone();

    // Update display_order based on the position in the provided list
    for (index, id) in profile_ids.iter().enumerate() {
        if let Some(profile) = updated.iter_mut().find(|p| &p.id == id) {
            profile.display_order = index as i32;
        }
    }

    updated.sort_by_key(|p| p.display_order);
    profile::save_profiles_to_disk(&updated, app_data_dir)?;
    #[cfg(all(desktop, unix))]
    state.remote.sync_profiles(&updated).await;
    *profiles = updated;

    Ok(())
}

// ─── Export / Import ────────────────────────────────────

/// Exported user credential within a v2 export.
#[derive(Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
struct ExportedUser {
    username: String,
    auth_method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    private_key_path: Option<String>,
    #[serde(default)]
    is_default: bool,
    /// Active password or passphrase — only present in encrypted exports.
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    passphrase: Option<String>,
}

/// A single exported profile — safe metadata only, no secrets.
/// v1: had top-level `username`, `auth_method`, `password`
/// v2: has `users` array
#[derive(Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
struct ExportedProfile {
    name: String,
    host: String,
    port: u16,
    /// v2 format: array of users
    #[serde(default)]
    users: Vec<ExportedUser>,
    /// Legacy v1 fields — used for importing old exports
    #[serde(default, skip_serializing)]
    username: Option<String>,
    #[serde(default, skip_serializing)]
    auth_method: Option<String>,
    #[serde(default, skip_serializing)]
    private_key_path: Option<String>,
    #[serde(default, skip_serializing)]
    password: Option<String>,
}

/// Top-level export envelope (plain JSON).
#[derive(Debug, Serialize, serde::Deserialize)]
struct ExportEnvelope {
    version: u32,
    app: String,
    exported_at: String,
    profiles: Vec<ExportedProfile>,
}

/// Encrypted export file format: magic + salt(32) + nonce(12) + ciphertext.
const ENCRYPTED_EXPORT_MAGIC: &[u8] = b"RMKT";
const EXPORT_SALT_SIZE: usize = 32;
const EXPORT_NONCE_SIZE: usize = 12;

/// Result returned to the frontend after import.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub imported: u32,
    pub skipped: u32,
    pub errors: Vec<String>,
}

impl From<&ConnectionProfile> for ExportedProfile {
    fn from(p: &ConnectionProfile) -> Self {
        let users: Vec<ExportedUser> = p
            .users
            .iter()
            .map(|u| {
                let (auth_method, private_key_path) = match &u.auth_method {
                    AuthMethodConfig::Password => ("password".to_string(), None),
                    AuthMethodConfig::PublicKey {
                        private_key_path, ..
                    } => ("publickey".to_string(), Some(private_key_path.clone())),
                    AuthMethodConfig::KeyboardInteractive => {
                        ("keyboard-interactive".to_string(), None)
                    }
                    // Agent auth carries no key path — only the optional pin,
                    // which is non-secret and exported via the token suffix so a
                    // re-import preserves it (see the import arms below).
                    AuthMethodConfig::Agent { key_id } => match key_id {
                        Some(id) => (format!("agent:{id}"), None),
                        None => ("agent".to_string(), None),
                    },
                };
                ExportedUser {
                    username: u.username.clone(),
                    auth_method,
                    private_key_path,
                    is_default: u.is_default,
                    password: None,
                    passphrase: None,
                }
            })
            .collect();
        ExportedProfile {
            name: p.name.clone(),
            host: p.host.clone(),
            port: p.port,
            users,
            // Legacy fields not serialized
            username: None,
            auth_method: None,
            private_key_path: None,
            password: None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    count: u32,
    permissions_warning: bool,
}

#[tauri::command]
pub async fn export_profiles(
    state: State<'_, AppState>,
    export_path: String,
    include_credentials: bool,
    export_password: Option<String>,
) -> Result<ExportResult, AppError> {
    export_profiles_at(
        &state,
        Path::new(&export_path),
        include_credentials,
        export_password,
    )
    .await
}

async fn export_profiles_at(
    state: &AppState,
    export_path: &Path,
    include_credentials: bool,
    export_password: Option<String>,
) -> Result<ExportResult, AppError> {
    let profiles = state.profiles.lock().await;

    if profiles.is_empty() {
        return Err(AppError::ProfileError("No profiles to export".to_string()));
    }

    if include_credentials && export_password.is_none() {
        return Err(AppError::ProfileError(
            "Export password is required when including credentials".to_string(),
        ));
    }

    let mut exported: Vec<ExportedProfile> = profiles.iter().map(ExportedProfile::from).collect();
    let count = exported.len() as u32;

    if include_credentials {
        let vault_guard = state.vault.lock().await;
        let vault = vault_guard
            .as_ref()
            .filter(|vault| vault.is_unlocked())
            .ok_or(AppError::VaultLocked)?;
        for (profile, exported) in profiles.iter().zip(&mut exported) {
            for (user, row) in profile.users.iter().zip(&mut exported.users) {
                let (kind, field) = match user.auth_method {
                    AuthMethodConfig::Password => ("password", &mut row.password),
                    AuthMethodConfig::PublicKey { .. } => ("passphrase", &mut row.passphrase),
                    _ => continue,
                };
                // Prefer the per-user entry, with legacy fallback.
                if let Some(value) = super::vault::get_credential_from_vault(
                    vault,
                    &profile.id,
                    Some(&user.id),
                    kind,
                )? {
                    *field = Some(value.to_string());
                }
            }
        }
    }

    let envelope = ExportEnvelope {
        version: 2,
        app: "NexTerm".to_string(),
        exported_at: chrono::Utc::now().to_rfc3339(),
        profiles: exported,
    };

    let json = serde_json::to_string_pretty(&envelope)?;

    let bytes = if include_credentials {
        let password = export_password.unwrap();
        encrypt_export_data(json.as_bytes(), &password)?
    } else {
        json.into_bytes()
    };
    write_profile_export(
        export_path,
        &bytes,
        count,
        crate::fs_secure::best_effort_harden,
    )
}

fn write_profile_export(
    path: &Path,
    bytes: &[u8],
    count: u32,
    harden: impl FnOnce(&Path) -> bool,
) -> Result<ExportResult, AppError> {
    std::fs::write(path, bytes)
        .map_err(|e| AppError::ProfileError(format!("Failed to write export file: {e}")))?;
    Ok(ExportResult {
        count,
        permissions_warning: !harden(path),
    })
}

#[tauri::command]
pub async fn import_profiles(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    import_path: String,
    import_password: Option<String>,
) -> Result<ImportResult, AppError> {
    import_profiles_at(
        &state,
        get_app_data_dir(&app).as_ref(),
        Path::new(&import_path),
        import_password,
    )
    .await
}

async fn import_profiles_at(
    state: &AppState,
    app_data_dir: Option<&PathBuf>,
    import_path: &Path,
    import_password: Option<String>,
) -> Result<ImportResult, AppError> {
    // Detect file type by extension or magic bytes
    let raw_bytes = std::fs::read(import_path)
        .map_err(|e| AppError::ProfileError(format!("Failed to read import file: {e}")))?;

    let is_encrypted = raw_bytes.starts_with(ENCRYPTED_EXPORT_MAGIC);

    let contents = if is_encrypted {
        let password = import_password.ok_or_else(|| {
            AppError::ProfileError("Import password is required for encrypted exports".to_string())
        })?;
        let decrypted = decrypt_export_data(&raw_bytes, &password)?;
        String::from_utf8(decrypted)
            .map_err(|e| AppError::ProfileError(format!("Invalid decrypted data: {e}")))?
    } else {
        String::from_utf8(raw_bytes)
            .map_err(|e| AppError::ProfileError(format!("Invalid file encoding: {e}")))?
    };

    let envelope: ExportEnvelope = serde_json::from_str(&contents).map_err(|e| {
        // Deserialization errors may quote input values, including credentials.
        AppError::ProfileError(format!(
            "Invalid import file format at line {}, column {}",
            e.line(),
            e.column()
        ))
    })?;

    if envelope.app != "NexTerm" {
        return Err(AppError::ProfileError(
            "File is not a NexTerm export".to_string(),
        ));
    }

    let has_secret = |value: Option<&str>| value.is_some_and(|s| !s.is_empty());
    let contains_credentials = envelope.profiles.iter().any(|row| {
        has_secret(row.password.as_deref())
            || row.users.iter().any(|user| {
                has_secret(user.password.as_deref()) || has_secret(user.passphrase.as_deref())
            })
    });

    let mut profiles = state.profiles.lock().await;
    // Lock before changing any profile, and hold through credential writes.
    let mut vault_guard = if contains_credentials {
        Some(state.vault.lock().await)
    } else {
        None
    };
    let vault = vault_guard
        .as_deref_mut()
        .and_then(Option::as_mut)
        .filter(|vault| vault.is_unlocked());
    if contains_credentials && vault.is_none() {
        return Err(AppError::VaultLocked);
    }

    let mut updated = profiles.clone();
    let mut imported: u32 = 0;
    let mut skipped: u32 = 0;
    let mut errors: Vec<String> = Vec::new();
    let mut credentials_to_store = Vec::new();

    for ep in &envelope.profiles {
        // Duplicate check: same name + host
        let is_duplicate = updated
            .iter()
            .any(|existing| existing.name == ep.name && existing.host == ep.host);

        if is_duplicate {
            skipped += 1;
            continue;
        }

        // Validate required fields
        if ep.name.trim().is_empty() || ep.host.trim().is_empty() {
            errors.push(format!("Skipped invalid profile: '{}'", ep.name));
            continue;
        }

        // Build users array — either from v2 `users` field or v1 legacy fields
        let users: Vec<UserCredential> = if !ep.users.is_empty() {
            // v2 format: reconstruct UserCredentials from exported users
            ep.users
                .iter()
                .map(|eu| {
                    let auth_method = match eu.auth_method.as_str() {
                        "publickey" => AuthMethodConfig::PublicKey {
                            private_key_path: eu
                                .private_key_path
                                .clone()
                                .unwrap_or_else(|| "~/.ssh/id_rsa".to_string()),
                            passphrase_in_keychain: eu
                                .passphrase
                                .as_ref()
                                .is_some_and(|value| !value.is_empty()),
                        },
                        "keyboard-interactive" => AuthMethodConfig::KeyboardInteractive,
                        "agent" => AuthMethodConfig::Agent { key_id: None },
                        other if other.starts_with("agent:") => AuthMethodConfig::Agent {
                            key_id: Some(other["agent:".len()..].to_string()),
                        },
                        _ => AuthMethodConfig::Password,
                    };
                    UserCredential {
                        id: Uuid::new_v4(),
                        username: eu.username.clone(),
                        auth_method,
                        is_default: eu.is_default,
                    }
                })
                .collect()
        } else if let Some(ref username) = ep.username {
            // v1 format: single user from top-level fields
            if username.trim().is_empty() {
                errors.push(format!(
                    "Skipped invalid profile: '{}' (no username)",
                    ep.name
                ));
                continue;
            }
            let auth_method = match ep.auth_method.as_deref().unwrap_or("password") {
                "publickey" => AuthMethodConfig::PublicKey {
                    private_key_path: ep
                        .private_key_path
                        .clone()
                        .unwrap_or_else(|| "~/.ssh/id_rsa".to_string()),
                    passphrase_in_keychain: false,
                },
                "keyboard-interactive" => AuthMethodConfig::KeyboardInteractive,
                "agent" => AuthMethodConfig::Agent { key_id: None },
                other if other.starts_with("agent:") => AuthMethodConfig::Agent {
                    key_id: Some(other["agent:".len()..].to_string()),
                },
                _ => AuthMethodConfig::Password,
            };
            vec![UserCredential {
                id: Uuid::new_v4(),
                username: username.clone(),
                auth_method,
                is_default: true,
            }]
        } else {
            errors.push(format!("Skipped profile with no users: '{}'", ep.name));
            continue;
        };

        let now = chrono::Utc::now();
        let new_id = Uuid::new_v4();
        let max_order = updated.iter().map(|p| p.display_order).max().unwrap_or(0);
        let new_profile = ConnectionProfile {
            id: new_id,
            name: ep.name.clone(),
            host: ep.host.clone(),
            port: ep.port,
            // Imported profiles never carry a bastion config (the export format
            // does not include one). Bastion setup is configured after import.
            jump_host: None,
            username: None,
            auth_method: None,
            users: users.clone(),
            startup_directory: None,
            startup_commands: Vec::new(),
            folder: None,
            environment: None,
            tunnels: Vec::new(),
            display_order: max_order + 1,
            created_at: now,
            updated_at: now,
        };

        // Pair by row, not username: users are constructed in export order.
        for (user, row) in users.iter().zip(&ep.users) {
            let (kind, value) = match user.auth_method {
                AuthMethodConfig::Password => ("password", row.password.as_deref()),
                AuthMethodConfig::PublicKey { .. } => ("passphrase", row.passphrase.as_deref()),
                _ => continue,
            };
            if let Some(value) = value.filter(|value| !value.is_empty()) {
                credentials_to_store.push((new_id, user.id, kind, value));
            }
        }
        if ep.users.is_empty() {
            if let (Some(user), Some(password)) = (users.first(), ep.password.as_deref()) {
                if matches!(user.auth_method, AuthMethodConfig::Password) && !password.is_empty() {
                    credentials_to_store.push((new_id, user.id, "password", password));
                }
            }
        }

        updated.push(new_profile);
        imported += 1;
    }

    if imported > 0 {
        profile::save_profiles_to_disk(&updated, app_data_dir)?;
        #[cfg(all(desktop, unix))]
        state.remote.sync_profiles(&updated).await;
        *profiles = updated;
    }

    if let Some(vault) = vault {
        for (profile_id, user_id, kind, value) in credentials_to_store {
            let key = super::vault::vault_key(&profile_id, Some(&user_id), kind);
            if let Err(e) = vault.store(&key, value) {
                errors.push(format!("Failed to store credential: {e}"));
            }
        }
    }

    Ok(ImportResult {
        imported,
        skipped,
        errors,
    })
}

// ─── Encryption Helpers ─────────────────────────────────

/// Derive a 32-byte export key from password + salt using the supplied
/// Argon2id KDF params.
fn derive_export_key_with(
    password: &str,
    salt: &[u8],
    params: &crate::vault::KdfParams,
) -> Result<[u8; 32], AppError> {
    let mut key = [0u8; 32];
    crate::vault::argon2_from_params(params)
        .map_err(|e| AppError::ProfileError(format!("Key derivation init failed: {e}")))?
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| AppError::ProfileError(format!("Key derivation failed: {e}")))?;
    Ok(key)
}

/// Derive a 32-byte key from password + salt using the same shared KDF params
/// the credential vault uses (see `vault::default_kdf_params`), so new exports
/// stay consistent across the app.
fn derive_export_key(password: &str, salt: &[u8]) -> Result<[u8; 32], AppError> {
    derive_export_key_with(password, salt, &crate::vault::default_kdf_params())
}

/// Legacy export KDF params (Argon2 0.5 `Argon2::default()`: m=19456, t=2, p=1)
/// used by app versions before the shared-params change. Kept only so old
/// export files remain importable without an on-disk format change.
fn legacy_export_kdf_params() -> crate::vault::KdfParams {
    crate::vault::KdfParams {
        algorithm: "argon2id".to_string(),
        m_cost: argon2::Params::DEFAULT_M_COST,
        t_cost: argon2::Params::DEFAULT_T_COST,
        p_cost: argon2::Params::DEFAULT_P_COST,
    }
}

/// Encrypt data for export: MAGIC(4) + salt(32) + nonce(12) + ciphertext.
fn encrypt_export_data(plaintext: &[u8], password: &str) -> Result<Vec<u8>, AppError> {
    let mut salt = [0u8; EXPORT_SALT_SIZE];
    OsRng.fill_bytes(&mut salt);

    let key = derive_export_key(password, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| AppError::ProfileError(format!("Cipher init failed: {e}")))?;

    let mut nonce_bytes = [0u8; EXPORT_NONCE_SIZE];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|e| AppError::ProfileError(format!("Encryption failed: {e}")))?;

    let mut result = Vec::with_capacity(
        ENCRYPTED_EXPORT_MAGIC.len() + EXPORT_SALT_SIZE + EXPORT_NONCE_SIZE + ciphertext.len(),
    );
    result.extend_from_slice(ENCRYPTED_EXPORT_MAGIC);
    result.extend_from_slice(&salt);
    result.extend_from_slice(&nonce_bytes);
    result.extend_from_slice(&ciphertext);

    Ok(result)
}

/// Decrypt an encrypted export file.
fn decrypt_export_data(data: &[u8], password: &str) -> Result<Vec<u8>, AppError> {
    let header_size = ENCRYPTED_EXPORT_MAGIC.len() + EXPORT_SALT_SIZE + EXPORT_NONCE_SIZE;
    if data.len() < header_size + 16 {
        return Err(AppError::ProfileError(
            "Encrypted file is too short".to_string(),
        ));
    }

    let magic = &data[..ENCRYPTED_EXPORT_MAGIC.len()];
    if magic != ENCRYPTED_EXPORT_MAGIC {
        return Err(AppError::ProfileError(
            "Not a valid encrypted export file".to_string(),
        ));
    }

    let salt_start = ENCRYPTED_EXPORT_MAGIC.len();
    let salt = &data[salt_start..salt_start + EXPORT_SALT_SIZE];

    let nonce_start = salt_start + EXPORT_SALT_SIZE;
    let nonce_bytes = &data[nonce_start..nonce_start + EXPORT_NONCE_SIZE];

    let ciphertext = &data[nonce_start + EXPORT_NONCE_SIZE..];
    let nonce = Nonce::from_slice(nonce_bytes);

    // Try the current strong KDF params first. AES-GCM authenticates, so a key
    // derived with the wrong params (or a wrong password) simply fails to
    // decrypt — making it safe to retry once with the legacy default params so
    // exports produced by older app versions remain importable. The on-disk
    // export format is unchanged; only the import side probes both param sets.
    if let Some(plaintext) = try_decrypt_export(
        password,
        salt,
        nonce,
        ciphertext,
        &crate::vault::default_kdf_params(),
    )? {
        return Ok(plaintext);
    }

    if let Some(plaintext) = try_decrypt_export(
        password,
        salt,
        nonce,
        ciphertext,
        &legacy_export_kdf_params(),
    )? {
        return Ok(plaintext);
    }

    Err(AppError::ProfileError(
        "Wrong export password or corrupted file".to_string(),
    ))
}

/// Attempt to decrypt an export payload with a key derived from `params`.
/// Returns `Ok(Some(plaintext))` on success, `Ok(None)` on AEAD failure (so the
/// caller can fall back to other params), or `Err` only on a non-AEAD error.
fn try_decrypt_export(
    password: &str,
    salt: &[u8],
    nonce: &aes_gcm::Nonce<aes_gcm::aead::consts::U12>,
    ciphertext: &[u8],
    params: &crate::vault::KdfParams,
) -> Result<Option<Vec<u8>>, AppError> {
    let key = derive_export_key_with(password, salt, params)?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| AppError::ProfileError(format!("Cipher init failed: {e}")))?;
    Ok(cipher.decrypt(nonce, ciphertext).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use argon2::Argon2;

    #[test]
    fn export_write_reports_permission_warning_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.json");
        let bytes = b"{}";
        for hardened in [false, true] {
            let export = write_profile_export(&path, bytes, 2, |written| {
                assert_eq!(written, path);
                assert_eq!(std::fs::read(written).unwrap(), bytes);
                hardened
            })
            .unwrap();
            assert_eq!(
                serde_json::to_value(export).unwrap(),
                serde_json::json!({"count": 2, "permissionsWarning": !hardened})
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    fn test_profile(name: &str) -> ConnectionProfile {
        ConnectionProfile {
            name: name.to_owned(),
            host: "test.example".into(),
            users: vec![UserCredential {
                id: Uuid::new_v4(),
                username: "test".into(),
                auth_method: AuthMethodConfig::Password,
                is_default: true,
            }],
            ..ConnectionProfile::default()
        }
    }

    #[tokio::test]
    async fn audit_failed_profile_create_does_not_publish_or_consume_order() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let record = test_profile("new");
        let blocker = data_dir.join("profiles.json.tmp");
        std::fs::create_dir(&blocker).unwrap();

        assert!(
            matches!(save_profile_at(&state, Some(&data_dir), record.clone()).await, Err(AppError::ProfileError(ref msg)) if msg.starts_with("Failed to write profiles: "))
        );
        assert!(
            matches!(get_profile_for(&state, record.id).await, Err(AppError::ProfileError(msg)) if msg == format!("Profile not found: {}", record.id))
        );
        assert!(profile::load_profiles_from_disk(Some(&data_dir))
            .unwrap()
            .is_empty());

        std::fs::remove_dir(blocker).unwrap();
        let next = save_profile_at(&state, Some(&data_dir), test_profile("next"))
            .await
            .unwrap();
        assert_eq!(
            get_profile_for(&state, next).await.unwrap().display_order,
            1
        );
    }

    #[tokio::test]
    async fn audit_failed_profile_update_does_not_replace_original() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let mut record = test_profile("original");
        save_profile_at(&state, Some(&data_dir), record.clone())
            .await
            .unwrap();
        let before = get_profile_for(&state, record.id).await.unwrap();
        std::fs::create_dir(data_dir.join("profiles.json.tmp")).unwrap();
        record.name = "updated".into();

        assert!(
            matches!(save_profile_at(&state, Some(&data_dir), record).await, Err(AppError::ProfileError(ref msg)) if msg.starts_with("Failed to write profiles: "))
        );
        let after = get_profile_for(&state, before.id).await.unwrap();
        assert_eq!(after.name, before.name);
        assert_eq!(after.updated_at, before.updated_at);
        assert_eq!(after.display_order, before.display_order);
        assert_eq!(
            profile::load_profiles_from_disk(Some(&data_dir)).unwrap()[0].name,
            before.name
        );
    }

    #[tokio::test]
    async fn audit_failed_profile_delete_keeps_profile_and_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let id = save_profile_at(&state, Some(&data_dir), test_profile("keep"))
            .await
            .unwrap();
        let mut vault = Vault::create(&data_dir, "password").unwrap();
        let key = format!("{id}:password");
        vault.store(&key, "original").unwrap();
        *state.vault.lock().await = Some(vault);
        std::fs::create_dir(data_dir.join("profiles.json.tmp")).unwrap();

        assert!(
            matches!(delete_profile_at(&state, Some(&data_dir), id).await, Err(AppError::ProfileError(ref msg)) if msg.starts_with("Failed to write profiles: "))
        );
        assert_eq!(get_profile_for(&state, id).await.unwrap().name, "keep");
        assert_eq!(
            profile::load_profiles_from_disk(Some(&data_dir)).unwrap()[0].id,
            id
        );
        assert!(state.vault.lock().await.as_ref().unwrap().has(&key));
    }

    fn profile_with_removable_user() -> ConnectionProfile {
        let mut profile = test_profile("multi-user");
        profile.users.push(UserCredential {
            id: Uuid::new_v4(),
            username: "remove-me".into(),
            auth_method: AuthMethodConfig::Password,
            is_default: false,
        });
        profile
    }

    #[tokio::test]
    async fn saving_after_user_removal_only_deletes_that_users_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let mut profile = profile_with_removable_user();
        let id = save_profile_at(&state, Some(&data_dir), profile.clone())
            .await
            .unwrap();
        let retained_id = profile.users[0].id;
        let removed_id = profile.users.pop().unwrap().id;
        let removed =
            ["password", "passphrase", "other"].map(|kind| format!("{id}:{removed_id}:{kind}"));
        let kept = [
            format!("{id}:{retained_id}:password"),
            format!("{id}:password"),
            format!("{}:{removed_id}:passphrase", Uuid::new_v4()),
        ];
        let mut vault = Vault::create(&data_dir, "test-master").unwrap();
        for key in removed.iter().chain(&kept) {
            vault.store(key, "test-value").unwrap();
        }
        *state.vault.lock().await = Some(vault);

        // A failed profile write must not trigger any credential cleanup.
        let blocker = data_dir.join("profiles.json.tmp");
        std::fs::create_dir(&blocker).unwrap();
        assert!(matches!(
            save_profile_at(&state, Some(&data_dir), profile.clone()).await,
            Err(AppError::ProfileError(message)) if message.starts_with("Failed to write profiles: ")
        ));
        assert_eq!(get_profile_for(&state, id).await.unwrap().users.len(), 2);
        let reopened = Vault::unlock(&data_dir, "test-master").unwrap();
        assert!(removed.iter().chain(&kept).all(|key| reopened.has(key)));
        std::fs::remove_dir(&blocker).unwrap();

        assert_eq!(
            save_profile_at(&state, Some(&data_dir), profile)
                .await
                .unwrap(),
            id
        );
        let saved = profile::load_profiles_from_disk(Some(&data_dir)).unwrap();
        assert_eq!(
            saved[0]
                .users
                .iter()
                .map(|user| user.id)
                .collect::<Vec<_>>(),
            [retained_id]
        );
        let reopened = Vault::unlock(&data_dir, "test-master").unwrap();
        assert!(removed.iter().all(|key| !reopened.has(key)));
        assert!(kept.iter().all(|key| reopened.has(key)));
    }

    #[tokio::test]
    async fn saving_sweeps_orphaned_users_with_no_new_removal() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let mut profile = profile_with_removable_user();
        let id = save_profile_at(&state, Some(&data_dir), profile.clone())
            .await
            .unwrap();
        let orphan = profile.users.pop().unwrap().id;
        let removed = [
            format!("{id}:{orphan}:password"),
            format!("{id}:{orphan}:passphrase"),
        ];
        let kept = [
            format!("{id}:password"),
            format!("{id}:{}:password", profile.users[0].id),
            format!("{}:{orphan}:password", Uuid::new_v4()),
        ];
        let mut vault = Vault::create(&data_dir, "test-master").unwrap();
        for key in removed.iter().chain(&kept) {
            vault.store(key, "fixture").unwrap();
        }
        *state.vault.lock().await = Some(vault);

        let blocker = data_dir.join("vault.json.tmp");
        std::fs::create_dir(&blocker).unwrap();
        assert!(matches!(
            save_profile_at(&state, Some(&data_dir), profile.clone()).await,
            Err(AppError::ProfileError(message)) if message.starts_with("Profile saved, but failed to delete vault credentials:")
        ));
        assert_eq!(get_profile_for(&state, id).await.unwrap().users.len(), 1);
        assert!(removed.iter().all(|key| state
            .vault
            .try_lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .has(key)));
        std::fs::remove_dir(&blocker).unwrap();

        save_profile_at(&state, Some(&data_dir), profile)
            .await
            .unwrap();
        let live = state.vault.lock().await;
        let reopened = Vault::unlock(&data_dir, "test-master").unwrap();
        for vault in [live.as_ref().unwrap(), &reopened] {
            assert!(removed.iter().all(|key| !vault.has(key)));
            assert!(kept.iter().all(|key| vault.has(key)));
        }
    }

    #[tokio::test]
    async fn saving_preserves_credentials_of_users_in_duplicate_profile_ids() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let mut profile = profile_with_removable_user();
        let mut duplicate = profile.clone();
        duplicate.name = "duplicate".into();
        let key = format!("{}:{}:passphrase", profile.id, profile.users[1].id);
        let mut vault = Vault::create(&data_dir, "test-master").unwrap();
        vault.store(&key, "fixture").unwrap();
        *state.vault.lock().await = Some(vault);
        *state.profiles.lock().await = vec![profile.clone(), duplicate];
        profile.users.pop();

        save_profile_at(&state, Some(&data_dir), profile)
            .await
            .unwrap();
        assert!(state.vault.lock().await.as_ref().unwrap().has(&key));
        assert!(Vault::unlock(&data_dir, "test-master").unwrap().has(&key));
    }

    #[tokio::test]
    async fn saving_with_locked_vault_is_blocked_only_when_users_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let mut profile = profile_with_removable_user();
        let id = save_profile_at(&state, Some(&data_dir), profile.clone())
            .await
            .unwrap();
        let removed_id = profile.users[1].id;
        let key = format!("{id}:{removed_id}:password");
        let mut vault = Vault::create(&data_dir, "test-master").unwrap();
        vault.store(&key, "test-value").unwrap();
        vault.lock();
        *state.vault.lock().await = Some(vault);

        profile.name = "renamed".into();
        assert_eq!(
            save_profile_at(&state, Some(&data_dir), profile.clone())
                .await
                .unwrap(),
            id
        );
        let disk_path = data_dir.join("profiles.json");
        let disk_before = std::fs::read(&disk_path).unwrap();
        let vault_path = data_dir.join("vault.json");
        let vault_before = std::fs::read(&vault_path).unwrap();
        let memory_before =
            serde_json::to_value(get_profile_for(&state, id).await.unwrap()).unwrap();
        profile.users.pop();

        assert!(matches!(
            save_profile_at(&state, Some(&data_dir), profile).await,
            Err(AppError::VaultLocked)
        ));
        assert!(std::fs::read(&disk_path).unwrap() == disk_before);
        assert!(std::fs::read(&vault_path).unwrap() == vault_before);
        assert_eq!(
            serde_json::to_value(get_profile_for(&state, id).await.unwrap()).unwrap(),
            memory_before
        );
        assert!(Vault::unlock(&data_dir, "test-master").unwrap().has(&key));
    }

    #[tokio::test]
    async fn audit_locked_vault_is_reported_without_deleting_profile() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let id = save_profile_at(&state, Some(&data_dir), test_profile("keep"))
            .await
            .unwrap();
        let key = format!("{id}:password");
        {
            let mut vault = Vault::create(&data_dir, "password").unwrap();
            vault.store(&key, "original").unwrap();
        }

        assert!(matches!(
            delete_profile_at(&state, Some(&data_dir), id).await,
            Err(AppError::VaultLocked)
        ));
        assert_eq!(get_profile_for(&state, id).await.unwrap().name, "keep");
        assert_eq!(
            profile::load_profiles_from_disk(Some(&data_dir)).unwrap()[0].id,
            id
        );
        let vault = Vault::unlock(&data_dir, "password").unwrap();
        assert!(vault.has(&key));

        *state.vault.lock().await = Some(vault);
        delete_profile_at(&state, Some(&data_dir), id)
            .await
            .unwrap();
        assert!(get_profile_for(&state, id).await.is_err());
        assert!(profile::load_profiles_from_disk(Some(&data_dir))
            .unwrap()
            .is_empty());
        assert!(!Vault::unlock(&data_dir, "password").unwrap().has(&key));
    }

    #[tokio::test]
    async fn profile_crud_preserves_display_order_and_deletes_without_a_vault() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let mut record = test_profile("original");
        let id = save_profile_at(&state, Some(&data_dir), record.clone())
            .await
            .unwrap();
        record.name = "updated".into();
        save_profile_at(&state, Some(&data_dir), record)
            .await
            .unwrap();

        let updated = get_profile_for(&state, id).await.unwrap();
        assert_eq!(updated.name, "updated");
        assert_eq!(updated.display_order, 1);
        assert_eq!(
            profile::load_profiles_from_disk(Some(&data_dir)).unwrap()[0].name,
            "updated"
        );

        delete_profile_at(&state, Some(&data_dir), id)
            .await
            .unwrap();
        assert!(get_profile_for(&state, id).await.is_err());
        assert!(profile::load_profiles_from_disk(Some(&data_dir))
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn audit_profile_credential_write_failure_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let jump: profile::ProxyJumpConfig =
            serde_json::from_value(serde_json::json!({"host": "relay.example", "user": "ops"}))
                .unwrap();
        let id = save_profile_at(
            &state,
            Some(&data_dir),
            ConnectionProfile {
                jump_host: Some(jump.clone()),
                ..test_profile("delete")
            },
        )
        .await
        .unwrap();
        let mut vault = Vault::create(&data_dir, "password").unwrap();
        let keys = [format!("{id}:password"), format!("{}:passphrase", jump.id)];
        for key in &keys {
            vault.store(key, "original").unwrap();
        }
        *state.vault.lock().await = Some(vault);
        let vault_path = data_dir.join("vault.json");
        let before = std::fs::read(&vault_path).unwrap();
        std::fs::create_dir(data_dir.join("vault.json.tmp")).unwrap();

        assert!(
            matches!(delete_profile_at(&state, Some(&data_dir), id).await, Err(AppError::ProfileError(ref msg)) if msg.starts_with("Profile deleted, but failed to delete vault credentials: "))
        );
        assert!(get_profile_for(&state, id).await.is_err());
        assert!(profile::load_profiles_from_disk(Some(&data_dir))
            .unwrap()
            .is_empty());
        assert_eq!(std::fs::read(vault_path).unwrap(), before);
        let reopened = Vault::unlock(&data_dir, "password").unwrap();
        let live = state.vault.lock().await;
        for vault in [live.as_ref().unwrap(), &reopened] {
            for key in &keys {
                assert!(vault.has(key));
            }
        }
    }

    #[tokio::test]
    async fn t1b_deleting_profiles_removes_bastion_credentials_only_for_last_reference() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let jump: profile::ProxyJumpConfig =
            serde_json::from_value(serde_json::json!({"host": "relay.example", "user": "ops"}))
                .unwrap();
        let first = save_profile_at(
            &state,
            Some(&data_dir),
            ConnectionProfile {
                jump_host: Some(jump.clone()),
                ..test_profile("first")
            },
        )
        .await
        .unwrap();
        let last = save_profile_at(
            &state,
            Some(&data_dir),
            ConnectionProfile {
                jump_host: Some(jump.clone()),
                ..test_profile("last")
            },
        )
        .await
        .unwrap();
        let first_key = format!("{first}:password");
        let last_key = format!("{last}:password");
        let jump_password = format!("{}:password", jump.id);
        let jump_passphrase = format!("{}:passphrase", jump.id);
        let mut vault = Vault::create(&data_dir, "password").unwrap();
        for key in [&first_key, &last_key, &jump_password, &jump_passphrase] {
            vault.store(key, "fixture").unwrap();
        }
        *state.vault.lock().await = Some(vault);

        delete_profile_at(&state, Some(&data_dir), first)
            .await
            .unwrap();
        assert!(get_profile_for(&state, first).await.is_err());
        assert!(get_profile_for(&state, last).await.is_ok());
        let reopened = Vault::unlock(&data_dir, "password").unwrap();
        assert!(!reopened.has(&first_key));
        for key in [&last_key, &jump_password, &jump_passphrase] {
            assert!(reopened.has(key));
        }

        delete_profile_at(&state, Some(&data_dir), last)
            .await
            .unwrap();
        assert!(get_profile_for(&state, last).await.is_err());
        assert!(profile::load_profiles_from_disk(Some(&data_dir))
            .unwrap()
            .is_empty());
        let reopened = Vault::unlock(&data_dir, "password").unwrap();
        let live = state.vault.lock().await;
        for vault in [live.as_ref().unwrap(), &reopened] {
            assert!(!vault.has(&last_key));
            assert!(!vault.has(&jump_password), "orphaned bastion password");
            assert!(!vault.has(&jump_passphrase), "orphaned bastion passphrase");
        }
    }

    #[tokio::test]
    async fn exports_and_restores_only_the_active_secret_types() {
        use crate::commands::vault::get_credential_from_vault;
        let source = tempfile::tempdir().unwrap();
        let export_dir = tempfile::tempdir().unwrap();
        let source_dir = source.path().to_owned();
        let destination = tempfile::tempdir().unwrap();
        let target_dir = destination.path().to_owned();
        let exporting = AppState::default();
        let importing = AppState::default();
        let mut saved = profile_with_removable_user();
        // Same account may have more than one auth entry; credentials belong to
        // the exact user row, not the first matching username.
        saved.users[1].username = saved.users[0].username.clone();
        saved.users[1].auth_method = AuthMethodConfig::PublicKey {
            private_key_path: "/fixture-key".into(),
            passphrase_in_keychain: true,
        };
        saved.users.push(UserCredential {
            id: Uuid::new_v4(),
            username: "agent".into(),
            auth_method: AuthMethodConfig::Agent { key_id: None },
            is_default: false,
        });
        let id = save_profile_at(&exporting, Some(&source_dir), saved.clone())
            .await
            .unwrap();
        let mut vault = Vault::create(&source_dir, "test-master").unwrap();
        let secrets = [
            (" active-password ", "stale-passphrase"),
            ("stale-password", "  "),
            ("stale-agent-password", "stale-agent-passphrase"),
        ];
        for (user, (password, passphrase)) in saved.users.iter().zip(secrets) {
            vault
                .store(&format!("{id}:{}:password", user.id), password)
                .unwrap();
            vault
                .store(&format!("{id}:{}:passphrase", user.id), passphrase)
                .unwrap();
        }
        *exporting.vault.lock().await = Some(vault);
        *importing.vault.lock().await = Some(Vault::create(&target_dir, "test-master").unwrap());

        let plain = export_dir.path().join("plain.json");
        assert_eq!(
            export_profiles_at(&exporting, &plain, false, None)
                .await
                .unwrap()
                .count,
            1
        );
        let envelope: serde_json::Value =
            serde_json::from_slice(&std::fs::read(plain).unwrap()).unwrap();
        for row in envelope["profiles"][0]["users"].as_array().unwrap() {
            assert!(row.get("password").is_none());
            assert!(row.get("passphrase").is_none());
        }

        let encrypted = export_dir.path().join("encrypted");
        assert_eq!(
            export_profiles_at(&exporting, &encrypted, true, Some("test-export".into()))
                .await
                .unwrap()
                .count,
            1
        );
        let bytes = std::fs::read(&encrypted).unwrap();
        assert!(bytes.starts_with(ENCRYPTED_EXPORT_MAGIC));
        let decoded = decrypt_export_data(&bytes, "test-export").unwrap();
        let envelope: serde_json::Value = serde_json::from_slice(&decoded).unwrap();
        let rows = envelope["profiles"][0]["users"].as_array().unwrap();
        assert!(
            rows[0]["password"].as_str() == Some(secrets[0].0),
            "missing or changed active password"
        );
        assert!(rows[0].get("passphrase").is_none());
        assert!(
            rows[1].get("password").is_none(),
            "exported inactive password for key user"
        );
        assert!(
            rows[1]["passphrase"].as_str() == Some(secrets[1].1),
            "missing or changed active passphrase"
        );
        assert!(rows[2].get("password").is_none());
        assert!(rows[2].get("passphrase").is_none());

        let result = import_profiles_at(
            &importing,
            Some(&target_dir),
            &encrypted,
            Some("test-export".into()),
        )
        .await
        .unwrap();
        assert_eq!((result.imported, result.skipped), (1, 0));
        assert!(result.errors.is_empty());
        let target = &profile::load_profiles_from_disk(Some(&target_dir)).unwrap()[0];
        assert_ne!(target.id, id);
        let vault = Vault::unlock(&target_dir, "test-master").unwrap();
        for (i, (user, original)) in target.users.iter().zip(&saved.users).enumerate() {
            assert_ne!(user.id, original.id);
            for (kind, expected) in [
                ("password", (i == 0).then_some(secrets[0].0)),
                ("passphrase", (i == 1).then_some(secrets[1].1)),
            ] {
                let got =
                    get_credential_from_vault(&vault, &target.id, Some(&user.id), kind).unwrap();
                assert!(
                    got.as_deref().map(String::as_str) == expected,
                    "unexpected imported credential for row {i}, type {kind}"
                );
            }
        }
    }

    #[tokio::test]
    async fn imports_v1_and_older_v2_password_exports() {
        use crate::commands::vault::get_credential_from_vault;
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        *state.vault.lock().await = Some(Vault::create(&data_dir, "test-master").unwrap());
        let import = data_dir.join("import");
        for (version, entry) in [
            (
                1,
                serde_json::json!({"name":"v1","host":"legacy.example","port":22,"username":"ops","password":"old-v1"}),
            ),
            (
                2,
                serde_json::json!({"name":"v2","host":"legacy.example","port":22,"users":[{"username":"ops","auth_method":"password","password":"old-v2"}]}),
            ),
        ] {
            let json = serde_json::json!({"version":version,"app":"NexTerm","exported_at":"","profiles":[entry]}).to_string();
            std::fs::write(
                &import,
                encrypt_export_data(json.as_bytes(), "test-export").unwrap(),
            )
            .unwrap();
            let result =
                import_profiles_at(&state, Some(&data_dir), &import, Some("test-export".into()))
                    .await
                    .unwrap();
            assert_eq!((result.imported, result.skipped), (1, 0));
            assert!(result.errors.is_empty());
        }
        let vault = Vault::unlock(&data_dir, "test-master").unwrap();
        for profile in profile::load_profiles_from_disk(Some(&data_dir)).unwrap() {
            let got = get_credential_from_vault(
                &vault,
                &profile.id,
                Some(&profile.users[0].id),
                "password",
            )
            .unwrap();
            assert!(
                got.as_deref().map(String::as_str)
                    == Some(format!("old-{}", profile.name).as_str())
            );
        }
    }

    #[tokio::test]
    async fn locked_vault_rejects_credential_export_without_touching_destination() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        save_profile_at(&state, Some(&data_dir), test_profile("existing"))
            .await
            .unwrap();
        let mut vault = Vault::create(&data_dir, "test-master").unwrap();
        vault.lock();
        let path = data_dir.join("export");
        for locked in [Some(vault), None] {
            *state.vault.lock().await = locked;
            std::fs::write(&path, b"unchanged").unwrap();
            assert!(matches!(
                export_profiles_at(&state, &path, true, Some("test-export".into())).await,
                Err(AppError::VaultLocked)
            ));
            assert_eq!(std::fs::read(&path).unwrap(), b"unchanged");
        }
        assert_eq!(
            export_profiles_at(&state, &path, false, None)
                .await
                .unwrap()
                .count,
            1
        );
    }

    #[tokio::test]
    async fn locked_vault_rejects_plain_and_encrypted_credential_import_without_changes() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        save_profile_at(&state, Some(&data_dir), test_profile("existing"))
            .await
            .unwrap();
        let mut vault = Vault::create(&data_dir, "test-master").unwrap();
        vault.lock();
        let profiles = data_dir.join("profiles.json");
        let vault_path = data_dir.join("vault.json");
        let profiles_before = std::fs::read(&profiles).unwrap();
        let vault_before = std::fs::read(&vault_path).unwrap();
        let memory_before = serde_json::to_value(&*state.profiles.lock().await).unwrap();
        let json = br#"{"version":2,"app":"NexTerm","exported_at":"","profiles":[{"name":"A","host":"a.example","port":22,"username":"ops"},{"name":"B","host":"b.example","port":22,"users":[{"username":"ops","auth_method":"publickey","passphrase":"fixture"}]}]}"#;
        let encrypted = encrypt_export_data(json, "test-export").unwrap();
        let path = data_dir.join("import");
        for locked in [Some(vault), None] {
            *state.vault.lock().await = locked;
            for (bytes, password) in [
                (json.as_slice(), None),
                (encrypted.as_slice(), Some("test-export".into())),
            ] {
                std::fs::write(&path, bytes).unwrap();
                assert!(matches!(
                    import_profiles_at(&state, Some(&data_dir), &path, password).await,
                    Err(AppError::VaultLocked)
                ));
                assert_eq!(std::fs::read(&profiles).unwrap(), profiles_before);
                assert_eq!(std::fs::read(&vault_path).unwrap(), vault_before);
                assert_eq!(
                    serde_json::to_value(&*state.profiles.lock().await).unwrap(),
                    memory_before
                );
            }
        }
    }

    #[tokio::test]
    async fn t1b_failed_import_does_not_publish_or_consume_order() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        save_profile_at(&state, Some(&data_dir), test_profile("existing"))
            .await
            .unwrap();
        let import_path = data_dir.join("import.json");
        std::fs::write(
            &import_path,
            br#"{"version":2,"app":"NexTerm","exported_at":"2026-01-01T00:00:00Z","profiles":[{"name":"A","host":"a.example","port":22,"username":"ops"},{"name":"A","host":"a.example","port":22,"username":"ops"}]}"#,
        )
        .unwrap();
        let profiles_path = data_dir.join("profiles.json");
        let before = std::fs::read(&profiles_path).unwrap();
        let blocker = data_dir.join("profiles.json.tmp");
        std::fs::create_dir(&blocker).unwrap();

        assert!(matches!(
            import_profiles_at(&state, Some(&data_dir), &import_path, None).await,
            Err(AppError::ProfileError(msg)) if msg.starts_with("Failed to write profiles: ")
        ));
        assert_eq!(std::fs::read(profiles_path).unwrap(), before);

        std::fs::remove_dir(blocker).unwrap();
        let result = import_profiles_at(&state, Some(&data_dir), &import_path, None)
            .await
            .unwrap();
        assert_eq!((result.imported, result.skipped), (1, 1));
        assert!(result.errors.is_empty());
        let profiles = profile::load_profiles_from_disk(Some(&data_dir)).unwrap();
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[1].name, "A");
        assert_eq!(profiles[1].display_order, 2);
        assert_eq!(
            get_profile_for(&state, profiles[1].id)
                .await
                .unwrap()
                .display_order,
            2
        );
    }

    #[tokio::test]
    async fn t1b_failed_reorder_does_not_publish() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let state = AppState::default();
        let a = save_profile_at(&state, Some(&data_dir), test_profile("a"))
            .await
            .unwrap();
        let b = save_profile_at(&state, Some(&data_dir), test_profile("b"))
            .await
            .unwrap();
        let ids = [b, Uuid::new_v4(), a];
        let profiles_path = data_dir.join("profiles.json");
        let before = std::fs::read(&profiles_path).unwrap();
        let blocker = data_dir.join("profiles.json.tmp");
        std::fs::create_dir(&blocker).unwrap();

        assert!(matches!(
            reorder_profiles_at(&state, Some(&data_dir), &ids).await,
            Err(AppError::ProfileError(msg)) if msg.starts_with("Failed to write profiles: ")
        ));
        assert_eq!(std::fs::read(profiles_path).unwrap(), before);
        assert_eq!(get_profile_for(&state, a).await.unwrap().display_order, 1);
        assert_eq!(get_profile_for(&state, b).await.unwrap().display_order, 2);

        std::fs::remove_dir(blocker).unwrap();
        reorder_profiles_at(&state, Some(&data_dir), &ids)
            .await
            .unwrap();
        assert_eq!(get_profile_for(&state, a).await.unwrap().display_order, 2);
        assert_eq!(get_profile_for(&state, b).await.unwrap().display_order, 0);
        let saved = profile::load_profiles_from_disk(Some(&data_dir)).unwrap();
        let order: Vec<_> = saved.iter().map(|p| (p.id, p.display_order)).collect();
        assert_eq!(order, [(b, 0), (a, 2)]);
    }

    /// Build a valid RMKT export blob encrypted with a key derived the OLD way
    /// (legacy `Argon2::default()` params: m=19456, t=2, p=1), matching files
    /// produced by app versions before the shared-params change.
    fn make_legacy_export_blob(plaintext: &[u8], password: &str) -> Vec<u8> {
        let mut salt = [0u8; EXPORT_SALT_SIZE];
        OsRng.fill_bytes(&mut salt);

        // Legacy key derivation: exactly what the old derive_export_key did.
        let mut key = [0u8; 32];
        Argon2::default()
            .hash_password_into(password.as_bytes(), &salt, &mut key)
            .unwrap();

        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let mut nonce_bytes = [0u8; EXPORT_NONCE_SIZE];
        OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher.encrypt(nonce, plaintext).unwrap();

        let mut blob = Vec::with_capacity(
            ENCRYPTED_EXPORT_MAGIC.len() + EXPORT_SALT_SIZE + EXPORT_NONCE_SIZE + ciphertext.len(),
        );
        blob.extend_from_slice(ENCRYPTED_EXPORT_MAGIC);
        blob.extend_from_slice(&salt);
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&ciphertext);
        blob
    }

    #[test]
    fn import_decrypts_legacy_params_export() {
        let plaintext = b"legacy-export-payload";
        let password = "correct-horse";
        let blob = make_legacy_export_blob(plaintext, password);

        let decrypted = decrypt_export_data(&blob, password).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn import_decrypts_new_params_export() {
        let plaintext = b"new-export-payload";
        let password = "correct-horse";
        let blob = encrypt_export_data(plaintext, password).unwrap();

        let decrypted = decrypt_export_data(&blob, password).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn import_rejects_wrong_password_for_legacy_blob() {
        let blob = make_legacy_export_blob(b"secret", "correct-horse");
        let result = decrypt_export_data(&blob, "wrong");
        assert!(
            matches!(result, Err(AppError::ProfileError(_))),
            "legacy blob with wrong password must fail, got {result:?}"
        );
    }

    #[test]
    fn import_rejects_wrong_password_for_new_blob() {
        let blob = encrypt_export_data(b"secret", "correct-horse").unwrap();
        let result = decrypt_export_data(&blob, "wrong");
        assert!(
            matches!(result, Err(AppError::ProfileError(_))),
            "new blob with wrong password must fail, got {result:?}"
        );
    }
}

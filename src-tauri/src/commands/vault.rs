// commands/vault.rs — Vault management Tauri commands
//
// Handles: vault_status, vault_create, vault_unlock, vault_lock,
// store_credential, get_credential (internal), has_credential, delete_credential

use std::path::Path;

use serde::Serialize;
use tauri::{Manager, State};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::connection::ExpectedConnectionTarget;
use crate::error::AppError;
use crate::profile::{AuthMethodConfig, JumpAuthConfig};
use crate::state::{AppState, AutoLockState};
use crate::vault::Vault;

// ─── Types ──────────────────────────────────────────────

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    pub exists: bool,
    pub unlocked: bool,
    /// True when a vault file exists but is not currently unlocked in memory.
    /// Mirror of `!unlocked` for an existing vault; surfaced explicitly so the
    /// future lock UI can distinguish "needs unlock" from "needs creation".
    pub locked: bool,
    /// Configured idle auto-lock timeout in seconds (0 = auto-lock disabled).
    pub idle_timeout_secs: u64,
    /// Seconds since the last vault activity. Only meaningful while unlocked.
    pub idle_seconds: u64,
    /// Seconds remaining before idle auto-lock fires, or `None` when auto-lock
    /// is disabled (timeout 0). Only meaningful while unlocked.
    pub seconds_until_lock: Option<u64>,
}

// ─── Helpers ────────────────────────────────────────────

/// Get the app data dir from the Tauri app handle
fn get_app_data_dir(app: &tauri::AppHandle) -> Option<std::path::PathBuf> {
    app.path().app_data_dir().ok()
}

/// Build vault key in the new format: `{profile_id}:{user_id}:{cred_type}`.
/// If `user_id` is None, falls back to the legacy format `{profile_id}:{cred_type}`.
pub(crate) fn vault_key(
    profile_id: &Uuid,
    user_id: Option<&Uuid>,
    credential_type: &str,
) -> String {
    match user_id {
        Some(uid) => format!("{profile_id}:{uid}:{credential_type}"),
        None => format!("{profile_id}:{credential_type}"),
    }
}

/// Current credential key first; the legacy profile-wide key is the fallback.
fn credential_keys(
    profile_id: &Uuid,
    user_id: Option<&Uuid>,
    credential_type: &str,
) -> (String, Option<String>) {
    let primary = vault_key(profile_id, user_id, credential_type);
    let legacy = user_id.map(|_| vault_key(profile_id, None, credential_type));
    (primary, legacy)
}

// ─── Vault Commands ─────────────────────────────────────

#[tauri::command]
pub async fn vault_status(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<VaultStatus, AppError> {
    let data_dir = get_app_data_dir(&app)
        .ok_or_else(|| AppError::VaultError("Cannot determine app data directory".into()))?;

    let vault_guard = state.vault.lock().await;
    let exists = Vault::exists(&data_dir);
    let unlocked = vault_guard
        .as_ref()
        .map(|v| v.is_unlocked())
        .unwrap_or(false);
    // Release the vault mutex before touching auto-lock state. They are
    // independent locks; we never hold both at once, so no ordering hazard with
    // the background task can arise.
    drop(vault_guard);

    Ok(VaultStatus {
        exists,
        unlocked,
        locked: exists && !unlocked,
        idle_timeout_secs: state.auto_lock.idle_timeout_secs(),
        idle_seconds: state.auto_lock.idle_seconds(),
        seconds_until_lock: state.auto_lock.seconds_until_lock(),
    })
}

/// Configure the vault idle auto-lock timeout, in seconds. A value of `0`
/// disables idle auto-lock entirely. Default is 15 minutes (900s).
#[tauri::command]
pub async fn vault_set_idle_timeout(state: State<'_, AppState>, secs: u64) -> Result<(), AppError> {
    state.auto_lock.set_idle_timeout_secs(secs);
    Ok(())
}

#[tauri::command]
pub async fn vault_create(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    master_password: String,
) -> Result<(), AppError> {
    let data_dir = get_app_data_dir(&app)
        .ok_or_else(|| AppError::VaultError("Cannot determine app data directory".into()))?;

    create_vault_at(&state, &data_dir, &master_password).await
}

async fn create_vault_at(
    state: &AppState,
    data_dir: &Path,
    master_password: &str,
) -> Result<(), AppError> {
    let mut vault_guard = state.vault.lock().await;
    if Vault::exists(data_dir) {
        return Err(AppError::VaultError("Vault already exists".into()));
    }
    let vault = Vault::create(data_dir, master_password)?;
    *vault_guard = Some(vault);
    // Creating leaves the vault unlocked — start the idle clock fresh.
    state.auto_lock.record_activity();

    Ok(())
}

#[tauri::command]
pub async fn vault_unlock(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    master_password: String,
) -> Result<(), AppError> {
    let data_dir = get_app_data_dir(&app)
        .ok_or_else(|| AppError::VaultError("Cannot determine app data directory".into()))?;

    unlock_vault_at(&state, &data_dir, &master_password).await
}

pub(crate) async fn unlock_vault_at(
    state: &AppState,
    data_dir: &Path,
    master_password: &str,
) -> Result<(), AppError> {
    let mut vault_guard = state.vault.lock().await;
    let vault = Vault::unlock(data_dir, master_password)?;
    #[cfg(all(desktop, unix))]
    let vault = {
        let mut vault = vault;
        if let Err(error) = state.remote.migrate(&mut vault).await {
            // Do not make SSH credentials unavailable when the Keychain is
            // inaccessible. Keep the source and retry on the next unlock.
            tracing::warn!(%error, "Remote device migration did not finish");
        }
        vault
    };
    *vault_guard = Some(vault);
    // Unlocking is activity — start the idle clock fresh so the vault doesn't
    // immediately auto-lock against a stale `last_activity`.
    state.auto_lock.record_activity();

    Ok(())
}

#[tauri::command]
pub async fn vault_lock(state: State<'_, AppState>) -> Result<(), AppError> {
    lock_vault_at(&state).await;
    Ok(())
}

pub(crate) async fn lock_vault_at(state: &AppState) {
    let mut vault_guard = state.vault.lock().await;
    if let Some(ref mut vault) = *vault_guard {
        vault.lock();
    }
    *vault_guard = None;
    #[cfg(all(desktop, unix))]
    state.auto_lock.cancel_connections();
}

#[tauri::command]
pub async fn vault_reset(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    let data_dir = get_app_data_dir(&app)
        .ok_or_else(|| AppError::VaultError("Cannot determine app data directory".into()))?;

    reset_vault_at(&state, &data_dir).await
}

pub(crate) async fn reset_vault_at(state: &AppState, data_dir: &Path) -> Result<(), AppError> {
    let mut vault_guard = state.vault.lock().await;
    let vault_path = data_dir.join("vault.json");
    let vault_exists = match std::fs::symlink_metadata(&vault_path) {
        Ok(meta) if !meta.is_dir() => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        _ => {
            return Err(AppError::VaultError(
                "Cannot reset an inaccessible or unsafe vault file".into(),
            ))
        }
    };
    let commit = || {
        if vault_exists {
            std::fs::remove_file(&vault_path)
                .map_err(|e| AppError::VaultError(format!("Failed to delete vault file: {e}")))?;
        }
        let _ = std::fs::remove_file(vault_path.with_extension("json.tmp"));
        // The remote registry was already invalidated. From this point
        // onward only best-effort scratch cleanup and in-memory clearing remain.
        if let Some(ref mut vault) = *vault_guard {
            vault.lock();
        }
        *vault_guard = None;
        #[cfg(all(desktop, unix))]
        state.auto_lock.cancel_connections();
        Ok(())
    };
    #[cfg(all(desktop, unix))]
    return state.remote.reset_for_vault(data_dir, commit).await;
    #[cfg(not(all(desktop, unix)))]
    {
        let mut commit = commit;
        commit()
    }
}

// ─── Credential Commands ────────────────────────────────

#[tauri::command]
pub async fn store_credential(
    state: State<'_, AppState>,
    profile_id: Uuid,
    user_id: Option<Uuid>,
    credential_type: String,
    value: String,
    expected_target: Option<ExpectedConnectionTarget>,
) -> Result<(), AppError> {
    let value = Zeroizing::new(value);
    store_credential_for(
        &state,
        profile_id,
        user_id,
        &credential_type,
        &value,
        expected_target.as_ref(),
    )
    .await
}

pub(super) async fn store_credential_for(
    state: &AppState,
    profile_id: Uuid,
    user_id: Option<Uuid>,
    credential_type: &str,
    value: &str,
    expected_target: Option<&ExpectedConnectionTarget>,
) -> Result<(), AppError> {
    // Hold profiles through the write so a save/delete cannot invalidate the
    // credential after validation. Match the profile commands' lock order.
    let profiles = state.profiles.lock().await;
    if let Some(expected) = expected_target {
        // Remember only for the same target that authenticated, even if the UI
        // could not reload a partially saved profile. Match connect's lookup.
        let current_matches = profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .is_some_and(|profile| {
                profile
                    .users
                    .iter()
                    .find(|user| Some(user.id) == user_id)
                    .is_some_and(|user| expected.matches(profile, user))
            });
        if !current_matches {
            return Err(AppError::ConnectionTargetChanged);
        }
    }
    let valid = match user_id {
        Some(user_id) => profiles
            .iter()
            .filter(|p| p.id == profile_id)
            .any(|profile| {
                profile.users.iter().any(|user| {
                    user.id == user_id
                        && matches!(
                            (&user.auth_method, credential_type),
                            (AuthMethodConfig::Password, "password")
                                | (AuthMethodConfig::PublicKey { .. }, "passphrase")
                        )
                })
            }),
        None => profiles
            .iter()
            .filter_map(|p| p.jump_host.as_ref())
            .any(|jump| {
                jump.id == profile_id
                    && matches!(
                        (&jump.auth_method, credential_type),
                        (JumpAuthConfig::Password, "password")
                            | (JumpAuthConfig::PublicKey { .. }, "passphrase")
                    )
            }),
    };
    if !valid {
        return Err(AppError::ProfileError(
            "Credential target no longer exists or its authentication method changed".into(),
        ));
    }

    let mut vault_guard = state.vault.lock().await;
    let vault = vault_guard.as_mut().ok_or(AppError::VaultLocked)?;

    write_credential(
        vault,
        &state.auto_lock,
        &profile_id,
        user_id.as_ref(),
        credential_type,
        value,
    )?;
    if user_id.is_none() {
        super::connection::bastion_credential_changed(profile_id, credential_type);
    }
    Ok(())
}

/// Write a validated credential under the caller's profiles and vault locks.
pub(super) fn write_credential(
    vault: &mut Vault,
    auto_lock: &AutoLockState,
    profile_id: &Uuid,
    user_id: Option<&Uuid>,
    credential_type: &str,
    value: &str,
) -> Result<(), AppError> {
    let key = vault_key(profile_id, user_id, credential_type);
    let result = vault.store(&key, value);
    auto_lock.record_activity();
    result
}

#[tauri::command]
pub async fn has_credential(
    state: State<'_, AppState>,
    profile_id: Uuid,
    user_id: Option<Uuid>,
    credential_type: String,
) -> Result<bool, AppError> {
    has_credential_for(&state, &profile_id, user_id.as_ref(), &credential_type).await
}

async fn has_credential_for(
    state: &AppState,
    profile_id: &Uuid,
    user_id: Option<&Uuid>,
    credential_type: &str,
) -> Result<bool, AppError> {
    let vault_guard = state.vault.lock().await;
    let vault = vault_guard.as_ref().ok_or(AppError::VaultLocked)?;

    let (primary, legacy) = credential_keys(profile_id, user_id, credential_type);
    let exists = vault.has(&primary) || legacy.is_some_and(|key| vault.has(&key));
    state.auto_lock.record_activity();
    Ok(exists)
}

#[tauri::command]
pub async fn delete_credential(
    state: State<'_, AppState>,
    profile_id: Uuid,
    user_id: Option<Uuid>,
    credential_type: String,
) -> Result<(), AppError> {
    delete_credential_for(&state, &profile_id, user_id.as_ref(), &credential_type).await
}

async fn delete_credential_for(
    state: &AppState,
    profile_id: &Uuid,
    user_id: Option<&Uuid>,
    credential_type: &str,
) -> Result<(), AppError> {
    let mut vault_guard = state.vault.lock().await;
    let vault = vault_guard.as_mut().ok_or(AppError::VaultLocked)?;

    let (primary, legacy) = credential_keys(profile_id, user_id, credential_type);
    // Remove both so deleting a current credential cannot reveal a legacy one.
    let result = match legacy {
        Some(legacy) => vault.delete_keys([primary.as_str(), legacy.as_str()]),
        None => vault.delete(&primary),
    };
    state.auto_lock.record_activity();
    result
}

/// Internal function: retrieve a credential from the vault.
/// Not a Tauri command — called by `ssh/session.rs` for auth resolution.
///
/// Tries the new key format `{profile_id}:{user_id}:{cred_type}` first.
/// Falls back to legacy `{profile_id}:{cred_type}` if the new key is not found.
/// Reads either key without changing the vault.
pub fn get_credential_from_vault(
    vault: &Vault,
    profile_id: &Uuid,
    user_id: Option<&Uuid>,
    credential_type: &str,
) -> Result<Option<Zeroizing<String>>, AppError> {
    let (primary, legacy) = credential_keys(profile_id, user_id, credential_type);
    match (vault.get(&primary)?, legacy) {
        (None, Some(legacy)) => vault.get(&legacy),
        (found, _) => Ok(found),
    }
}

/// Retrieve a stored credential for SSH auth resolution, recording vault
/// activity on a successful read so an actively-connecting (read-only) user
/// does not get auto-locked mid-use.
///
/// Wraps [`get_credential_from_vault`] and resets the idle timer **only** when a
/// stored credential is actually found. A miss (no stored credential — the user
/// will be prompted) is not "use" and must not reset the timer; an explicitly
/// provided password never reaches this function, so it never spuriously
/// extends the idle window either.
pub fn get_credential_for_auth(
    vault: &Vault,
    auto_lock: &AutoLockState,
    profile_id: &Uuid,
    user_id: Option<&Uuid>,
    credential_type: &str,
) -> Result<Option<Zeroizing<String>>, AppError> {
    let found = get_credential_from_vault(vault, profile_id, user_id, credential_type)?;
    if found.is_some() {
        // A stored credential was read for auth — this is genuine vault use.
        auto_lock.record_activity();
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AutoLockState;
    use std::time::{Duration, Instant};

    #[test]
    fn store_credential_takes_zeroizing_ownership_before_the_first_await() {
        // The suspended future's ownership is not observable through IPC.
        // Check the source ordering without inspecting plaintext heap memory.
        let source = include_str!("vault.rs");
        let before_await = source
            .split_once("pub async fn store_credential(")
            .unwrap()
            .1
            .split_once(".await")
            .unwrap()
            .0;
        assert!(
            before_await.contains("let value = Zeroizing::new(value);"),
            "store_credential must wrap the incoming value before it can suspend"
        );
    }

    #[tokio::test]
    async fn credential_store_requires_a_current_matching_user_or_bastion() {
        use crate::profile::{ConnectionProfile, ProxyJumpConfig, UserCredential};

        let dir = tempfile::tempdir().unwrap();
        let state = AppState::default();
        let user = UserCredential {
            id: Uuid::new_v4(),
            username: "ops".into(),
            auth_method: AuthMethodConfig::Password,
            is_default: true,
        };
        let mut jump: ProxyJumpConfig = serde_json::from_value(serde_json::json!({
            "host": "relay.example", "user": "ops"
        }))
        .unwrap();
        jump.auth_method = JumpAuthConfig::PublicKey {
            private_key_path: "/fixture".into(),
            passphrase_in_keychain: false,
        };
        let profile = ConnectionProfile {
            users: vec![user.clone()],
            jump_host: Some(jump.clone()),
            ..ConnectionProfile::default()
        };
        *state.profiles.lock().await = vec![profile.clone()];
        *state.vault.lock().await = Some(Vault::create(dir.path(), "test-master").unwrap());

        for (id, user_id, kind) in [
            (profile.id, Some(user.id), "password"),
            (jump.id, None, "passphrase"),
        ] {
            store_credential_for(&state, id, user_id, kind, "fixture", None)
                .await
                .unwrap();
            let vault = state.vault.lock().await;
            assert!(vault
                .as_ref()
                .unwrap()
                .has(&vault_key(&id, user_id.as_ref(), kind)));
        }

        let path = dir.path().join("vault.json");
        let before = std::fs::read(&path).unwrap();
        state
            .auto_lock
            .record_activity_at(Instant::now() - Duration::from_secs(30));
        for (id, user_id, kind) in [
            (Uuid::new_v4(), Some(user.id), "password"),
            (profile.id, Some(Uuid::new_v4()), "password"),
            (profile.id, Some(user.id), "passphrase"),
            (profile.id, None, "password"),
            (jump.id, Some(user.id), "passphrase"),
            (jump.id, None, "password"),
            (Uuid::new_v4(), None, "passphrase"),
        ] {
            assert!(matches!(
                store_credential_for(&state, id, user_id, kind, "fixture", None).await,
                Err(AppError::ProfileError(_))
            ));
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert!(state.auto_lock.idle_seconds() >= 30);
            let vault = state.vault.lock().await;
            assert!(!vault
                .as_ref()
                .unwrap()
                .has(&vault_key(&id, user_id.as_ref(), kind)));
        }
    }

    #[tokio::test]
    async fn remember_validates_the_authenticated_target_before_writing_the_vault() {
        use crate::profile::{ConnectionProfile, UserCredential};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let state = AppState::default();
        let profile_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let user = UserCredential {
            id: user_id,
            username: "fixture".into(),
            auth_method: AuthMethodConfig::Password,
            is_default: true,
        };
        state.profiles.lock().await.push(ConnectionProfile {
            id: profile_id,
            name: "Renamed profile".into(),
            host: "current.example".into(),
            port: 22,
            users: vec![user],
            ..Default::default()
        });
        *state.vault.lock().await = Some(Vault::create(dir.path(), "fixture master").unwrap());
        let target = |host| {
            serde_json::from_value::<ExpectedConnectionTarget>(json!({
                "host": host, "port": 22, "username": "fixture", "authMethod": {"type": "password"},
            }))
            .unwrap()
        };
        store_credential_for(
            &state,
            profile_id,
            Some(user_id),
            "password",
            "current fixture",
            Some(&target("current.example")),
        )
        .await
        .unwrap();
        state
            .auto_lock
            .record_activity_at(Instant::now() - Duration::from_secs(30));
        let path = dir.path().join("vault.json");
        let before = std::fs::read(&path).unwrap();
        let error = store_credential_for(
            &state,
            profile_id,
            Some(user_id),
            "password",
            "old fixture",
            Some(&target("previous.example")),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Connection target changed or could not be confirmed. Start the connection again."
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(state.auto_lock.idle_seconds() >= 30);
        let vault = state.vault.lock().await;
        assert_eq!(
            get_credential_from_vault(
                vault.as_ref().unwrap(),
                &profile_id,
                Some(&user_id),
                "password"
            )
            .unwrap()
            .unwrap()
            .as_str(),
            "current fixture"
        );
    }

    #[tokio::test]
    async fn audit_create_waits_for_vault_lock_before_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::default();
        let guard = state.vault.lock().await;
        let mut create = Box::pin(create_vault_at(&state, dir.path(), "password"));

        assert!(std::future::Future::poll(
            create.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop())
        )
        .is_pending());
        assert!(
            !Vault::exists(dir.path()),
            "create wrote before taking the mutex"
        );

        drop(guard);
        create.await.unwrap();
        assert!(Vault::exists(dir.path()));
        assert!(state.vault.lock().await.as_ref().unwrap().is_unlocked());
    }

    #[tokio::test]
    async fn audit_unlock_waits_for_vault_lock_before_reading_disk() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::default();
        let guard = state.vault.lock().await;
        let mut unlock = Box::pin(unlock_vault_at(&state, dir.path(), "password"));

        assert!(
            std::future::Future::poll(
                unlock.as_mut(),
                &mut std::task::Context::from_waker(std::task::Waker::noop())
            )
            .is_pending(),
            "unlock read the missing file before taking the mutex"
        );
        assert!(!Vault::exists(dir.path()));

        drop(guard);
        assert!(
            matches!(unlock.await, Err(AppError::VaultError(ref msg)) if msg.starts_with("Failed to read vault file: "))
        );
        assert!(state.vault.lock().await.is_none());
    }

    #[cfg(unix)]
    async fn compare_vault_entry_reset(kind: &str, removes_entry: bool) {
        use std::os::unix::{fs::symlink, net::UnixListener};

        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = dir.path().canonicalize().unwrap();
        let vault = path.join("vault.json");
        let target = path.join("untouched");
        std::fs::write(&target, b"untouched").unwrap();
        let _socket = match kind {
            "symlink" => {
                symlink(&target, &vault).unwrap();
                None
            }
            "dangling symlink" => {
                symlink(path.join("missing"), &vault).unwrap();
                None
            }
            "socket" => Some(UnixListener::bind(&vault).unwrap()),
            "directory" => {
                std::fs::create_dir(&vault).unwrap();
                None
            }
            _ => unreachable!(),
        };
        let result = reset_vault_at(&AppState::default(), &path).await;
        assert_eq!(result.is_ok(), removes_entry, "{kind}: {result:?}");
        assert_eq!(
            std::fs::symlink_metadata(&vault).is_ok(),
            !removes_entry,
            "{kind}"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
    }

    // Main (f176252) used remove_file: unlink live symlinks and special files,
    // reject directories. The explicit no-follow rule also unlinks dangling links.
    #[cfg(unix)]
    #[tokio::test]
    async fn vault_reset_unlinks_a_live_symlink_as_on_main() {
        compare_vault_entry_reset("symlink", true).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn vault_reset_unlinks_a_special_file_as_on_main() {
        compare_vault_entry_reset("socket", true).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn vault_reset_rejects_a_directory_as_on_main() {
        compare_vault_entry_reset("directory", false).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn vault_reset_unlinks_a_dangling_symlink() {
        compare_vault_entry_reset("dangling symlink", true).await;
    }

    #[tokio::test]
    async fn audit_reset_waits_for_vault_lock_before_removing_disk_state() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::default();
        create_vault_at(&state, dir.path(), "password")
            .await
            .unwrap();
        let guard = state.vault.lock().await;
        let mut reset = Box::pin(reset_vault_at(&state, dir.path()));

        assert!(std::future::Future::poll(
            reset.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop())
        )
        .is_pending());
        assert!(
            Vault::exists(dir.path()),
            "reset removed the file before taking the mutex"
        );
        assert!(guard.as_ref().unwrap().is_unlocked());

        drop(guard);
        reset.await.unwrap();
        assert!(!Vault::exists(dir.path()));
        assert!(state.vault.lock().await.is_none());
    }

    #[tokio::test]
    async fn audit_has_finds_legacy_only_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::default();
        let profile = Uuid::new_v4();
        let user = Uuid::new_v4();
        let mut vault = Vault::create(dir.path(), "password").unwrap();
        vault
            .store(&vault_key(&profile, None, "password"), "legacy")
            .unwrap();
        assert!(
            get_credential_from_vault(&vault, &profile, Some(&user), "password")
                .unwrap()
                .is_some()
        );
        *state.vault.lock().await = Some(vault);

        assert!(
            has_credential_for(&state, &profile, Some(&user), "password")
                .await
                .unwrap()
        );
        assert!(
            !has_credential_for(&state, &profile, Some(&user), "passphrase")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn audit_delete_removes_legacy_fallback_without_touching_other_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::default();
        let profile = Uuid::new_v4();
        let user = Uuid::new_v4();
        let other_user = Uuid::new_v4();
        let mut vault = Vault::create(dir.path(), "password").unwrap();
        vault
            .store(&vault_key(&profile, None, "password"), "legacy")
            .unwrap();
        vault
            .store(&vault_key(&profile, Some(&user), "password"), "current")
            .unwrap();
        vault
            .store(&vault_key(&profile, Some(&other_user), "password"), "other")
            .unwrap();
        assert_eq!(
            get_credential_from_vault(&vault, &profile, Some(&user), "password")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("current")
        );
        *state.vault.lock().await = Some(vault);

        delete_credential_for(&state, &profile, Some(&user), "password")
            .await
            .unwrap();
        let guard = state.vault.lock().await;
        let vault = guard.as_ref().unwrap();
        assert!(
            get_credential_from_vault(vault, &profile, Some(&user), "password")
                .unwrap()
                .is_none()
        );
        assert!(get_credential_from_vault(vault, &profile, None, "password")
            .unwrap()
            .is_none());
        assert_eq!(
            get_credential_from_vault(vault, &profile, Some(&other_user), "password")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("other")
        );

        let reopened = Vault::unlock(dir.path(), "password").unwrap();
        assert!(
            get_credential_from_vault(&reopened, &profile, Some(&user), "password")
                .unwrap()
                .is_none()
        );
    }

    /// A credential READ for auth (a vault hit) must reset the idle timer so an
    /// actively-connecting, read-only user is not auto-locked mid-use.
    #[test]
    fn credential_read_for_auth_resets_idle_timer_on_hit() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "correct-horse").unwrap();
        let profile_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let key = vault_key(&profile_id, Some(&user_id), "password");
        vault.store(&key, "s3cr3t").unwrap();

        let auto_lock = AutoLockState::default();
        auto_lock.set_idle_timeout_secs(900);
        // Place activity deep in the lock-eligible past. Use a future anchor so
        // Windows' monotonic `Instant` does not underflow during tests.
        let now = Instant::now() + Duration::from_secs(1_000);
        auto_lock.record_activity_at(now - Duration::from_secs(901));
        assert!(
            auto_lock.should_lock_now(now),
            "precondition: stale activity should be lock-eligible"
        );

        let found =
            get_credential_for_auth(&vault, &auto_lock, &profile_id, Some(&user_id), "password")
                .unwrap();

        assert_eq!(found.map(|z| z.to_string()), Some("s3cr3t".to_string()));
        // The read reset the timer: idle elapsed is now tiny, well under timeout.
        assert!(
            auto_lock.idle_elapsed_since(Instant::now()) < Duration::from_secs(900),
            "a successful credential read must reset last_activity"
        );
        assert!(
            !auto_lock.should_lock_now(Instant::now()),
            "after a credential read the vault must not be lock-eligible"
        );
    }

    /// A vault MISS (no stored credential — the user will be prompted) is not
    /// "use" and must NOT reset the idle timer.
    #[test]
    fn credential_read_for_auth_does_not_reset_timer_on_miss() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::create(dir.path(), "correct-horse").unwrap();
        let profile_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();

        let auto_lock = AutoLockState::default();
        auto_lock.set_idle_timeout_secs(900);
        let now = Instant::now() + Duration::from_secs(1_000);
        let stale = now - Duration::from_secs(901);
        auto_lock.record_activity_at(stale);

        let found =
            get_credential_for_auth(&vault, &auto_lock, &profile_id, Some(&user_id), "password")
                .unwrap();

        assert!(found.is_none(), "no credential stored — expected a miss");
        // The timer was NOT reset: still lock-eligible against the same `now`.
        assert!(
            auto_lock.should_lock_now(now),
            "a vault miss must not reset last_activity"
        );
    }

    /// Legacy-key hits also count as vault use and reset the idle timer.
    #[test]
    fn credential_read_for_auth_resets_timer_on_legacy_hit() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "correct-horse").unwrap();
        let profile_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        // Store under the LEGACY key format (no user_id segment).
        let legacy = vault_key(&profile_id, None, "password");
        vault.store(&legacy, "s3cr3t").unwrap();

        let auto_lock = AutoLockState::default();
        auto_lock.set_idle_timeout_secs(900);
        let now = Instant::now() + Duration::from_secs(1_000);
        auto_lock.record_activity_at(now - Duration::from_secs(901));

        let found =
            get_credential_for_auth(&vault, &auto_lock, &profile_id, Some(&user_id), "password")
                .unwrap();

        assert_eq!(found.map(|z| z.to_string()), Some("s3cr3t".to_string()));
        assert!(
            !auto_lock.should_lock_now(Instant::now()),
            "a legacy-key credential read must reset last_activity"
        );
    }
}

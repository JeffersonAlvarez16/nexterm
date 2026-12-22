use super::{device_store::FileStore, tests::data, *};
use crate::{
    commands::vault::{lock_vault_at, unlock_vault_at},
    fs_secure::secure_write_durable,
    state::AppState,
};
use serde_json::json;
use std::{
    io::Read,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};
use zeroize::Zeroizing;

#[derive(Default)]
struct LegacyStore {
    bytes: StdMutex<Option<Vec<u8>>>,
    reads: AtomicUsize,
    clears: AtomicUsize,
    unavailable: bool,
}

impl DeviceStore for LegacyStore {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
        self.reads.fetch_add(1, Relaxed);
        if self.unavailable {
            return Err(AppError::Other("Injected Keychain access denial".into()));
        }
        Ok(self.bytes.lock().unwrap().clone().map(Zeroizing::new))
    }

    fn write(&self, _: &[u8]) -> Result<(), AppError> {
        panic!("migration must not write to the Keychain");
    }

    fn clear(&self) -> Result<(), AppError> {
        self.clears.fetch_add(1, Relaxed);
        self.bytes.lock().unwrap().take();
        Ok(())
    }
}

fn file_store(data: &Path, legacy: Arc<LegacyStore>) -> Arc<dyn DeviceStore> {
    Arc::new(FileStore::new(data, legacy))
}

fn paired(id: Uuid) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "desktop": Uuid::new_v4(),
        "devices": {(id.to_string()): {"name": "Fixture phone", "key": vec![12; 32]}},
        "revoked": []
    }))
    .unwrap()
}

fn registry_path(data: &Path) -> PathBuf {
    data.join("remote/devices.json")
}

#[tokio::test]
async fn release_settings_legacy_or_unknown_consent_stays_off_but_lists_devices_and_revocations() {
    let (_dir, data) = data();
    let store = file_store(&data, Arc::default());
    let device = Uuid::new_v4();
    let revoked = Uuid::new_v4();
    let mut registry: serde_json::Value = serde_json::from_slice(&paired(device)).unwrap();
    registry["revoked"] = json!([revoked]);
    let original = serde_json::to_vec(&registry).unwrap();
    store.write(&original).unwrap();
    let settings_path = data.join("remote/settings.json");
    for settings in [
        br#"{"enabled":true}"#.as_slice(),
        br#"{"enabled":true,"consentVersion":2}"#,
        br#"{"enabled":true,"consentVersion":1}"#,
        br#"{"enabled":true,"consentVersion":1,"consentHost":"00000000-0000-0000-0000-000000000002"}"#,
    ] {
        secure_write_durable(&settings_path, settings).unwrap();
        let remote = RemoteAccess::with_store(store.clone());
        let locked = VaultHandle::default();
        remote
            .restore_with_notifications(&data, locked.clone(), Default::default(), &[], || {})
            .await
            .unwrap();
        assert!(!data.join("remote/control.sock").exists());
        let status = serde_json::to_value(remote.status(&locked).await).unwrap();
        assert_eq!(status["enabled"], false);
        assert_eq!(status["devices"], json!([{"id":device,"name":"Fixture phone","connected":false}]));
        assert_eq!(status["revoked"], json!([revoked]));
        assert_eq!(fs::read(&settings_path).unwrap(), settings);
        assert_eq!(fs::read(registry_path(&data)).unwrap(), original);
    }
}

#[tokio::test]
async fn release_settings_invalid_registry_blocks_enable_and_locked_restore() {
    let (_dir, data) = data();
    let path = registry_path(&data);
    check_parent(path.parent().unwrap(), true).unwrap();
    let state = RemoteAccess::with_store(file_store(&data, Arc::default()));
    let vault = tests::test_vault(&data);
    let settings_path = data.join("remote/settings.json");
    save_setting(path.parent().unwrap(), true).unwrap();
    let settings = fs::read(&settings_path).unwrap();
    let valid = paired(Uuid::new_v4());
    let mut oversized = valid.clone();
    oversized.resize(1024 * 1024 + 1, b' ');
    for (mode, bytes) in [
        (0o644, valid.as_slice()),
        (0o600, b"{corrupt"),
        (0o600, &oversized),
    ] {
        secure_write_durable(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        assert!(state
            .restore_with_notifications(
                &data,
                VaultHandle::default(),
                Default::default(),
                &[],
                || {}
            )
            .await
            .is_err());
        assert!(state
            .enable(&data, vault.clone(), Default::default())
            .await
            .is_err());
        assert!(!data.join("remote/control.sock").exists());
        let status = serde_json::to_value(state.status(&vault).await).unwrap();
        assert_eq!(status["devicesUnavailable"], true);
        assert_eq!(status["enabled"], false);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read(&settings_path).unwrap(), settings);
    }
}

#[test]
fn n7_file_store_round_trips_and_atomically_replaces_owner_only_data() {
    let (_dir, data) = data();
    let path = registry_path(&data);
    let store = file_store(&data, Arc::default());
    let before = paired(Uuid::new_v4());
    let after = paired(Uuid::new_v4());
    assert!(store.read().unwrap().is_none());
    store.write(&before).unwrap();
    let mut original = fs::File::open(&path).unwrap();
    store.write(&after).unwrap();
    let mut snapshot = Vec::new();
    original.read_to_end(&mut snapshot).unwrap();
    assert_eq!(snapshot, before);
    assert_eq!(original.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        fs::metadata(data.join("remote")).unwrap().mode() & 0o777,
        0o700
    );
    assert_eq!(fs::read(&path).unwrap(), after);
    assert!(!path.with_extension("json.tmp").exists());
    let reopened = file_store(&data, Arc::default());
    assert_eq!(&**reopened.read().unwrap().unwrap(), after);

    fs::create_dir(path.with_extension("json.tmp")).unwrap();
    assert!(store.write(&before).is_err());
    assert_eq!(fs::read(path).unwrap(), after);
}

#[tokio::test]
async fn n7_corrupt_or_unreadable_registry_reports_unavailable_without_erasing() {
    let (_dir, data) = data();
    let path = registry_path(&data);
    check_parent(path.parent().unwrap(), true).unwrap();
    let original = b"{corrupt";
    secure_write_durable(&path, original).unwrap();
    let legacy = Arc::new(LegacyStore::default());
    let remote = RemoteAccess::with_store(file_store(&data, legacy.clone()));
    for mode in [0o600, 0o000] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        let status = serde_json::to_value(remote.status(&VaultHandle::default()).await).unwrap();
        assert_eq!(status["devicesUnavailable"], true);
        assert_eq!(status["devices"], json!([]));
        let error = remote.revoke(Uuid::new_v4()).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            if mode == 0o600 {
                "Invalid remote device registry"
            } else {
                "Unsafe remote device registry permissions"
            }
        );
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, mode);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(legacy.reads.load(Relaxed), 0);
        assert_eq!(legacy.clears.load(Relaxed), 0);
    }
}

#[tokio::test]
async fn n7_keychain_access_denial_does_not_block_startup_or_vault_migration() {
    let (_dir, data) = data();
    let mut vault = Vault::create(&data, "remote fixture").unwrap();
    let id = Uuid::new_v4();
    let registry_key = "nexterm.remote.devices.v1";
    let registry = String::from_utf8(paired(id)).unwrap();
    vault.store(registry_key, &registry).unwrap();
    drop(vault);
    let parent = data.join("remote");
    check_parent(&parent, true).unwrap();
    save_setting(&parent, true).unwrap();
    let legacy = Arc::new(LegacyStore {
        unavailable: true,
        ..LegacyStore::default()
    });
    let app = AppState {
        remote: Arc::new(RemoteAccess::with_store(file_store(&data, legacy.clone()))),
        ..AppState::default()
    };
    app.remote
        .restore_with_notifications(&data, app.vault.clone(), app.sessions.clone(), &[], || {})
        .await
        .unwrap();
    assert_eq!(legacy.reads.load(Relaxed), 1);
    let status = serde_json::to_value(app.remote.status(&app.vault).await).unwrap();
    assert_eq!(
        status,
        json!({"enabled":true,"unlocked":false,"invite":null,"pending":null,"devices":[],"terminals":[]})
    );
    assert!(!registry_path(&data).exists());
    assert_eq!(legacy.clears.load(Relaxed), 0);
    unlock_vault_at(&app, &data, "remote fixture")
        .await
        .unwrap();
    let status = serde_json::to_value(app.remote.status(&app.vault).await).unwrap();
    assert_eq!(
        status["devices"],
        json!([{"id":id,"name":"Fixture phone","connected":false}])
    );
    assert!(!Vault::unlock(&data, "remote fixture")
        .unwrap()
        .has(registry_key));
    app.remote.revoke(id).await.unwrap();
    let revoked = fs::read(registry_path(&data)).unwrap();
    lock_vault_at(&app).await;
    unlock_vault_at(&app, &data, "remote fixture")
        .await
        .unwrap();
    let status = serde_json::to_value(app.remote.status(&app.vault).await).unwrap();
    assert_eq!(status["devices"], json!([]));
    assert_eq!(fs::read(registry_path(&data)).unwrap(), revoked);
    assert_eq!(legacy.reads.load(Relaxed), 1);
    assert_eq!(legacy.clears.load(Relaxed), 0);
}

#[tokio::test]
async fn n7_keychain_records_are_cleared_only_after_a_durable_file_commit() {
    for uncertain in [false, true] {
        let (_dir, data) = data();
        let id = Uuid::new_v4();
        let original = paired(id);
        let legacy = Arc::new(LegacyStore {
            bytes: StdMutex::new(Some(original.clone())),
            ..LegacyStore::default()
        });
        let remote = RemoteAccess::with_store(file_store(&data, legacy.clone()));
        if uncertain {
            crate::fs_secure::fail_next_parent_sync_for_test();
        }
        let vault = VaultHandle::default();
        remote
            .restore_with_notifications(&data, vault.clone(), Default::default(), &[], || {})
            .await
            .unwrap();
        let status = serde_json::to_value(remote.status(&vault).await).unwrap();
        assert_eq!(
            status["devices"],
            json!([{"id":id,"name":"Fixture phone","connected":false}])
        );
        assert_eq!(fs::read(registry_path(&data)).unwrap(), original);
        assert_eq!(legacy.reads.load(Relaxed), 1);
        assert_eq!(legacy.clears.load(Relaxed), usize::from(!uncertain));
        remote.reset(&data).await.unwrap();
        let reopened = RemoteAccess::with_store(file_store(&data, legacy.clone()));
        reopened
            .restore_with_notifications(&data, vault.clone(), Default::default(), &[], || {})
            .await
            .unwrap();
        let status = serde_json::to_value(reopened.status(&vault).await).unwrap();
        assert_eq!(status["devices"], json!([]));
        assert_eq!(legacy.reads.load(Relaxed), 1);
    }
}

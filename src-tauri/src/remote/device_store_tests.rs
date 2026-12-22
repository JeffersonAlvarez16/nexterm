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
    let valid = paired(Uuid::new_v4());
    let mut oversized = valid.clone();
    oversized.resize(1024 * 1024 + 1, b' ');
    for (mode, bytes) in [
        (0o644, valid.as_slice()),
        (0o600, b"{corrupt"),
        (0o600, &oversized),
    ] {
        save_setting(path.parent().unwrap(), true).unwrap();
        let settings = fs::read(&settings_path).unwrap();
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
        assert_eq!(fs::read(&settings_path).unwrap(), settings);
        assert!(state
            .enable(&data, vault.clone(), Default::default())
            .await
            .is_err());
        assert!(!data.join("remote/control.sock").exists());
        let status = serde_json::to_value(state.status(&vault).await).unwrap();
        assert_eq!(status["devicesUnavailable"], true);
        assert_eq!(status["enabled"], false);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(!load_setting(path.parent().unwrap()).unwrap());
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

#[tokio::test]
async fn vault_reset_recovers_damaged_files_but_keeps_pairings_if_vault_cannot_be_removed() {
    use crate::commands::vault::reset_vault_at;
    for damaged in ["settings.json", "devices.json"] {
        let (_dir, data) = data();
        let parent = data.join("remote");
        let app = AppState {
            remote: Arc::new(RemoteAccess::with_store(file_store(&data, Arc::default()))),
            ..AppState::default()
        };
        let registry = paired(Uuid::new_v4());
        app.remote.store().write(&registry).unwrap();
        let path = parent.join(damaged);
        secure_write_durable(&path, b"{corrupt").unwrap();
        let vault = data.join("vault.json");
        fs::create_dir(&vault).unwrap();
        assert!(reset_vault_at(&app, &data).await.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{corrupt");
        assert_eq!(
            fs::read(registry_path(&data)).unwrap(),
            if damaged == "devices.json" {
                b"{corrupt".as_slice()
            } else {
                registry.as_slice()
            }
        );

        fs::rename(&vault, data.join("blocked-vault")).unwrap();
        Vault::create(&data, "remote fixture").unwrap();
        reset_vault_at(&app, &data).await.unwrap();
        assert!(!vault.exists());
        assert!(!load_setting(&parent).unwrap());
        assert_eq!(fs::read(registry_path(&data)).unwrap(), b"null");
        let backup = fs::read_dir(&parent)
            .unwrap()
            .flatten()
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{damaged}.rejected-"))
            })
            .unwrap()
            .path();
        assert_eq!(fs::metadata(&backup).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::read(backup.join(damaged)).unwrap(), b"{corrupt");
    }
}

#[test]
fn registry_concurrent_reads_and_atomic_replaces_report_no_errors() {
    use std::{sync::Barrier, thread};
    let (_dir, data) = data();
    let store = file_store(&data, Arc::default());
    let first = paired(Uuid::new_v4());
    let second = paired(Uuid::new_v4());
    store.write(&first).unwrap();
    let path = registry_path(&data);
    let start = Barrier::new(5);
    thread::scope(|scope| {
        scope.spawn(|| {
            start.wait();
            // Deliberately emulate an independent writer that cannot take the in-process lock.
            for n in 0..1500 {
                secure_write_durable(&path, if n % 2 == 0 { &first } else { &second }).unwrap();
            }
        });
        let readers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    let mut errors = std::collections::BTreeMap::new();
                    for _ in 0..25_000 {
                        let problem = match store.read() {
                            Ok(Some(ref data)) if **data == first || **data == second => continue,
                            Ok(_) => "Registry missing or unexpected fixture bytes".into(),
                            Err(error) => error.to_string(),
                        };
                        *errors.entry(problem).or_insert(0) += 1;
                    }
                    errors
                })
            })
            .collect();
        let errors: Vec<_> = readers
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|errors| !errors.is_empty())
            .collect();
        assert!(errors.is_empty(), "Concurrent read errors: {errors:?}");
    });
}

#[tokio::test]
async fn phone_recovery_preserves_a_valid_registry_and_does_not_follow_symlinks() {
    use std::os::unix::fs::symlink;

    let (_dir, data) = data();
    let parent = data.join("remote");
    let settings = parent.join("settings.json");
    let sentinel = data.join("untouched");
    fs::write(&sentinel, b"untouched").unwrap();
    let remote = RemoteAccess::with_store(file_store(&data, Arc::default()));
    let mut registry: serde_json::Value = serde_json::from_slice(&paired(Uuid::new_v4())).unwrap();
    registry["revoked"] = json!([Uuid::new_v4()]);
    let bytes = serde_json::to_vec(&registry).unwrap();
    remote.store().write(&bytes).unwrap();
    symlink(&sentinel, &settings).unwrap();
    let vault = tests::test_vault(&data);

    remote.repair(&data, &vault).await.unwrap();
    assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
    assert_eq!(fs::read(registry_path(&data)).unwrap(), bytes);
    assert!(!load_setting(&parent).unwrap());
    assert!(!parent.join("control.sock").exists());
    let backup = fs::read_dir(&parent)
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("settings.json.rejected-")
        })
        .unwrap()
        .path();
    assert_eq!(fs::metadata(&backup).unwrap().mode() & 0o777, 0o700);
    assert_eq!(
        fs::read_link(backup.join("settings.json")).unwrap(),
        sentinel
    );

    secure_write_durable(&registry_path(&data), b"{corrupt").unwrap();
    remote.repair(&data, &vault).await.unwrap();
    assert_eq!(fs::read(registry_path(&data)).unwrap(), b"null");
    assert!(!load_setting(&parent).unwrap());
    assert!(!parent.join("control.sock").exists());
}

#[tokio::test]
async fn running_listener_still_closes_on_real_registry_corruption() {
    let (_dir, data) = data();
    let remote = RemoteAccess::with_store(file_store(&data, Arc::default()));
    remote.store().write(&paired(Uuid::new_v4())).unwrap();
    remote
        .enable(&data, tests::test_vault(&data), Default::default())
        .await
        .unwrap();
    let socket = data.join("remote/control.sock");
    let mut phone = UnixStream::connect(&socket).await.unwrap();
    secure_write_durable(&registry_path(&data), b"{corrupt").unwrap();
    let closed = tokio::time::timeout(
        Duration::from_secs(4),
        tokio::io::AsyncReadExt::read(&mut phone, &mut [0u8]),
    )
    .await
    .unwrap();
    assert_eq!(closed.unwrap(), 0);
    tokio::time::timeout(Duration::from_secs(1), async {
        while socket.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fs::read(registry_path(&data)).unwrap(), b"{corrupt");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn immutable_registry_blocks_vault_reset_without_destroying_either_file() {
    use crate::commands::vault::reset_vault_at;
    use std::os::fd::AsRawFd;
    let (_dir, data) = data();
    let app = AppState {
        remote: Arc::new(RemoteAccess::with_store(file_store(&data, Arc::default()))),
        ..AppState::default()
    };
    let bytes = paired(Uuid::new_v4());
    app.remote.store().write(&bytes).unwrap();
    let vault_path = data.join("vault.json");
    Vault::create(&data, "remote fixture").unwrap();
    let file = fs::File::open(registry_path(&data)).unwrap();
    // SAFETY: the descriptor refers to the test-owned registry and stays open.
    assert_eq!(
        unsafe { libc::fchflags(file.as_raw_fd(), libc::UF_IMMUTABLE) },
        0
    );
    let result = reset_vault_at(&app, &data).await;
    assert_eq!(unsafe { libc::fchflags(file.as_raw_fd(), 0) }, 0);
    assert!(result.is_err());
    assert!(
        vault_path.exists(),
        "vault was deleted before registry invalidation"
    );
    assert_eq!(fs::read(registry_path(&data)).unwrap(), bytes);
}

async fn assert_failed_reset(data: &Path, enabled: bool, block: impl Fn(&Path, bool)) {
    let parent = data.join("remote");
    let remote = RemoteAccess::with_store(file_store(data, Arc::default()));
    let bytes = paired(Uuid::new_v4());
    remote.store().write(&bytes).unwrap();
    save_setting(&parent, enabled).unwrap();
    block(&parent, true);
    let committed = std::cell::Cell::new(false);
    let result = remote
        .reset_for_vault(data, || {
            committed.set(true);
            Ok(())
        })
        .await;
    block(&parent, false);
    assert!(result.is_err());
    assert!(!committed.get(), "vault was deleted after a failed disable");
    assert_eq!(fs::read(registry_path(data)).unwrap(), bytes);
    assert_eq!(load_setting(&parent).unwrap(), enabled);
    assert_eq!(remote.disable_pending.load(Relaxed), enabled);

    remote.disable(data).await.unwrap();
    assert!(!load_setting(&parent).unwrap());
    assert!(!remote.disable_pending.load(Relaxed));
}

#[tokio::test]
async fn reset_in_a_read_only_folder_offers_the_disable_retry() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, data) = data();
    assert_failed_reset(&data, true, |parent, blocked| {
        let mode = if blocked { 0o500 } else { 0o700 };
        fs::set_permissions(parent, fs::Permissions::from_mode(mode)).unwrap();
    })
    .await;
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn reset_in_a_locked_folder_offers_the_disable_retry_only_while_enabled() {
    use std::os::fd::AsRawFd;
    for enabled in [true, false] {
        let (_dir, data) = data();
        assert_failed_reset(&data, enabled, |parent, blocked| {
            let dir = fs::File::open(parent).unwrap();
            let flags = if blocked { libc::UF_IMMUTABLE } else { 0 };
            // SAFETY: the descriptor refers to the test-owned folder and stays open.
            assert_eq!(unsafe { libc::fchflags(dir.as_raw_fd(), flags) }, 0);
        })
        .await;
    }
}

#[tokio::test]
async fn repair_with_an_unsafe_folder_offers_the_disable_retry() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, data) = data();
    let remote = RemoteAccess::with_store(file_store(&data, Arc::default()));
    let vault = tests::test_vault(&data);
    let parent = data.join("remote");
    let bytes = paired(Uuid::new_v4());
    remote.store().write(&bytes).unwrap();
    save_setting(&parent, true).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o500)).unwrap();
    let result = remote.repair(&data, &vault).await;
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();

    assert!(result.is_err());
    assert_eq!(fs::read(registry_path(&data)).unwrap(), bytes);
    assert!(load_setting(&parent).unwrap());
    assert!(remote.disable_pending.load(Relaxed));
    remote.disable(&data).await.unwrap();
    assert!(!load_setting(&parent).unwrap());
    assert!(!remote.disable_pending.load(Relaxed));
}

#[tokio::test]
async fn rollback_failure_after_access_was_saved_as_off_does_not_offer_the_retry() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, data) = data();
    let remote = RemoteAccess::with_store(file_store(&data, Arc::default()));
    let parent = data.join("remote");
    remote.store().write(&paired(Uuid::new_v4())).unwrap();
    save_setting(&parent, true).unwrap();
    let result = remote
        .reset_for_vault(&data, || {
            fs::set_permissions(&parent, fs::Permissions::from_mode(0o500))?;
            Err(AppError::Other("Injected vault deletion failure".into()))
        })
        .await;
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();

    assert!(result.is_err());
    assert!(!load_setting(&parent).unwrap());
    assert!(!remote.disable_pending.load(Relaxed));
}

#[tokio::test]
async fn registry_is_already_invalid_when_vault_deletion_starts_and_rolls_back_on_error() {
    let (_dir, data) = data();
    let parent = data.join("remote");
    let remote = RemoteAccess::with_store(file_store(&data, Arc::default()));
    let bytes = paired(Uuid::new_v4());
    remote.store().write(&bytes).unwrap();
    save_setting(&parent, true).unwrap();
    let staged = std::cell::Cell::new(false);
    let result = remote
        .reset_for_vault(&data, || {
            staged.set(
                matches!(read_setting(&parent), Ok(Some(settings)) if !settings.enabled)
                    && fs::read(registry_path(&data)).is_ok_and(|bytes| bytes == b"null"),
            );
            Err(AppError::Other("Injected vault deletion failure".into()))
        })
        .await;
    assert!(
        staged.get(),
        "old registry was still live when the vault commit started"
    );
    assert_eq!(
        result.unwrap_err().to_string(),
        "Injected vault deletion failure"
    );
    assert_eq!(fs::read(registry_path(&data)).unwrap(), bytes);
    assert!(!load_setting(&parent).unwrap());
}

#[test]
fn registry_sync_failure_rolls_back_without_invoking_vault_deletion() {
    let (_dir, data) = data();
    let store = file_store(&data, Arc::default());
    let bytes = paired(Uuid::new_v4());
    store.write(&bytes).unwrap();
    let invalidate = store.prepare_reset(false).unwrap().unwrap();
    crate::fs_secure::fail_next_parent_sync_for_test();
    let mut called = false;
    let result = invalidate(&mut || {
        called = true;
        Ok(())
    });
    assert!(result.is_err());
    assert!(!called);
    assert_eq!(fs::read(registry_path(&data)).unwrap(), bytes);
}

#[tokio::test]
async fn healthy_recovery_leaves_the_listener_and_files_unchanged() {
    let (_dir, data) = data();
    let remote = RemoteAccess::with_store(file_store(&data, Arc::default()));
    let vault = tests::test_vault(&data);
    remote.store().write(&paired(Uuid::new_v4())).unwrap();
    remote
        .enable(&data, vault.clone(), Default::default())
        .await
        .unwrap();
    let socket = data.join("remote/control.sock");
    let _probe = UnixStream::connect(&socket).await.unwrap();
    let path = data.join("remote/settings.json");
    let before = fs::read(&path).unwrap();
    remote.repair(&data, &vault).await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(UnixStream::connect(&socket).await.is_ok());
}

#[tokio::test]
async fn locked_recovery_cannot_replace_a_damaged_registry() {
    let (_dir, data) = data();
    let remote = RemoteAccess::with_store(file_store(&data, Arc::default()));
    check_parent(&data.join("remote"), true).unwrap();
    let path = registry_path(&data);
    secure_write_durable(&path, b"{corrupt").unwrap();
    let result = remote.repair(&data, &VaultHandle::default()).await;
    assert!(matches!(result, Err(AppError::VaultLocked)));
    assert_eq!(fs::read(&path).unwrap(), b"{corrupt");
}

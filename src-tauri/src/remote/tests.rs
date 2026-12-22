use super::protocol_tests::{control, read_control};
use super::*;
use serde_json::json;
use std::{
    fs,
    os::unix::{
        fs::{symlink, FileTypeExt, PermissionsExt},
        net::UnixListener as StdListener,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

pub(super) fn data() -> (tempfile::TempDir, std::path::PathBuf) {
    // macOS SUN_LEN is 104; the runner\'s TMPDIR can itself be longer.
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().canonicalize().unwrap();
    (dir, path)
}

pub(super) fn test_vault(data: &Path) -> VaultHandle {
    Arc::new(Mutex::new(Some(
        Vault::create(data, "remote fixture").unwrap(),
    )))
}

#[tokio::test]
async fn remote_explicit_enable_disable_relaunch_and_modes() {
    let (_scratch, data) = data();
    let parent = data.join("remote");
    let path = parent.join("control.sock");
    let settings = parent.join("settings.json");
    let accepted = r#"{"enabled":true,"consentVersion":1,"consentHost":"00000000-0000-0000-0000-000000000001"}"#;
    let state = RemoteAccess::default();
    let locked = Arc::new(Mutex::new(None));
    state
        .restore_with_notifications(&data, locked.clone(), Default::default(), &[], || {})
        .await
        .unwrap();
    let vault = test_vault(&data);
    assert!(!parent.exists());
    state
        .enable(&data, vault.clone(), Default::default())
        .await
        .unwrap();
    assert_eq!(
        fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let meta = fs::symlink_metadata(&path).unwrap();
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_to_string(&settings).unwrap(), accepted);
    let mut client = UnixStream::connect(&path).await.unwrap();
    let mut buf = [0; 1];
    assert!(timeout(Duration::from_millis(50), client.read(&mut buf))
        .await
        .is_err());
    client
        .write_all(&control(json!({"type":"hello","versions":[1]})))
        .await
        .unwrap();
    assert_eq!(
        read_control(&mut client).await,
        json!({"type":"hello.ok","version":1})
    );

    state.disable(&data).await.unwrap();
    assert!(!path.exists());
    assert_eq!(
        fs::read_to_string(&settings).unwrap(),
        r#"{"enabled":false}"#
    );
    assert_eq!(
        timeout(Duration::from_secs(1), client.read(&mut buf))
            .await
            .unwrap()
            .unwrap(),
        0
    );

    state
        .restore_with_notifications(&data, locked.clone(), Default::default(), &[], || {})
        .await
        .unwrap();
    assert!(!path.exists());
    state
        .enable(&data, vault, Default::default())
        .await
        .unwrap();
    state.shutdown().await;
    drop(state);
    let relaunched = RemoteAccess::default();
    relaunched
        .restore_with_notifications(&data, locked, Default::default(), &[], || {})
        .await
        .unwrap();
    let mut client = UnixStream::connect(&path).await.unwrap();
    client
        .write_all(&control(json!({"type":"hello","versions":[1]})))
        .await
        .unwrap();
    assert_eq!(
        read_control(&mut client).await,
        json!({"type":"hello.ok","version":1})
    );
    assert_eq!(fs::read_to_string(&settings).unwrap(), accepted);
}

#[tokio::test]
async fn remote_n3_rejects_unsolicited_or_replayed_proofs() {
    let (_scratch, data) = data();
    let state = RemoteAccess::default();
    let vault = test_vault(&data);
    state
        .enable(&data, vault.clone(), Default::default())
        .await
        .unwrap();
    for kind in ["pair.proof", "auth.proof"] {
        let mut peer = UnixStream::connect(data.join("remote/control.sock"))
            .await
            .unwrap();
        peer.write_all(&control(json!({"type":"hello","versions":[1]})))
            .await
            .unwrap();
        assert_eq!(
            read_control(&mut peer).await,
            json!({"type":"hello.ok","version":1})
        );
        peer.write_all(&control(
            json!({"type":kind,"proof":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}),
        ))
        .await
        .unwrap();
        assert_eq!(
            read_control(&mut peer).await,
            json!({"type":"error","code":"UNAUTHENTICATED"})
        );
        assert_eq!(
            timeout(Duration::from_secs(1), peer.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }
}

#[tokio::test]
async fn remote_peer_uid_gate_rejects_mismatch() {
    let (_scratch, data) = data();
    // macOS getpeereid requires a connected, named socket, not socketpair.
    let path = data.join("peer.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let client = UnixStream::connect(&path).await.unwrap();
    let (server, _) = listener.accept().await.unwrap();
    let uid = endpoint::uid();
    check_peer(&client, uid).unwrap();
    check_peer(&server, uid).unwrap();
    assert_eq!(
        check_peer(&server, uid ^ 1).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[tokio::test]
async fn remote_only_replaces_a_stale_owned_socket() {
    let (_scratch, data) = data();
    let parent = data.join("remote");
    fs::create_dir(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let path = parent.join("control.sock");
    let state = RemoteAccess::default();
    let vault = test_vault(&data);
    fs::write(&path, b"keep").unwrap();
    assert!(state
        .enable(&data, vault.clone(), Default::default())
        .await
        .is_err());
    assert_eq!(fs::read(&path).unwrap(), b"keep");
    fs::remove_file(&path).unwrap();
    symlink("missing", &path).unwrap();
    assert!(state
        .enable(&data, vault.clone(), Default::default())
        .await
        .is_err());
    assert_eq!(fs::read_link(&path).unwrap(), Path::new("missing"));
    fs::remove_file(&path).unwrap();

    let live = StdListener::bind(&path).unwrap();
    assert!(state
        .enable(&data, vault.clone(), Default::default())
        .await
        .is_err());
    assert!(!parent.join("settings.json").exists());
    assert!(UnixStream::connect(&path).await.is_ok());
    drop(live);
    state
        .enable(&data, vault.clone(), Default::default())
        .await
        .unwrap();
    assert!(UnixStream::connect(&path).await.is_ok());
}

#[tokio::test]
async fn remote_fails_closed_on_symlink_unsafe_parent_and_overlong_path() {
    let (_scratch, data) = data();
    let state = RemoteAccess::default();
    let vault = test_vault(&data);
    let parent = data.join("remote");
    symlink(&data, &parent).unwrap();
    assert!(state
        .enable(&data, vault.clone(), Default::default())
        .await
        .is_err());
    assert!(fs::symlink_metadata(&parent).unwrap().is_symlink());
    fs::remove_file(&parent).unwrap();
    fs::create_dir(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o775)).unwrap();
    assert!(state
        .enable(&data, vault.clone(), Default::default())
        .await
        .is_err());
    assert!(!parent.join("settings.json").exists());
    let long = data.join("x".repeat(128));
    assert!(
        matches!(state.enable(&long, vault.clone(), Default::default()).await, Err(AppError::Io(error)) if error.kind() == io::ErrorKind::InvalidInput)
    );
    assert!(!long.exists());
}

#[tokio::test]
async fn release_settings_rejects_unsafe_input_without_rewriting_and_leaves_agent_socket_alone() {
    let (_scratch, data) = data();
    let parent = data.join("remote");
    check_parent(&parent, true).unwrap();
    let agent_path = parent.join("agent.sock");
    let agent = UnixListener::bind(&agent_path).unwrap();
    let settings = parent.join("settings.json");
    let state = RemoteAccess::default();
    let vault = test_vault(&data);
    for (mode, bytes) in [
        (0o644, br#"{"enabled":true,"consentVersion":1}"#.as_slice()),
        (0o600, b"{corrupt".as_slice()),
        (0o600, &[b' '; 1025]),
    ] {
        fs::write(&settings, bytes).unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(mode)).unwrap();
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
        assert!(state.disable(&data).await.is_err());
        assert!(!parent.join("control.sock").exists());
        assert_eq!(fs::read(&settings).unwrap(), bytes);
        assert_eq!(fs::metadata(&settings).unwrap().mode() & 0o777, mode);
    }
    fs::write(&settings, br#"{"enabled":false}"#).unwrap();
    state.disable(&data).await.unwrap();
    state
        .enable(&data, vault, Default::default())
        .await
        .unwrap();
    assert!(parent.join("control.sock").exists());
    state.disable(&data).await.unwrap();
    assert!(!parent.join("control.sock").exists());
    let _client = UnixStream::connect(&agent_path).await.unwrap();
    agent.accept().await.unwrap();
}

#[tokio::test]
async fn release_settings_audits_enable_disable_with_no_user_data() {
    let (_scratch, data) = data();
    let state = RemoteAccess::default();
    state
        .enable(&data, test_vault(&data), Default::default())
        .await
        .unwrap();
    state.disable(&data).await.unwrap();

    let audit = data.join("remote/phone-audit.jsonl");
    assert_eq!(fs::metadata(&audit).unwrap().mode() & 0o777, 0o600);
    let bytes = fs::read_to_string(audit).unwrap();
    let records: Vec<serde_json::Value> = bytes
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    for (record, event) in records.iter().zip(["enable", "disable"]) {
        let mut record = record.as_object().unwrap().clone();
        assert!(record.remove("timestamp").unwrap().is_string());
        assert_eq!(
            json!(record),
            json!({"event":event,"device":null,"session":null,"result":"ok"})
        );
    }
}

#[tokio::test]
async fn enable_after_durability_warning_stays_live_and_disable_reports_warning() {
    let (_scratch, data) = data();
    let vault = test_vault(&data);
    let state = RemoteAccess::default();
    let parent = data.join("remote");
    crate::fs_secure::fail_next_parent_sync_for_test();
    let result = state.enable(&data, vault, Default::default()).await;
    if result.is_err() {
        assert!(!load_setting(&parent).unwrap());
    }
    result.unwrap();
    assert!(UnixStream::connect(parent.join("control.sock"))
        .await
        .is_ok());
    crate::fs_secure::fail_next_parent_sync_for_test();
    assert!(state.disable(&data).await.is_err());
    assert!(!parent.join("control.sock").exists());
    assert!(!load_setting(&parent).unwrap());
}

#[tokio::test]
async fn disable_ignores_an_owned_stale_regular_stage_but_reports_an_unsafe_one() {
    let (_scratch, data) = data();
    let vault = test_vault(&data);
    let state = RemoteAccess::default();
    let parent = data.join("remote");
    let stage = parent.join("settings.json.tmp");
    state
        .enable(&data, vault.clone(), Default::default())
        .await
        .unwrap();
    fs::write(&stage, b"stale").unwrap();
    fs::set_permissions(&stage, fs::Permissions::from_mode(0o400)).unwrap();
    state.disable(&data).await.unwrap();
    assert!(!load_setting(&parent).unwrap());
    assert!(!parent.join("control.sock").exists());

    state
        .enable(&data, vault.clone(), Default::default())
        .await
        .unwrap();
    // This distinct node is not eligible for use as a staging file.
    fs::rename(&stage, parent.join("saved-stage")).unwrap();
    symlink("untouched", &stage).unwrap();
    assert!(state.disable(&data).await.is_err());
    assert!(load_setting(&parent).unwrap());
    assert!(!parent.join("control.sock").exists());
    let status = serde_json::to_value(state.status(&vault).await).unwrap();
    assert_eq!(status["disablePending"], true);
    fs::rename(&stage, parent.join("saved-symlink")).unwrap();
    state.disable(&data).await.unwrap();
    assert!(!load_setting(&parent).unwrap());
    assert!(serde_json::to_value(state.status(&vault).await).unwrap()["disablePending"].is_null());
}

#[tokio::test]
async fn explicit_enable_rejects_a_locked_vault_even_with_a_live_listener() {
    let (_scratch, data) = data();
    let state = RemoteAccess::default();
    let vault = test_vault(&data);
    state
        .enable(&data, vault.clone(), Default::default())
        .await
        .unwrap();
    let settings = data.join("remote/settings.json");
    let before = fs::read(&settings).unwrap();
    vault.lock().await.as_mut().unwrap().lock();
    assert!(matches!(
        state.enable(&data, vault, Default::default()).await,
        Err(AppError::VaultLocked)
    ));
    assert!(UnixStream::connect(data.join("remote/control.sock"))
        .await
        .is_ok());
    assert_eq!(fs::read(settings).unwrap(), before);
    assert!(state.disable(&data).await.is_ok());
}

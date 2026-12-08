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
    let state = RemoteAccess::default();
    let locked = Arc::new(Mutex::new(None));
    state
        .restore_with_notifications(&data, locked.clone(), Default::default(), &[], |_| {})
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
    assert_eq!(
        fs::read_to_string(&settings).unwrap(),
        r#"{"enabled":true}"#
    );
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
        .restore_with_notifications(&data, locked.clone(), Default::default(), &[], |_| {})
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
        .restore_with_notifications(&data, locked, Default::default(), &[], |_| {})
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
    assert_eq!(
        fs::read_to_string(&settings).unwrap(),
        r#"{"enabled":true}"#
    );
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

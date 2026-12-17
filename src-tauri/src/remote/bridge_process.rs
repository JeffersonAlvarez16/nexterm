#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, net::UnixListener, process::Command, time::timeout};

fn bridge(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexterm-remote-bridge"));
    cmd.env("HOME", home)
        .env("XDG_DATA_HOME", home)
        .kill_on_drop(true);
    cmd
}

#[tokio::test]
async fn remote_bridge_missing_socket_and_usage_do_not_write_stdout() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let home = scratch.path().canonicalize().unwrap();
    let output = timeout(Duration::from_secs(2), bridge(&home).output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        b"nexterm-remote-bridge: NexTerm is not running or remote access is disabled\n"
    );
    let output = bridge(&home).arg("other-socket").output().await.unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(output.stderr, b"Usage: nexterm-remote-bridge\n");
    assert!(fs::read_dir(&home).unwrap().next().is_none());
}

#[tokio::test]
async fn remote_bridge_noninteractive_socket_eof_does_not_wait_for_stdin() {
    // Keep the synthetic macOS app data path inside SUN_LEN.
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let home = scratch.path().canonicalize().unwrap();
    #[cfg(target_os = "macos")]
    let data = home.join("Library/Application Support");
    #[cfg(target_os = "linux")]
    let data = home.clone();
    let parent = data.join("com.jeffersonalvarez.nexterm/remote");
    fs::create_dir_all(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let path = parent.join("control.sock");
    let listener = UnixListener::bind(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let mut child = bridge(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut open_stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    timeout(Duration::from_secs(2), async {
        use tokio::io::AsyncWriteExt;
        let (mut peer, _) = listener.accept().await.unwrap();
        open_stdin.write_all(b"\xff\0").await.unwrap();
        let mut payload = [0; 2];
        peer.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"\xff\0");
        peer.write_all(b"\0\xff").await.unwrap();
        stdout.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"\0\xff");
        drop(peer);
        assert_eq!(stdout.read(&mut payload).await.unwrap(), 0);
        assert!(child.wait().await.unwrap().success());
        assert_eq!(stderr.read(&mut payload).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

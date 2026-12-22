use super::{super::protocol_tests::binary, *};
use crate::profile::Environment;
use russh_sftp::{protocol::*, server::Handler};
use std::sync::Mutex as StdMutex;

const PATH: &str = "/other/../target/report";
const DATA: &[u8] = &[0, 255, 128, 1];
const HARDLINK: &str = "hardlink@openssh.com";
const POSIX: &str = "posix-rename@openssh.com";

#[derive(Default)]
struct Disk {
    target: Option<Vec<u8>>,
    staged: Option<(String, Vec<u8>)>,
    actions: Vec<&'static str>,
    race: bool,
    lose_result: bool,
    deny_cleanup: bool,
    backup: Option<(String, Vec<u8>)>,
    backup_path: Option<String>,
    fail_at: &'static [&'static str],
    backup_pause: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    replace_temp: bool,
    replace_backup: bool,
    no_replace: bool,
    occupy_on_restore: bool,
}

fn attrs(id: u32, size: usize, modified: u32, permissions: u32) -> Attrs {
    Attrs {
        id,
        attrs: FileAttributes {
            size: Some(size as u64),
            permissions: Some(permissions),
            atime: Some(modified),
            mtime: Some(modified),
            ..FileAttributes::empty()
        },
    }
}

struct Server {
    disk: Arc<StdMutex<Disk>>,
    extensions: bool,
    cleaned: mpsc::UnboundedSender<()>,
}

impl Handler for Server {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        version: u32,
        _: std::collections::HashMap<String, String>,
    ) -> Result<Version, StatusCode> {
        assert_eq!(version, 3);
        let mut reply = Version::new();
        if self.extensions {
            reply
                .extensions
                .extend([(HARDLINK.into(), "1".into()), (POSIX.into(), "1".into())]);
        } else if self.disk.lock().unwrap().no_replace {
            reply.extensions.insert(HARDLINK.into(), "1".into());
        }
        Ok(reply)
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let disk = self.disk.lock().unwrap();
        if path == PATH {
            let data = disk.target.as_ref().ok_or(StatusCode::NoSuchFile)?;
            let mode = if data == DATA { 0o100600 } else { 0o100644 };
            return Ok(attrs(id, data.len(), 1, mode));
        }
        if let Some((name, data)) = disk.staged.as_ref().filter(|(name, _)| *name == path) {
            assert!(name.contains(".nexterm-upload-"));
            let time = if disk.replace_temp && data == &[8; 4] {
                2
            } else {
                1
            };
            return Ok(attrs(id, data.len(), time, 0o100600));
        }
        if let Some((_, data)) = disk.backup.as_ref().filter(|(name, _)| *name == path) {
            let mode = if disk.replace_backup && data == &[7] {
                0o120644
            } else {
                0o100644
            };
            return Ok(attrs(id, data.len(), 1, mode));
        }
        Err(StatusCode::NoSuchFile)
    }

    async fn fstat(
        &mut self,
        id: u32,
        handle: russh_sftp::protocol::SftpHandle,
    ) -> Result<Attrs, StatusCode> {
        assert_eq!(handle.as_bytes(), b"file");
        let disk = self.disk.lock().unwrap();
        let (_, data) = disk.staged.as_ref().unwrap();
        Ok(attrs(id, data.len(), 1, 0o100600))
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        assert_eq!(path.rsplit_once('/').unwrap().0, "/other/../target");
        assert_ne!(path, PATH);
        assert_eq!(
            flags.bits(),
            (OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE).bits()
        );
        let mut disk = self.disk.lock().unwrap();
        assert!(disk.staged.replace((path, Vec::new())).is_none());
        disk.actions.push("open");
        Ok(Handle {
            id,
            handle: "file".into(),
        })
    }

    async fn write(
        &mut self,
        _: u32,
        handle: russh_sftp::protocol::SftpHandle,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        assert_eq!(handle.as_bytes(), b"file");
        let mut disk = self.disk.lock().unwrap();
        let staged = &mut disk.staged.as_mut().unwrap().1;
        assert_eq!(offset, staged.len() as u64);
        staged.extend(bytes);
        disk.actions.push("write");
        Err(StatusCode::Ok)
    }

    async fn close(
        &mut self,
        _: u32,
        handle: russh_sftp::protocol::SftpHandle,
    ) -> Result<Status, StatusCode> {
        assert_eq!(handle.as_bytes(), b"file");
        let mut disk = self.disk.lock().unwrap();
        disk.actions.push("close");
        if disk.fail_at.contains(&"close") {
            return Err(StatusCode::PermissionDenied);
        }
        if disk.race && !self.extensions {
            disk.target = Some(vec![9]);
        }
        if disk.replace_temp {
            disk.staged.as_mut().unwrap().1 = vec![8; 4];
        }
        Err(StatusCode::Ok)
    }

    async fn rename(&mut self, _: u32, from: String, to: String) -> Result<Status, StatusCode> {
        assert!(!self.extensions);
        if from == PATH {
            let pause = {
                let mut disk = self.disk.lock().unwrap();
                assert_eq!(to.rsplit_once('/').unwrap().0, "/other/../target");
                disk.actions.push("backup");
                if disk.fail_at.contains(&"backup") {
                    return Err(StatusCode::PermissionDenied);
                }
                disk.backup_path = Some(to.clone());
                disk.backup = Some((to, disk.target.take().unwrap()));
                disk.backup_pause.clone()
            };
            if let Some((moved, release)) = pause {
                moved.notify_one();
                release.notified().await;
            }
            return Err(StatusCode::Ok);
        }
        let mut disk = self.disk.lock().unwrap();
        assert_eq!(to, PATH);
        if disk.backup.as_ref().is_some_and(|(path, _)| *path == from) {
            disk.actions.push("restore");
            if disk.occupy_on_restore {
                disk.target = Some(vec![7]);
            }
            if disk.fail_at.contains(&"restore") || (disk.no_replace && disk.target.is_some()) {
                return Err(StatusCode::PermissionDenied);
            }
            disk.target = Some(disk.backup.take().unwrap().1);
            return Err(StatusCode::Ok);
        }
        disk.actions.push("rename");
        if disk.fail_at.contains(&"rename") {
            return Err(StatusCode::PermissionDenied);
        }
        let (stage, data) = disk.staged.take().unwrap();
        assert_eq!(stage, from);
        assert!(disk.target.replace(data).is_none());
        if disk.replace_backup {
            disk.backup.as_mut().unwrap().1 = vec![7];
        }
        Err(if disk.lose_result {
            StatusCode::ConnectionLost
        } else {
            StatusCode::Ok
        })
    }

    async fn extended(
        &mut self,
        _: u32,
        ext: String,
        mut data: Vec<u8>,
    ) -> Result<Packet, StatusCode> {
        assert!(self.extensions);
        let mut disk = self.disk.lock().unwrap();
        // The extension body is exactly two consecutive SFTP strings.
        let mut path = || {
            let len = u32::from_be_bytes(data.drain(..4).collect::<Vec<_>>().try_into().unwrap())
                as usize;
            String::from_utf8(data.drain(..len).collect()).unwrap()
        };
        let from = path();
        assert_eq!(path(), PATH);
        assert!(data.is_empty());
        assert_eq!(disk.staged.as_ref().unwrap().0, from);
        match ext.as_str() {
            HARDLINK => {
                disk.actions.push("hardlink");
                if disk.race {
                    disk.target = Some(vec![9]);
                }
                if disk.target.is_some() {
                    return Err(StatusCode::Failure);
                }
                disk.target = Some(disk.staged.as_ref().unwrap().1.clone());
            }
            POSIX => {
                disk.actions.push("posix-rename");
                disk.target = Some(disk.staged.take().unwrap().1);
            }
            _ => panic!("unexpected extension"),
        }
        Err(if disk.lose_result {
            StatusCode::ConnectionLost
        } else {
            StatusCode::Ok
        })
    }

    async fn remove(&mut self, _: u32, path: String) -> Result<Status, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        if path == PATH {
            assert!(!self.extensions);
            assert!(disk.target.take().is_some());
            disk.actions.push("remove target");
        } else if disk.backup.as_ref().is_some_and(|(name, _)| *name == path) {
            disk.actions.push("remove backup");
            if disk.fail_at.contains(&"remove backup") {
                return Err(StatusCode::PermissionDenied);
            }
            disk.backup.take();
        } else {
            if disk.staged.is_none() {
                return Err(StatusCode::NoSuchFile);
            }
            assert_eq!(disk.staged.as_ref().unwrap().0, path);
            if disk.deny_cleanup {
                return Err(StatusCode::PermissionDenied);
            }
            disk.staged.take();
            disk.actions.push("cleanup");
            let _ = self.cleaned.send(());
        }
        Err(StatusCode::Ok)
    }
}

async fn setup(
    env: Option<Environment>,
    extensions: bool,
) -> (
    Desktop,
    Device,
    Uuid,
    UnixStream,
    Arc<StdMutex<Disk>>,
    mpsc::UnboundedReceiver<()>,
) {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let (session, _, _) = fixture(&desktop, env, false).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (cleaned, cleanups) = mpsc::unbounded_channel();
    let disk = Arc::new(StdMutex::new(Disk::default()));
    let server_disk = disk.clone();
    tokio::spawn(async move {
        while let Some(stream) = rx.recv().await {
            russh_sftp::server::run(
                stream,
                Server {
                    disk: server_disk.clone(),
                    extensions,
                    cleaned: cleaned.clone(),
                },
            )
            .await;
        }
    });
    let gate = desktop.app.remote.gate().await.unwrap();
    *gate.policy.upload_fixture.lock().unwrap() = Some((session, tx));
    let phone = authenticate(&desktop, &device).await;
    (desktop, device, session, phone, disk, cleanups)
}

async fn alias(phone: &mut UnixStream) -> Value {
    send(
        phone,
        json!({"type":"request","rid":"scope","op":"sessions.list"}),
    )
    .await;
    let reply = read_control(phone).await;
    let session = &reply["result"]["sessions"][0];
    assert_eq!(session["sftpWrite"], true);
    assert_eq!(session["sftpRead"], true);
    session["id"].clone()
}

async fn upload(phone: &mut UnixStream, rid: &str, alias: &Value, size: u64, overwrite: bool) {
    send(
        phone,
        json!({"type":"request","rid":rid,"op":"sftp.upload","params":{
            "session":alias,"path":PATH,"size":size,"overwrite":overwrite
        }}),
    )
    .await;
}

async fn opened(phone: &mut UnixStream, rid: &str, size: u64) -> u32 {
    let reply = read_control(phone).await;
    let id = reply["result"]["channel"]
        .as_u64()
        .unwrap_or_else(|| panic!("no upload channel: {reply}")) as u32;
    assert_eq!(
        reply,
        json!({"type":"response","rid":rid,"result":{"channel":id,"size":size}})
    );
    if size > 0 {
        assert_eq!(
            read_control(phone).await,
            json!({"type":"credit","channel":id,"bytes":size.min(32768)})
        );
    }
    id
}

async fn chunk(phone: &mut UnixStream, id: u32, seq: u64, bytes: &[u8], total: u64) {
    phone.write_all(&binary(id, seq, bytes)).await.unwrap();
    assert_eq!(
        read_control(phone).await,
        json!({"type":"progress","channel":id,"bytes":total})
    );
}

#[tokio::test]
async fn n6_publish_tracks_capabilities_conflicts_and_lost_result() {
    for extensions in [false, true] {
        let (desktop, device, _, mut phone, disk, _) =
            setup(Some(Environment::Staging), extensions).await;
        let a = alias(&mut phone).await;
        for (rid, race, lose, cleanup_failure) in [
            ("ok", false, false, false),
            ("race", true, false, false),
            ("lost", false, true, false),
            ("warning", false, false, extensions),
        ] {
            *disk.lock().unwrap() = Disk {
                race,
                lose_result: lose,
                deny_cleanup: cleanup_failure,
                ..Disk::default()
            };
            upload(&mut phone, rid, &a, 4, false).await;
            let id = opened(&mut phone, rid, 4).await;
            chunk(&mut phone, id, 1, &DATA[..2], 2).await;
            assert!(disk.lock().unwrap().target.is_none());
            chunk(&mut phone, id, 2, &DATA[2..], 4).await;
            let mut expected = if race || lose {
                json!({"type":"closed","channel":id,"code":if race { "EXISTS" } else { "OUTCOME_UNKNOWN" }})
            } else {
                json!({"type":"closed","channel":id,"bytes":4,"finalSequence":2})
            };
            if cleanup_failure {
                expected["warning"] = json!("TEMP_CLEANUP_FAILED");
            }
            assert_eq!(read_control(&mut phone).await, expected);
            let existing = if race { vec![9] } else { DATA.to_vec() };
            assert_eq!(disk.lock().unwrap().target.as_ref(), Some(&existing));
            assert_eq!(disk.lock().unwrap().staged.is_some(), cleanup_failure);
            let actions = disk.lock().unwrap().actions.clone();
            upload(&mut phone, &format!("exists-{rid}"), &a, 4, false).await;
            terminal_error(&mut phone, &format!("exists-{rid}"), "EXISTS").await;
            let snapshot = disk.lock().unwrap();
            assert_eq!(snapshot.target.as_ref(), Some(&existing));
            assert_eq!(snapshot.actions, actions);
        }
        desktop
            .assert_audit(
                "sftp.upload",
                device.id,
                a,
                &[
                    "ok",
                    "EXISTS",
                    "EXISTS",
                    "EXISTS",
                    "OUTCOME_UNKNOWN",
                    "EXISTS",
                    if extensions { "cleanup_warning" } else { "ok" },
                    "EXISTS",
                ],
            )
            .await;
    }
}

#[tokio::test]
async fn n9_protected_uploads_publish_without_desktop_interaction() {
    for (env, extensions) in [(Some(Environment::Production), true), (None, false)] {
        let (desktop, _, _, mut phone, disk, _) = setup(env, extensions).await;
        lock_vault_at(&desktop.app).await;
        let a = alias(&mut phone).await;
        upload(&mut phone, "upload", &a, 4, false).await;
        let channel = opened(&mut phone, "upload", 4).await;
        chunk(&mut phone, channel, 1, DATA, 4).await;
        assert_eq!(
            read_control(&mut phone).await,
            json!({"type":"closed","channel":channel,"bytes":4,"finalSequence":1})
        );
        let snapshot = disk.lock().unwrap();
        assert_eq!(snapshot.target.as_deref(), Some(DATA));
        assert!(snapshot.staged.is_none());
    }
}

#[tokio::test]
async fn n9_overwrite_requires_explicit_true_but_no_desktop_interaction() {
    for (env, extensions) in [
        (Some(Environment::Production), true),
        (None, false),
        (Some(Environment::Staging), true),
        (Some(Environment::Development), false),
    ] {
        let (desktop, _, _, mut phone, disk, _) = setup(env, extensions).await;
        lock_vault_at(&desktop.app).await;
        let a = alias(&mut phone).await;
        disk.lock().unwrap().target = Some(vec![9]);
        upload(&mut phone, "replace", &a, 4, true).await;
        let channel = opened(&mut phone, "replace", 4).await;
        chunk(&mut phone, channel, 1, DATA, 4).await;
        assert_eq!(
            read_control(&mut phone).await,
            json!({"type":"closed","channel":channel,"bytes":4,"finalSequence":1})
        );
        let taken = disk.lock().unwrap().actions.clone();
        assert_eq!(&taken[..3], &["open", "write", "close"]);
        assert_eq!(
            &taken[3..],
            if extensions {
                &["posix-rename"][..]
            } else {
                &["backup", "rename", "remove backup"][..]
            }
        );

        for (rid, overwrite, code) in [
            ("omitted", None, "EXISTS"),
            ("false", Some(json!(false)), "EXISTS"),
            ("string", Some(json!("true")), "INVALID_PARAMS"),
        ] {
            let mut params = json!({"session":a,"path":PATH,"size":0});
            if let Some(value) = overwrite {
                params["overwrite"] = value;
            }
            send(
                &mut phone,
                json!({"type":"request","rid":rid,"op":"sftp.upload","params":params}),
            )
            .await;
            terminal_error(&mut phone, rid, code).await;
            let snapshot = disk.lock().unwrap();
            assert_eq!(snapshot.target.as_deref(), Some(DATA));
            assert!(snapshot.staged.is_none());
            assert_eq!(snapshot.actions, taken);
        }
    }
}

#[tokio::test]
async fn n6_fallback_overwrite_preserves_original_and_reports_recovery_path() {
    let (_desktop, _, _, mut phone, disk, _) = setup(None, false).await;
    let a = alias(&mut phone).await;
    for (case, (fail_at, tail, target, keeps_backup)) in [
        (&["close"][..], &["cleanup"][..], Some(&[9][..]), false),
        (
            &["backup"][..],
            &["backup", "cleanup"][..],
            Some(&[9][..]),
            false,
        ),
        (
            &["rename"][..],
            &["backup", "rename", "restore", "cleanup"][..],
            Some(&[9][..]),
            false,
        ),
        (
            &["rename", "restore"][..],
            &["backup", "rename", "restore", "cleanup"][..],
            None,
            true,
        ),
        (
            &["remove backup"][..],
            &["backup", "rename", "remove backup"][..],
            Some(DATA),
            true,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        *disk.lock().unwrap() = Disk {
            target: Some(vec![9]),
            fail_at,
            no_replace: true,
            ..Disk::default()
        };
        let rid = format!("replace-{case}");
        upload(&mut phone, &rid, &a, 4, true).await;
        let id = opened(&mut phone, &rid, 4).await;
        chunk(&mut phone, id, 1, DATA, 4).await;
        let reply = read_control(&mut phone).await;
        let disk = disk.lock().unwrap();
        assert_eq!(disk.target.as_deref(), target, "{fail_at:?}");
        assert!(disk.staged.is_none(), "{fail_at:?}");
        assert_eq!(disk.actions[..3], ["open", "write", "close"]);
        assert_eq!(&disk.actions[3..], tail, "{fail_at:?}");
        assert_eq!(disk.backup.is_some(), keeps_backup, "{fail_at:?}");
        if let Some((name, contents)) = &disk.backup {
            assert_eq!(Some(name), disk.backup_path.as_ref());
            assert_eq!(contents, &[9]);
        }
        let expected = if fail_at.contains(&"restore") {
            json!({"type":"closed","channel":id,"code":"OUTCOME_UNKNOWN","backupPath":disk.backup_path})
        } else if fail_at.contains(&"remove backup") {
            json!({"type":"closed","channel":id,"bytes":4,"finalSequence":1,"warning":"TEMP_CLEANUP_FAILED"})
        } else {
            json!({"type":"closed","channel":id,"code":"SFTP_FAILED"})
        };
        assert_eq!(reply, expected, "{fail_at:?}");
    }
}

#[tokio::test]
async fn n6_fallback_keeps_backup_without_guaranteed_no_replace_restore() {
    let (_desktop, _, _, mut phone, disk, _) = setup(None, false).await;
    let a = alias(&mut phone).await;
    *disk.lock().unwrap() = Disk {
        target: Some(vec![9]),
        fail_at: &["rename"],
        occupy_on_restore: true,
        ..Disk::default()
    };
    upload(&mut phone, "replace", &a, 4, true).await;
    let id = opened(&mut phone, "replace", 4).await;
    chunk(&mut phone, id, 1, DATA, 4).await;
    let reply = read_control(&mut phone).await;
    let disk = disk.lock().unwrap();
    assert_eq!(
        reply,
        json!({"type":"closed","channel":id,"code":"OUTCOME_UNKNOWN","backupPath":disk.backup_path})
    );
    let (path, contents) = disk.backup.as_ref().unwrap();
    assert_eq!(Some(path), disk.backup_path.as_ref());
    assert_eq!(contents, &[9]);
    assert!(disk.target.is_none() && disk.staged.is_none());
    assert_eq!(
        disk.actions,
        ["open", "write", "close", "backup", "rename", "cleanup"]
    );
}

#[tokio::test]
async fn n6_cancel_fallback_overwrite_keeps_original() {
    let (_desktop, _, _, mut phone, disk, _) = setup(None, false).await;
    let a = alias(&mut phone).await;
    let (moved, release) = Default::default();
    *disk.lock().unwrap() = Disk {
        target: Some(vec![9]),
        backup_pause: Some((Arc::clone(&moved), Arc::clone(&release))),
        no_replace: true,
        ..Disk::default()
    };
    upload(&mut phone, "replace", &a, 4, true).await;
    let id = opened(&mut phone, "replace", 4).await;
    chunk(&mut phone, id, 1, DATA, 4).await;
    timeout(Duration::from_secs(2), moved.notified())
        .await
        .unwrap();
    send(&mut phone, json!({"type":"cancel","channel":id})).await;
    send(&mut phone, json!({"type":"ping"})).await;
    assert_eq!(read_control(&mut phone).await, json!({"type":"pong"}));
    release.notify_one();
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"closed","channel":id,"code":"CANCELED"})
    );
    let snapshot = disk.lock().unwrap();
    assert_eq!(snapshot.target.as_deref(), Some(&[9][..]));
    assert!(snapshot.staged.is_none() && snapshot.backup.is_none());
    assert_eq!(
        snapshot.actions,
        ["open", "write", "close", "backup", "restore", "cleanup"]
    );
}

#[tokio::test]
async fn n6_lost_fallback_publish_ack_keeps_recovery_backup() {
    let (_desktop, _, _, mut phone, disk, _) = setup(None, false).await;
    let a = alias(&mut phone).await;
    *disk.lock().unwrap() = Disk {
        target: Some(vec![9]),
        lose_result: true,
        ..Disk::default()
    };
    upload(&mut phone, "replace", &a, 4, true).await;
    let id = opened(&mut phone, "replace", 4).await;
    chunk(&mut phone, id, 1, DATA, 4).await;
    let reply = read_control(&mut phone).await;
    let snapshot = disk.lock().unwrap();
    assert_eq!(snapshot.target.as_deref(), Some(DATA));
    assert!(snapshot.staged.is_none());
    let (backup, bytes) = snapshot.backup.as_ref().unwrap();
    assert_eq!(bytes, &[9]);
    assert_eq!(
        reply,
        json!({"type":"closed","channel":id,"code":"OUTCOME_UNKNOWN","backupPath":backup})
    );
    assert_eq!(
        snapshot.actions,
        ["open", "write", "close", "backup", "rename"]
    );
}

#[tokio::test]
async fn n6_overwrite_preserves_unverified_temp_and_backup_entries() {
    for (extensions, replace_temp, replace_backup) in [
        (false, true, false),
        (true, true, false),
        (false, false, true),
    ] {
        let (_desktop, _, _, mut phone, disk, _) = setup(None, extensions).await;
        let a = alias(&mut phone).await;
        *disk.lock().unwrap() = Disk {
            target: Some(vec![9]),
            replace_temp,
            replace_backup,
            ..Disk::default()
        };
        upload(&mut phone, "replace", &a, 4, true).await;
        let id = opened(&mut phone, "replace", 4).await;
        chunk(&mut phone, id, 1, DATA, 4).await;
        let reply = read_control(&mut phone).await;
        let snapshot = disk.lock().unwrap();
        let mut expected = json!({"type":"closed","channel":id,"code":"OUTCOME_UNKNOWN"});
        if !extensions {
            let (backup, bytes) = snapshot.backup.as_ref().unwrap();
            assert_eq!(bytes, if replace_backup { &[7] } else { &[9] });
            expected["backupPath"] = json!(backup);
        }
        assert_eq!(reply, expected);
        assert_eq!(
            snapshot.target.as_deref(),
            if extensions {
                Some(&[9][..])
            } else if replace_backup {
                Some(DATA)
            } else {
                None
            }
        );
        assert_eq!(
            snapshot.staged.as_ref().map(|(_, bytes)| bytes.as_slice()),
            replace_temp.then_some(&[8; 4][..])
        );
        assert_eq!(
            &snapshot.actions[3..],
            if extensions {
                &[][..]
            } else if replace_backup {
                &["backup", "rename"][..]
            } else {
                &["backup"][..]
            }
        );
    }
}

#[tokio::test]
async fn n6_session_loss_prevents_publishing_staged_overwrite() {
    let (desktop, _, session, mut phone, disk, mut cleanups) =
        setup(Some(Environment::Production), true).await;
    let a = alias(&mut phone).await;
    disk.lock().unwrap().target = Some(vec![9]);
    upload(&mut phone, "replace", &a, 4, true).await;
    let channel = opened(&mut phone, "replace", 4).await;
    chunk(&mut phone, channel, 1, &DATA[..2], 2).await;
    desktop.app.sessions.lock().await[&session]
        .cancel_token
        .cancel();
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"closed","channel":channel,"code":"SESSION_GONE"})
    );
    timeout(Duration::from_secs(2), cleanups.recv())
        .await
        .unwrap()
        .unwrap();
    let snapshot = disk.lock().unwrap();
    assert_eq!(snapshot.target, Some(vec![9]));
    assert!(snapshot.staged.is_none());
    assert_eq!(snapshot.actions, ["open", "write", "close", "cleanup"]);
}

#[tokio::test]
async fn n6_cancel_close_and_link_loss_clean_staged_upload() {
    let (_desktop, _, _, mut phone, disk, mut cleanups) =
        setup(Some(Environment::Staging), true).await;
    let a = alias(&mut phone).await;
    for rid in ["cancel", "close", "disconnect"] {
        let size = if rid == "cancel" { 32771 } else { 4 };
        upload(&mut phone, rid, &a, size, false).await;
        let id = opened(&mut phone, rid, size).await;
        chunk(&mut phone, id, 1, &DATA[..2], 2).await;
        if rid == "cancel" {
            assert_eq!(
                read_control(&mut phone).await,
                json!({"type":"credit","channel":id,"bytes":2})
            );
        }
        if rid == "disconnect" {
            drop(phone);
            timeout(Duration::from_secs(2), cleanups.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(disk.lock().unwrap().target.is_none());
            assert!(disk.lock().unwrap().staged.is_none());
            break;
        }
        send(&mut phone, json!({"type":rid,"channel":id})).await;
        assert_eq!(
            read_control(&mut phone).await,
            json!({"type":"closed","channel":id,"code":"CANCELED"})
        );
        timeout(Duration::from_secs(2), cleanups.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(disk.lock().unwrap().target.is_none());
        assert!(disk.lock().unwrap().staged.is_none());
    }
}

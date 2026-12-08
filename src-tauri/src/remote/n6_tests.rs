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
        }
        Ok(reply)
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        assert_eq!(path, PATH);
        let disk = self.disk.lock().unwrap();
        let size = disk.target.as_ref().ok_or(StatusCode::NoSuchFile)?.len();
        Ok(Attrs {
            id,
            attrs: FileAttributes {
                permissions: Some(0o100644),
                size: Some(size as u64),
                ..FileAttributes::empty()
            },
        })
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
        handle: String,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        assert_eq!(handle, "file");
        let mut disk = self.disk.lock().unwrap();
        let staged = &mut disk.staged.as_mut().unwrap().1;
        assert_eq!(offset, staged.len() as u64);
        staged.extend(bytes);
        disk.actions.push("write");
        Err(StatusCode::Ok)
    }

    async fn close(&mut self, _: u32, handle: String) -> Result<Status, StatusCode> {
        assert_eq!(handle, "file");
        let mut disk = self.disk.lock().unwrap();
        disk.actions.push("close");
        if disk.race && !self.extensions {
            disk.target = Some(vec![9]);
        }
        Err(StatusCode::Ok)
    }

    async fn rename(&mut self, _: u32, from: String, to: String) -> Result<Status, StatusCode> {
        assert!(!self.extensions);
        assert_eq!(to, PATH);
        let mut disk = self.disk.lock().unwrap();
        let (stage, data) = disk.staged.take().unwrap();
        assert_eq!(stage, from);
        assert!(disk.target.replace(data).is_none());
        disk.actions.push("rename");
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

async fn grant_write(desktop: &Desktop, device: &Device, id: Uuid, write: bool) {
    desktop
        .app
        .remote
        .share_session(
            &desktop.app.vault,
            &desktop.app.profiles.lock().await,
            device.id,
            id,
            Some((false, false, write)),
        )
        .await
        .unwrap();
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
    grant_write(&desktop, &device, session, true).await;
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
    assert!(session.get("sftpRead").is_none());
    session["id"].clone()
}

async fn upload(phone: &mut UnixStream, rid: &str, alias: &Value, size: u64, overwrite: bool) {
    send(
        phone,
        json!({"type":"request","rid":rid,"op":"sftp.upload","params":{
            "session":alias,"path":PATH,"size":size,"overwrite":overwrite,"approve":true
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
        let (_desktop, _, _, mut phone, disk, _) =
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
    }
}

async fn pending(desktop: &Desktop, rid: &str, overwrite: bool) -> Uuid {
    let row = timeout(Duration::from_secs(2), async {
        loop {
            let status = desktop.status().await;
            if !status["terminalApprovals"][0].is_null() {
                break status["terminalApprovals"][0].clone();
            }
            desktop.approval_changed.notified().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(row["requestId"], rid);
    assert_eq!(
        row["upload"],
        json!({"path":PATH,"size":"0","overwrite":overwrite})
    );
    Uuid::parse_str(row["id"].as_str().unwrap()).unwrap()
}

async fn decide(desktop: &Desktop, id: Uuid, allow: bool) -> Result<(), crate::error::AppError> {
    desktop
        .app
        .remote
        .decide_terminal(&desktop.app.vault, id, allow)
        .await
}

#[tokio::test]
async fn n6_approval_denial_single_use_and_share_revocation() {
    for (env, ext, overwrite) in [
        (Some(Environment::Development), false, true),
        (Some(Environment::Staging), true, true),
        (Some(Environment::Production), true, false),
        (None, false, false),
    ] {
        let (desktop, device, session, mut phone, disk, _) = setup(env, ext).await;
        let a = alias(&mut phone).await;
        let initial = overwrite.then(|| vec![9]);
        disk.lock().unwrap().target = initial.clone();
        upload(&mut phone, "deny", &a, 0, overwrite).await;
        let denied = pending(&desktop, "deny", overwrite).await;
        decide(&desktop, denied, false).await.unwrap();
        terminal_error(&mut phone, "deny", "APPROVAL_DENIED").await;
        assert_eq!(disk.lock().unwrap().target, initial);
        assert!(disk.lock().unwrap().actions.is_empty());
        upload(&mut phone, "allow", &a, 0, overwrite).await;
        let allowed = pending(&desktop, "allow", overwrite).await;
        assert!(decide(&desktop, denied, true).await.is_err());
        assert!(disk.lock().unwrap().actions.is_empty());
        decide(&desktop, allowed, true).await.unwrap();
        let id = opened(&mut phone, "allow", 0).await;
        assert_eq!(
            read_control(&mut phone).await,
            json!({"type":"closed","channel":id,"bytes":0,"finalSequence":0})
        );
        let actions = disk.lock().unwrap().actions.clone();
        assert_eq!(&actions[..2], &["open", "close"]);
        assert_eq!(
            &actions[2..],
            match (overwrite, ext) {
                (true, true) => &["posix-rename"][..],
                (true, false) => &["remove target", "rename"][..],
                (false, true) => &["hardlink", "cleanup"][..],
                (false, false) => &["rename"][..],
            }
        );
        assert_eq!(disk.lock().unwrap().target, Some(vec![]));
        upload(&mut phone, "stale", &a, 0, true).await;
        let stale = pending(&desktop, "stale", true).await;
        grant_write(&desktop, &device, session, false).await;
        assert!(decide(&desktop, stale, true).await.is_err());
        terminal_error(&mut phone, "stale", "SESSION_GONE").await;
        assert_eq!(disk.lock().unwrap().target, Some(vec![]));
        assert_eq!(disk.lock().unwrap().actions, actions);
    }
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

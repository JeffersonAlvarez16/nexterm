use super::{
    super::protocol_tests::{binary, read_wire},
    *,
};
use russh_sftp::{client::SftpSession, protocol::*, server::Handler};

const PATH: &str = "/other/../target/z";
const BYTES: [u8; 4] = [0, 255, 128, 1];

macro_rules! check {
    ($phone:expr, $($value:tt)+) => {
        assert_eq!(read_control($phone).await, json!($($value)+))
    };
}

struct Files {
    listed: bool,
    events: mpsc::UnboundedSender<&'static str>,
}

fn attrs(id: u32) -> Attrs {
    Attrs {
        id,
        attrs: FileAttributes {
            permissions: Some(0o100644),
            size: Some(4),
            mtime: Some(10),
            ..FileAttributes::empty()
        },
    }
}

impl Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        assert_eq!(path, "/target");
        self.listed = false;
        Ok(Handle {
            id,
            handle: "dir".into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, StatusCode> {
        assert_eq!(handle, "dir");
        if std::mem::replace(&mut self.listed, true) {
            return Err(StatusCode::Eof);
        }
        let files = ["z", "..", "a", "."].map(|name| File::new(name, attrs(id).attrs));
        Ok(Name {
            id,
            files: files.into(),
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        assert_eq!(path, PATH);
        Ok(attrs(id))
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        assert_eq!(path, PATH);
        assert_eq!(flags.bits(), OpenFlags::READ.bits());
        self.events.send("file open").unwrap();
        Ok(Handle {
            id,
            handle: "file".into(),
        })
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, StatusCode> {
        assert_eq!(handle, "file");
        Ok(attrs(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        assert_eq!(handle, "file");
        assert!(len >= 2);
        let bytes = BYTES
            .get(offset as usize..offset as usize + 2)
            .ok_or(StatusCode::Eof)?;
        Ok(Data {
            id,
            data: bytes.to_vec(),
        })
    }

    async fn close(&mut self, _: u32, handle: String) -> Result<Status, StatusCode> {
        if handle == "file" {
            let _ = self.events.send("file close");
        }
        Err(StatusCode::Ok)
    }
}

async fn files(
    desktop: &Desktop,
    env: Option<crate::profile::Environment>,
) -> (
    Uuid,
    Arc<SftpSession>,
    mpsc::UnboundedReceiver<&'static str>,
) {
    let (id, _, _) = fixture(desktop, env, false).await;
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (events, rx) = mpsc::unbounded_channel();
    russh_sftp::server::run(
        server,
        Files {
            listed: false,
            events,
        },
    )
    .await;
    let sftp = Arc::new(SftpSession::new(client).await.unwrap());
    let mut sessions = desktop.app.sessions.lock().await;
    sessions.get_mut(&id).unwrap().sftp = Some(crate::state::SftpSessionHandle {
        session: sftp.clone(),
        active_transfers: Default::default(),
    });
    (id, sftp, rx)
}

async fn grant_files(desktop: &Desktop, device: &Device, session: Uuid) {
    let profiles = desktop.app.profiles.lock().await;
    desktop
        .app
        .remote
        .share_session(
            &desktop.app.vault,
            &profiles,
            device.id,
            session,
            Some((false, true, false)),
        )
        .await
        .unwrap();
}

macro_rules! request {
    ($phone:expr, $rid:expr, $op:expr, $($params:tt)+) => {
        send($phone, json!({"type":"request","rid":$rid,"op":$op,"params":$($params)+})).await
    };
}

#[tokio::test]
async fn n5_metadata_pages_access_and_validation() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let (session, sftp, mut events) = files(&desktop, None).await;
    let mut phone = authenticate(&desktop, &device).await;
    grant(&desktop, &device, session, Some(false)).await;
    let alias = terminal_alias(&mut phone).await;
    request!(&mut phone,"scope","sftp.stat",{"session":alias,"path":PATH});
    terminal_error(&mut phone, "scope", "FORBIDDEN").await;
    grant_files(&desktop, &device, session).await;
    request!(&mut phone, "files-alias", "sessions.list", {});
    let reply = read_control(&mut phone).await;
    assert_eq!(reply["result"]["sessions"][0]["sftpRead"], true);
    let alias = &reply["result"]["sessions"][0]["id"];
    assert!(reply["result"]["sessions"][0].get("sftpWrite").is_none());
    request!(&mut phone,"read-only","sftp.upload",{"session":alias,"path":PATH,"size":4});
    terminal_error(&mut phone, "read-only", "FORBIDDEN").await;
    for (rid, path, limit) in [
        ("relative", "foo", 1),
        ("nul", "/a\0", 1),
        ("limit", "/target", 33),
        ("long", &format!("/{}", "x".repeat(4096)), 1),
    ] {
        request!(&mut phone,rid,"sftp.list",{"session":alias,"path":path,"limit":limit});
        terminal_error(&mut phone, rid, "INVALID_PARAMS").await;
    }
    for (rid, after, name, next) in [
        ("page1", None, "a", Some("a")),
        ("page2", Some("a"), "z", None),
    ] {
        request!(&mut phone,rid,"sftp.list",{"session":alias,"path":"/target","limit":1,"after":after});
        check!(&mut phone,{"type":"response","rid":rid,"result":{"entries":[{"name":name,"kind":"file","size":4,"modified":10}],"next":next}});
    }
    request!(&mut phone,"stat","sftp.stat",{"session":alias,"path":PATH});
    check!(&mut phone,{"type":"response","rid":"stat","result":{"kind":"file","size":4,"modified":10}});
    assert!(events.try_recv().is_err());
    // Desktop keeps its existing paths and Unix metadata, not the phone projection.
    let entry = crate::ssh::sftp::stat(&sftp, PATH).await.unwrap();
    assert_eq!(entry.path, PATH);
    assert_eq!(entry.permissions, 0o100644);
}

async fn opened_download(phone: &mut UnixStream, rid: &str) -> u32 {
    let reply = read_control(phone).await;
    let channel = reply["result"]["channel"]
        .as_u64()
        .expect("download channel") as u32;
    assert_eq!(
        reply,
        json!({"type":"response","rid":rid,"result":{"channel":channel,"size":4}})
    );
    channel
}

async fn check_alive(phone: &mut UnixStream) {
    send(phone, json!({"type":"ping"})).await;
    check!(phone,{"type":"pong"});
}

#[tokio::test]
async fn n5_credit_progress_cancel_and_disconnect() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let (session, sftp, mut events) =
        files(&desktop, Some(crate::profile::Environment::Staging)).await;
    grant_files(&desktop, &device, session).await;
    let mut phone = authenticate(&desktop, &device).await;
    let alias = terminal_alias(&mut phone).await;
    for rid in ["success", "cancel", "disconnect"] {
        request!(&mut phone,rid,"sftp.download",{"session":alias,"path":PATH});
        let id = opened_download(&mut phone, rid).await;
        event(&mut events, "file open").await;
        match rid {
            "success" => {
                for (idx, part) in BYTES.as_chunks::<2>().0.iter().enumerate() {
                    let seq = idx as u64 + 1;
                    send(&mut phone, json!({"type":"credit","channel":id,"bytes":1})).await;
                    check_alive(&mut phone).await;
                    send(&mut phone, json!({"type":"credit","channel":id,"bytes":1})).await;
                    assert_eq!(
                        read_wire(&mut phone).await,
                        (2, binary(id, seq, part)[5..].to_vec())
                    );
                    check!(&mut phone,{"type":"progress","channel":id,"bytes":seq * 2});
                }
                check!(&mut phone,{"type":"closed","channel":id,"finalSequence":2,"bytes":4});
            }
            "cancel" => {
                send(&mut phone, json!({"type":"cancel","channel":id})).await;
                check!(&mut phone,{"type":"closed","channel":id,"code":"CANCELED"});
            }
            _ => {
                let sessions = timeout(Duration::from_secs(1), desktop.app.sessions.lock())
                    .await
                    .unwrap();
                sessions[&session].cancel_token.cancel();
                check!(&mut phone,{"type":"closed","channel":id,"code":"SESSION_GONE"});
            }
        }
        event(&mut events, "file close").await;
        check_alive(&mut phone).await;
        if rid == "cancel" {
            assert!(crate::ssh::sftp::stat(&sftp, PATH).await.is_ok());
        }
    }
}

#[tokio::test]
async fn n5_protected_download_approval_is_single_use() {
    for env in [Some(crate::profile::Environment::Production), None] {
        let desktop = Desktop::new().await;
        let device = desktop.pair().await;
        let (session, _, mut events) = files(&desktop, env).await;
        grant_files(&desktop, &device, session).await;
        let mut phone = authenticate(&desktop, &device).await;
        let alias = terminal_alias(&mut phone).await;
        let mut previous = None;
        for (rid, approve) in [("allowed", true), ("denied", false)] {
            request!(&mut phone,rid,"sftp.download",{"session":alias,"path":PATH,"approve":true});
            check_alive(&mut phone).await;
            let pending = timeout(Duration::from_secs(2), async {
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
            assert_eq!(pending["downloadPath"], PATH);
            assert_eq!(pending["requestId"], rid);
            assert!(events.try_recv().is_err());
            let id = Uuid::parse_str(pending["id"].as_str().unwrap()).unwrap();
            let decide = |id, approve| {
                desktop
                    .app
                    .remote
                    .decide_terminal(&desktop.app.vault, id, approve)
            };
            if let Some(old) = previous {
                assert!(decide(old, true).await.is_err());
            }
            decide(id, approve).await.unwrap();
            previous = Some(id);
            if approve {
                let channel = opened_download(&mut phone, rid).await;
                event(&mut events, "file open").await;
                send(&mut phone, json!({"type":"cancel","channel":channel})).await;
                check!(&mut phone,{"type":"closed","channel":channel,"code":"CANCELED"});
                event(&mut events, "file close").await;
            } else {
                terminal_error(&mut phone, rid, "APPROVAL_DENIED").await;
                assert!(events.try_recv().is_err());
            }
        }
    }
}

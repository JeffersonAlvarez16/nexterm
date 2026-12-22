use std::os::unix::fs::PermissionsExt;

use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::mpsc,
    time::timeout,
};

use super::{registry::Keys, *};
use crate::{
    profile::Environment,
    state::{test_connected_session, AppState},
};

#[derive(Default)]
struct MemoryKeys(Mutex<HashMap<Uuid, Key>>);

impl registry::Keys for MemoryKeys {
    fn put(&self, id: Uuid, key: &Key) -> io::Result<()> {
        self.0.lock().unwrap().insert(id, Key(key.0));
        Ok(())
    }

    fn get(&self, id: Uuid) -> io::Result<Key> {
        self.0
            .lock()
            .unwrap()
            .get(&id)
            .map(|key| Key(key.0))
            .ok_or_else(unknown_agent)
    }

    fn delete(&self, id: Uuid) -> io::Result<()> {
        self.0.lock().unwrap().remove(&id);
        Ok(())
    }
}

struct Desktop {
    _temp: tempfile::TempDir,
    data: PathBuf,
    app: AppState,
    keys: Arc<MemoryKeys>,
    service: Arc<Service>,
    approvals: mpsc::UnboundedReceiver<ApprovalView>,
}

impl Desktop {
    fn new() -> Self {
        let _temp = tempfile::Builder::new()
            .prefix("a")
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let data = _temp.path().to_owned();
        let app = AppState::default();
        let keys = Arc::new(MemoryKeys::default());
        let (send, approvals) = mpsc::unbounded_channel();
        let mut service = Service::new(&data, &app, keys.clone(), move |event| {
            send.send(event).is_ok()
        })
        .unwrap();
        Arc::get_mut(&mut service).unwrap().approval_ttl = Duration::from_millis(500);
        Self {
            _temp,
            data,
            app,
            keys,
            service,
            approvals,
        }
    }

    fn path(&self) -> PathBuf {
        self.data.join("remote/agent.sock")
    }

    async fn create(&self, hosts: Vec<Uuid>, rules: Vec<Rule>) -> Enrollment {
        self.service
            .create("Tester".into(), hosts, rules)
            .await
            .unwrap()
    }

    async fn host(
        &self,
        environment: Environment,
    ) -> (Uuid, mpsc::UnboundedReceiver<&'static str>) {
        let (ssh, events, _) = crate::remote::n3_tests::make_test_ssh(false, false).await;
        let local = Uuid::new_v4();
        let mut session = test_connected_session(local);
        session.profile.id = Uuid::new_v4();
        session.profile.name = "Fixture".into();
        session.profile.environment = Some(environment);
        let profile = session.profile.id;
        self.app.profiles.lock().await.push(session.profile.clone());
        self.app.sessions.lock().await.insert(local, session);
        self.service.fixtures.lock().unwrap().insert(local, ssh);
        (profile, events)
    }

    async fn auth(&self, enrollment: &Enrollment, key: [u8; 32]) -> (UnixStream, Value) {
        let mut stream = UnixStream::connect(self.path()).await.unwrap();
        let client_nonce = [11; 32];
        let id = enrollment.agent_id;
        send(&mut stream, json!({"type":"auth.start","version":1,"agent_id":id,"client_nonce":encode(client_nonce)})).await;
        let challenge = recv(&mut stream).await;
        if challenge["type"] == "error" {
            return (stream, challenge);
        }
        assert_eq!(challenge["type"], "auth.challenge");
        let mut transcript = 1u32.to_be_bytes().to_vec();
        for field in ["instance_id", "epoch"] {
            transcript.extend(
                Uuid::parse_str(challenge[field].as_str().unwrap())
                    .unwrap()
                    .as_bytes(),
            );
        }
        transcript.extend(id.as_bytes());
        transcript.extend(client_nonce);
        transcript.extend(
            super::super::pair_crypto::decode(challenge["server_nonce"].as_str().unwrap()).unwrap(),
        );
        let tag = |role: &[u8]| {
            let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
            mac.update(role);
            mac.update(&transcript);
            encode(mac.finalize().into_bytes())
        };
        send(
            &mut stream,
            json!({"type":"auth.proof","proof":tag(b"nexterm-v1/agent/client\0")}),
        )
        .await;
        let result = recv(&mut stream).await;
        if result["type"] == "auth.ok" {
            assert_eq!(
                result,
                json!({"type":"auth.ok","proof":tag(b"nexterm-v1/agent/server\0")})
            );
        }
        (stream, result)
    }

    async fn connect(&self, enrollment: &Enrollment) -> UnixStream {
        let key =
            super::super::pair_crypto::decode(enrollment.credential.rsplit('.').next().unwrap())
                .unwrap();
        let (stream, response) = self.auth(enrollment, key).await;
        assert_eq!(response["type"], "auth.ok");
        stream
    }
}

async fn send(stream: &mut UnixStream, value: Value) {
    socket::write_frame(stream, value).await.unwrap();
}
async fn recv(stream: &mut UnixStream) -> Value {
    timeout(
        Duration::from_secs(5),
        socket::read_frame(stream, 7 * 1024 * 1024),
    )
    .await
    .unwrap()
    .unwrap()
}
/// The peer closed the link. Linux reports ECONNRESET instead of a clean EOF
/// when the server closes while unread client bytes are still queued, so both
/// outcomes mean "closed".
async fn eof(stream: &mut UnixStream) {
    match timeout(Duration::from_secs(3), stream.read(&mut [0]))
        .await
        .expect("link was not closed in time")
    {
        Ok(read) => assert_eq!(read, 0, "expected EOF"),
        Err(error) => assert_eq!(
            error.kind(),
            std::io::ErrorKind::ConnectionReset,
            "unexpected error while waiting for EOF: {error}"
        ),
    }
}

#[tokio::test]
async fn agent_access_listens_only_when_enabled_on_a_separate_socket() {
    let desktop = Desktop::new();
    let path = desktop.path();
    assert!(UnixStream::connect(&path).await.is_err());
    desktop.service.set_enabled(true).await.unwrap();
    assert!(UnixStream::connect(&path).await.is_ok());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!desktop.data.join("remote/control.sock").exists());
    desktop.service.shutdown().await;
    let restored =
        Service::new(&desktop.data, &desktop.app, desktop.keys.clone(), |_| false).unwrap();
    restored.restore().await.unwrap();
    assert!(UnixStream::connect(&path).await.is_ok());
    restored.set_enabled(false).await.unwrap();
    assert!(UnixStream::connect(&path).await.is_err());
    assert!(
        !Registry::load(&desktop.data.join("agents.json"))
            .unwrap()
            .enabled
    );
}

#[tokio::test]
async fn agent_disable_closes_links_and_preserves_metadata() {
    let desktop = Desktop::new();
    let enrollment = desktop
        .create(vec![Uuid::new_v4()], vec![Rule::Exact("status".into())])
        .await;
    let original = serde_json::to_value(desktop.service.list()).unwrap();
    desktop.service.set_enabled(true).await.unwrap();
    let mut first = desktop.connect(&enrollment).await;
    let mut second = desktop.connect(&enrollment).await;

    desktop.service.set_enabled(false).await.unwrap();
    eof(&mut first).await;
    eof(&mut second).await;
    assert!(UnixStream::connect(desktop.path()).await.is_err());
    let listed = serde_json::to_value(desktop.service.list()).unwrap();
    assert_eq!(listed, original);
    assert!(!listed.to_string().contains(&enrollment.credential));
    let restored =
        Service::new(&desktop.data, &desktop.app, desktop.keys.clone(), |_| false).unwrap();
    assert_eq!(serde_json::to_value(restored.list()).unwrap(), listed);
    restored.restore().await.unwrap();
    assert!(UnixStream::connect(desktop.path()).await.is_err());

    desktop.service.set_enabled(true).await.unwrap();
    let mut link = desktop.connect(&enrollment).await;
    send(
        &mut link,
        json!({"type":"request","op":"list_hosts","rid":"restored"}),
    )
    .await;
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"restored","result":{"hosts":[]}})
    );
    assert_eq!(desktop.service.list().agents.len(), 1);
}

#[tokio::test]
async fn agent_requests_revalidate_registry_without_lease_cancellation() {
    for change in ["remove", "disable_agent", "disable_access", "kill"] {
        let desktop = Desktop::new();
        let enrollment = desktop.create(vec![], vec![]).await;
        desktop.service.set_enabled(true).await.unwrap();
        let mut link = desktop.connect(&enrollment).await;
        // Inject stale leases without exercising the independent cancellation path.
        {
            let mut state = desktop.service.state.lock().unwrap();
            match change {
                "remove" => state.registry.agents.clear(),
                "disable_agent" => state.registry.agents[0].enabled = false,
                "disable_access" => state.registry.enabled = false,
                "kill" => state.registry.kill_switch = true,
                _ => unreachable!(),
            }
        }
        let before = serde_json::to_value(desktop.service.list()).unwrap();
        send(
            &mut link,
            json!({"type":"request","op":"list_hosts","rid":change}),
        )
        .await;
        assert_eq!(
            recv(&mut link).await,
            json!({"type":"response","rid":change,"error":"UNAUTHENTICATED"}),
            "{change}"
        );
        let rows = desktop.service.audit.read_recent(10, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].decision, crate::agent::audit::Decision::Denied);
        assert_eq!(
            rows[0].result.as_ref().unwrap().outcome.as_deref(),
            Some("UNAUTHENTICATED")
        );
        assert_eq!(
            serde_json::to_value(desktop.service.list()).unwrap(),
            before
        );
    }
}

#[tokio::test]
async fn agent_audits_protocol_rejections_without_logging_wire_fields() {
    let desktop = Desktop::new();
    let enrollment = desktop.create(vec![], vec![]).await;
    let other = desktop.create(vec![], vec![]).await;
    desktop.service.set_enabled(true).await.unwrap();
    let mut link = desktop.connect(&enrollment).await;
    let before = serde_json::to_value(desktop.service.list()).unwrap();
    let wire_secret = "opaque-wire-marker";

    send(
        &mut link,
        json!({"type":"request","op":wire_secret,"rid":"unknown","command":wire_secret}),
    )
    .await;
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"unknown","error":"INVALID_REQUEST"})
    );
    send(
        &mut link,
        json!({"type":"request","op":"run_command","rid":"invalid","alias":Uuid::new_v4(),
               "command":wire_secret,"timeout_secs":0}),
    )
    .await;
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"invalid","error":"INVALID_REQUEST"})
    );
    let body = format!("{{\"op\":\"{wire_secret}\"");
    link.write_u32((1 + body.len()) as u32).await.unwrap();
    link.write_u8(1).await.unwrap();
    link.write_all(body.as_bytes()).await.unwrap();
    eof(&mut link).await;

    let mut missing_rid = desktop.connect(&enrollment).await;
    send(
        &mut missing_rid,
        json!({"type":"request","op":"list_hosts","rid":""}),
    )
    .await;
    eof(&mut missing_rid).await;

    let mut oversized = desktop.connect(&enrollment).await;
    oversized.write_u32(16 * 1024 + 2).await.unwrap();
    eof(&mut oversized).await;
    let mut pre_auth_oversized = UnixStream::connect(desktop.path()).await.unwrap();
    pre_auth_oversized.write_u32(16 * 1024 + 2).await.unwrap();
    assert_eq!(
        recv(&mut pre_auth_oversized).await,
        json!({"type":"error","error":"UNAUTHENTICATED"})
    );
    eof(&mut pre_auth_oversized).await;

    let (mut wrong, failure) = desktop.auth(&other, [0; 32]).await;
    assert_eq!(failure, json!({"type":"error","error":"UNAUTHENTICATED"}));
    eof(&mut wrong).await;

    let rows = desktop.service.audit.read_recent(20, None).unwrap();
    assert_eq!(rows.len(), 7);
    for (index, (kind, outcome)) in [
        ("auth_failure", "UNAUTHENTICATED"),
        ("oversized_frame", "UNAUTHENTICATED"),
        ("oversized_frame", "INVALID_REQUEST"),
        ("malformed_request", "INVALID_REQUEST"),
        ("malformed_request", "INVALID_REQUEST"),
        ("malformed_request", "INVALID_REQUEST"),
        ("unknown_operation", "INVALID_REQUEST"),
    ]
    .into_iter()
    .enumerate()
    {
        let row = serde_json::to_value(&rows[index]).unwrap();
        assert_eq!(row["request_kind"], kind);
        assert_eq!(row["decision"], "rejected");
        assert_eq!(row["approver"], "none");
        assert_eq!(row["result"]["outcome"], outcome);
        assert_eq!(row["result"]["stdout_bytes"], 0);
        assert_eq!(row["result"]["stderr_bytes"], 0);
        for field in [
            "profile_id",
            "host_label",
            "command_or_path",
            "output_excerpt",
        ] {
            assert!(row[field].is_null(), "{field}: {row}");
        }
        if index < 2 {
            assert_eq!(row["agent_id"], "");
            assert_eq!(row["agent_name"], "");
        } else {
            assert_eq!(row["agent_id"], enrollment.agent_id.to_string());
            assert_eq!(row["agent_name"], "Tester");
        }
        assert!(!row.to_string().contains(wire_secret));
    }
    assert_eq!(
        serde_json::to_value(desktop.service.list()).unwrap(),
        before
    );
    let recent = desktop
        .service
        .audit_recent(2, Some(enrollment.agent_id))
        .await
        .unwrap();
    assert_eq!(recent, rows[2..4]);
    assert!(desktop
        .service
        .audit_recent(0, None)
        .await
        .unwrap()
        .is_empty());
    assert!(desktop
        .service
        .audit_recent(20, Some(other.agent_id))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(desktop.service.audit_recent(20, None).await.unwrap(), rows);
}

#[tokio::test]
async fn agent_wrong_key_disabled_revoked_and_killed_links() {
    let desktop = Desktop::new();
    let enrollment = desktop.create(vec![], vec![]).await;
    let registry = desktop.data.join("agents.json");
    assert_eq!(
        std::fs::metadata(&registry).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!std::fs::read_to_string(registry).unwrap().contains("nxa1."));
    desktop.service.set_enabled(true).await.unwrap();
    let (mut wrong, failure) = desktop.auth(&enrollment, [0; 32]).await;
    assert_eq!(failure, json!({"type":"error","error":"UNAUTHENTICATED"}));
    eof(&mut wrong).await;
    let mut link = desktop.connect(&enrollment).await;
    desktop.service.set_kill(true).await.unwrap();
    eof(&mut link).await;
    assert!(UnixStream::connect(desktop.path()).await.is_err());
    desktop.service.set_kill(false).await.unwrap();
    let mut link = desktop.connect(&enrollment).await;
    desktop
        .service
        .update(enrollment.agent_id, "Tester".into(), vec![], vec![], false)
        .unwrap();
    eof(&mut link).await;
    assert_eq!(desktop.auth(&enrollment, [0; 32]).await.1, failure);
    desktop
        .service
        .update(enrollment.agent_id, "Tester".into(), vec![], vec![], true)
        .unwrap();
    let mut link = desktop.connect(&enrollment).await;
    desktop.service.revoke(enrollment.agent_id).await.unwrap();
    eof(&mut link).await;
    assert_eq!(desktop.auth(&enrollment, [0; 32]).await.1, failure);
    assert!(desktop.keys.get(enrollment.agent_id).is_err());
    assert!(desktop.service.list().agents.is_empty());
}

#[tokio::test]
async fn agent_grants_live_protection_approval_masking_and_timeout() {
    let mut desktop = Desktop::new();
    let (profile, mut ssh) = desktop.host(Environment::Development).await;
    let (_, mut ungranted) = desktop.host(Environment::Production).await;
    let enrollment = desktop
        .create(vec![profile], vec![Rule::Exact("stall".into())])
        .await;
    desktop.service.set_enabled(true).await.unwrap();
    let mut link = desktop.connect(&enrollment).await;
    send(
        &mut link,
        json!({"type":"request","op":"list_hosts","rid":"hosts"}),
    )
    .await;
    let hosts = recv(&mut link).await;
    let alias = hosts["result"]["hosts"][0]["alias"].clone();
    assert!(alias.is_string());
    assert_eq!(
        hosts,
        json!({"type":"response","rid":"hosts","result":{"hosts":[{"alias":alias,"profile_name":"Fixture","protected":false}]}})
    );
    send(&mut link, json!({"type":"request","op":"run_command","rid":"outside","alias":Uuid::new_v4(),"command":"status"})).await;
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"outside","error":"HOST_NOT_GRANTED"})
    );
    assert!(ungranted.try_recv().is_err());

    let run = |rid, command| json!({"type":"request","op":"run_command","rid":rid,"alias":alias,"command":command,"output_cap_bytes":20,"timeout_secs":1});
    send(&mut link, run("ok", "show password=fixture")).await;
    let event = desktop.approvals.recv().await.unwrap();
    assert_eq!(event.target, "show password=fixture");
    let view = serde_json::to_value(&event).unwrap();
    assert_eq!(view["profile_id"], profile.to_string());
    assert_eq!(view["protected"], false);
    assert_eq!(
        (
            event.agent_name.as_str(),
            event.host.as_str(),
            event.operation
        ),
        ("Tester", "Fixture", "run_command")
    );
    assert!(ssh.try_recv().is_err());
    desktop.service.respond(event.request_id, true).unwrap();
    assert!(desktop.service.respond(event.request_id, true).is_err());
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"ok","result":{
            "stdout":"PASSWORD=***\nhello\n", "stderr":"e", "exitCode":7, "exitSignal":null,
            "stdoutTruncated":false, "stderrTruncated":true
        }})
    );
    assert_eq!(ssh.recv().await, Some("open"));
    assert_eq!(ssh.recv().await, Some("exec"));
    let row = desktop
        .service
        .audit
        .read_recent(1, None)
        .unwrap()
        .remove(0);
    assert_eq!(row.command_or_path.as_deref(), Some("show password=***"));
    assert_eq!(
        row.output_excerpt.as_deref(),
        Some("PASSWORD=***\nhello\n\ne")
    );
    assert_eq!(row.result.unwrap().exit_code, Some(7));

    send(&mut link, json!({"type":"request","rid":"small","op":"run_command","alias":alias,"command":"fixture-token","output_cap_bytes":8})).await;
    let small = next_approval(&mut desktop).await;
    desktop.service.respond(small.request_id, true).unwrap();
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"small","result":{
            "stdout":"***","stderr":"error","exitCode":7,"exitSignal":null,
            "stdoutTruncated":false,"stderrTruncated":true
        }})
    );

    send(&mut link, run("deny", "status")).await;
    let next = desktop.approvals.recv().await.unwrap();
    assert_ne!(next.request_id, event.request_id);
    desktop.service.respond(next.request_id, false).unwrap();
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"deny","error":"APPROVAL_DENIED"})
    );
    send(&mut link, run("expire", "status")).await;
    let expiry = desktop.approvals.recv().await.unwrap();
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"expire","error":"APPROVAL_EXPIRED"})
    );
    assert!(desktop.service.respond(expiry.request_id, true).is_err());
    send(&mut link, run("timeout", "stall")).await;
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"timeout","error":"TIMEOUT"})
    );
    assert!(desktop.approvals.try_recv().is_err());

    desktop
        .app
        .profiles
        .lock()
        .await
        .iter_mut()
        .find(|p| p.id == profile)
        .unwrap()
        .environment = Some(Environment::Production);
    send(&mut link, run("protected", "stall")).await;
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"protected","error":"PROTECTED_HOST"})
    );
    send(
        &mut link,
        json!({"type":"request","op":"read_file","rid":"read","alias":alias,"path":"/exact//path"}),
    )
    .await;
    let read = desktop.approvals.recv().await.unwrap();
    let view = serde_json::to_value(&read).unwrap();
    assert_eq!(view["profile_id"], profile.to_string());
    assert_eq!(view["protected"], true);
    assert_eq!(
        (read.operation, read.target.as_str()),
        ("read_file", "/exact//path")
    );
    desktop.service.respond(read.request_id, false).unwrap();
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"read","error":"APPROVAL_DENIED"})
    );
}

#[tokio::test]
async fn agent_rate_budget_is_shared_across_authenticated_connections() {
    let desktop = Desktop::new();
    let enrollment = desktop.create(vec![], vec![]).await;
    desktop.service.set_enabled(true).await.unwrap();
    let mut a = desktop.connect(&enrollment).await;
    let mut b = desktop.connect(&enrollment).await;
    for i in 0..31 {
        let link = if i % 2 == 0 { &mut a } else { &mut b };
        send(
            link,
            json!({"type":"request","rid":"list","op":"list_hosts"}),
        )
        .await;
        let response = recv(link).await;
        if i < 30 {
            assert_eq!(
                response,
                json!({"type":"response","rid":"list","result":{"hosts":[]}})
            );
        } else {
            assert_eq!(
                response,
                json!({"type":"response","rid":"list","error":"RATE_LIMITED"})
            );
        }
    }
    let rows = desktop.service.audit.read_recent(31, None).unwrap();
    assert_eq!(rows.len(), 31);
    assert_eq!(
        rows[0].result.as_ref().unwrap().outcome.as_deref(),
        Some("RATE_LIMITED")
    );
}

struct Files {
    listed: bool,
}

pub(super) async fn files_transport() -> tokio::io::DuplexStream {
    let (client, server) = tokio::io::duplex(64 * 1024);
    russh_sftp::server::run(server, Files { listed: false }).await;
    client
}

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode,
};

fn attrs(id: u32, path: &str) -> Attrs {
    Attrs {
        id,
        attrs: FileAttributes {
            permissions: Some(0o100644),
            size: Some(if path == "/big" { 1024 * 1024 + 1 } else { 20 }),
            ..FileAttributes::empty()
        },
    }
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        assert_eq!(path, "/exact//dir/");
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }

    async fn readdir(
        &mut self,
        id: u32,
        _: russh_sftp::protocol::SftpHandle,
    ) -> Result<Name, StatusCode> {
        if std::mem::replace(&mut self.listed, true) {
            return Err(StatusCode::Eof);
        }
        Ok(Name {
            id,
            files: [".", "..", "report", "PASSWORD=fixture"]
                .map(|name| File::new(name, attrs(id, name).attrs))
                .into(),
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        Ok(attrs(id, &path))
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        assert_eq!(flags.bits(), OpenFlags::READ.bits());
        assert_ne!(path, "/big");
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }

    async fn fstat(
        &mut self,
        id: u32,
        path: russh_sftp::protocol::SftpHandle,
    ) -> Result<Attrs, StatusCode> {
        Ok(attrs(id, std::str::from_utf8(path.as_bytes()).unwrap()))
    }

    async fn read(
        &mut self,
        id: u32,
        path: russh_sftp::protocol::SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        let path = std::str::from_utf8(path.as_bytes()).unwrap();
        let offset = offset as usize;
        let data = if path == "/grown" {
            let left = (1024usize * 1024 + 1).saturating_sub(offset);
            vec![b'x'; left.min(len as usize)]
        } else {
            let bytes: &[u8] = match path {
                "/binary" => b"\x00\xff",
                "/exact//text" => b"PASSWORD=fixture\nhello",
                _ => return Err(StatusCode::NoSuchFile),
            };
            bytes
                .get(offset..bytes.len().min(offset + len as usize))
                .unwrap_or_default()
                .to_vec()
        };
        if data.is_empty() {
            Err(StatusCode::Eof)
        } else {
            Ok(Data { id, data })
        }
    }

    async fn close(
        &mut self,
        _: u32,
        _: russh_sftp::protocol::SftpHandle,
    ) -> Result<Status, StatusCode> {
        Err(StatusCode::Ok)
    }
}

async fn next_approval(desktop: &mut Desktop) -> ApprovalView {
    timeout(Duration::from_secs(3), desktop.approvals.recv())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn agent_sftp_reads_exact_approved_paths_masks_text_and_refuses_binary_or_large_files() {
    let mut desktop = Desktop::new();
    let (profile, _) = desktop.host(Environment::Production).await;
    let agent = desktop.create(vec![profile], vec![]).await;
    desktop.service.set_enabled(true).await.unwrap();
    let mut link = desktop.connect(&agent).await;
    send(
        &mut link,
        json!({"type":"request","rid":"hosts","op":"list_hosts"}),
    )
    .await;
    let alias = recv(&mut link).await["result"]["hosts"][0]["alias"].clone();
    assert!(alias.is_string());
    for (op, path, key, expected) in [
        (
            "list_dir",
            "/exact//dir/",
            "result",
            json!({"entries":[
                {"name":"report","kind":"file","size":20},
                {"name":"PASSWORD=***","kind":"file","size":20}
            ]}),
        ),
        (
            "read_file",
            "/exact//text",
            "result",
            json!({"text":"PASSWORD=***\nhello"}),
        ),
        ("read_file", "/binary", "error", json!("BINARY_FILE")),
        ("read_file", "/big", "error", json!("FILE_TOO_LARGE")),
        ("read_file", "/grown", "error", json!("FILE_TOO_LARGE")),
    ] {
        send(
            &mut link,
            json!({"type":"request","rid":"sftp","op":op,"alias":alias,"path":path}),
        )
        .await;
        let approval = next_approval(&mut desktop).await;
        assert_eq!(approval.target, path);
        assert_eq!(approval.operation, op);
        assert!(desktop.service.respond(Uuid::new_v4(), true).is_err());
        desktop.service.respond(approval.request_id, true).unwrap();
        assert_eq!(
            recv(&mut link).await,
            json!({"type":"response","rid":"sftp",(key):expected})
        );
    }
    let rows = desktop.service.audit.read_recent(12, None).unwrap();
    assert_eq!(rows.len(), 11);
    assert_eq!(
        rows[0].result.as_ref().unwrap().request_id,
        rows[1].result.as_ref().unwrap().request_id
    );
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|row| row.result.as_ref().unwrap().outcome.as_deref() != Some("STARTED"))
        .collect();
    assert_eq!(rows.len(), 6);
    assert_eq!(
        rows[3].output_excerpt.as_deref(),
        Some("PASSWORD=***\nhello")
    );
    assert_eq!(
        rows[2].result.as_ref().unwrap().outcome.as_deref(),
        Some("BINARY_FILE")
    );
}

#[tokio::test]
async fn agent_concurrency_and_kill_cancel_pending_approvals_across_links() {
    let mut desktop = Desktop::new();
    Arc::get_mut(&mut desktop.service).unwrap().approval_ttl = Duration::from_secs(5);
    let (profile, mut ssh) = desktop.host(Environment::Development).await;
    let agent = desktop.create(vec![profile], vec![]).await;
    desktop.service.set_enabled(true).await.unwrap();
    let mut links = Vec::new();
    let mut approvals = Vec::new();
    for idx in 0..5 {
        let mut link = desktop.connect(&agent).await;
        send(
            &mut link,
            json!({"type":"request","rid":"hosts","op":"list_hosts"}),
        )
        .await;
        let alias = recv(&mut link).await["result"]["hosts"][0]["alias"].clone();
        send(&mut link, json!({"type":"request","rid":"run","op":"run_command","alias":alias,"command":"stall"})).await;
        if idx < 4 {
            approvals.push(next_approval(&mut desktop).await.request_id);
        } else {
            assert_eq!(
                recv(&mut link).await,
                json!({"type":"response","rid":"run","error":"BUSY"})
            );
        }
        links.push(link);
    }
    desktop.service.respond(approvals.remove(0), true).unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), ssh.recv()).await.unwrap(),
        Some("open")
    );
    assert_eq!(
        timeout(Duration::from_secs(3), ssh.recv()).await.unwrap(),
        Some("exec")
    );
    desktop.service.set_kill(true).await.unwrap();
    for mut link in links {
        eof(&mut link).await;
    }
    assert_eq!(
        timeout(Duration::from_secs(3), ssh.recv()).await.unwrap(),
        Some("close")
    );
    for id in approvals {
        assert!(desktop.service.respond(id, true).is_err());
    }
}

#[tokio::test]
async fn agent_approval_cannot_authorize_a_replacement_request_or_reclassified_host() {
    let mut desktop = Desktop::new();
    let (profile, mut ssh) = desktop.host(Environment::Development).await;
    let agent = desktop.create(vec![profile], vec![]).await;
    desktop.service.set_enabled(true).await.unwrap();
    let mut link = desktop.connect(&agent).await;
    send(
        &mut link,
        json!({"type":"request","rid":"hosts","op":"list_hosts"}),
    )
    .await;
    let alias = recv(&mut link).await["result"]["hosts"][0]["alias"].clone();
    let run = |rid, command| json!({"type":"request","op":"run_command","rid":rid,"alias":alias,"command":command});
    send(&mut link, run("first", "status  one")).await;
    let first = next_approval(&mut desktop).await;
    assert_eq!(first.target, "status  one");
    send(&mut link, run("altered", "status one")).await;
    eof(&mut link).await;
    assert!(desktop.service.respond(first.request_id, true).is_err());
    assert!(ssh.try_recv().is_err());

    let mut link = desktop.connect(&agent).await;
    send(
        &mut link,
        json!({"type":"request","rid":"hosts","op":"list_hosts"}),
    )
    .await;
    let alias = recv(&mut link).await["result"]["hosts"][0]["alias"].clone();
    send(
        &mut link,
        json!({"type":"request","op":"run_command","rid":"stale","alias":alias,"command":"status"}),
    )
    .await;
    let stale = next_approval(&mut desktop).await;
    desktop.app.profiles.lock().await[0].environment = Some(Environment::Production);
    desktop.service.respond(stale.request_id, true).unwrap();
    assert_eq!(
        recv(&mut link).await,
        json!({"type":"response","rid":"stale","error":"SESSION_CHANGED"})
    );
    assert!(ssh.try_recv().is_err());
}

#[tokio::test]
async fn revoke_invalidates_pending_approval() {
    let mut desktop = Desktop::new();
    let (profile, mut ssh) = desktop.host(Environment::Development).await;
    let agent = desktop.create(vec![profile], vec![]).await;
    desktop.service.set_enabled(true).await.unwrap();
    let mut link = desktop.connect(&agent).await;

    send(
        &mut link,
        json!({"type":"request","rid":"hosts","op":"list_hosts"}),
    )
    .await;
    let alias = recv(&mut link).await["result"]["hosts"][0]["alias"].clone();

    send(
        &mut link,
        json!({"type":"request","rid":"run","op":"run_command","alias":alias,"command":"status"}),
    )
    .await;
    let pending = next_approval(&mut desktop).await;
    desktop.service.revoke(agent.agent_id).await.unwrap();
    eof(&mut link).await;

    assert!(desktop.service.respond(pending.request_id, true).is_err());
    assert!(ssh.try_recv().is_err());
}

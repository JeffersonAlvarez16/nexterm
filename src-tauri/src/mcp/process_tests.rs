#![cfg(unix)]

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use uuid::Uuid;

const AGENT: &str = "46539cb5-c637-4c0f-ae5c-ea80a1a050dd";
const HOST: &str = "e6154bf3-3cbf-462b-84fd-656db9340f20";
const KEY: [u8; 32] = [173; 32];
const VERSION: &str = "2026-07-28";
const WAIT: Duration = Duration::from_secs(10);

struct Fixture {
    _dir: tempfile::TempDir,
    file: PathBuf,
    socket: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().canonicalize().unwrap();
        let file = path.join("agent.cred");
        fs::write(&file, format!("{}\n", Self::credential())).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        Self {
            _dir: dir,
            file,
            socket: path.join("s"),
        }
    }

    fn credential() -> String {
        format!("nxa1.{AGENT}.{}", URL_SAFE_NO_PAD.encode(KEY))
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nexterm-mcp"));
        command
            .env_remove("NEXTERM_AGENT_CREDENTIAL_FILE")
            .arg("--socket")
            .arg(&self.socket);
        command
    }

    fn start(&self) -> Client {
        Client::spawn(self.command().arg("--credential-file").arg(&self.file))
    }

    fn listen(&self) -> UnixListener {
        let listener = UnixListener::bind(&self.socket).unwrap();
        fs::set_permissions(&self.socket, fs::Permissions::from_mode(0o600)).unwrap();
        listener
    }
}

struct Client {
    child: Child,
    lines: Receiver<String>,
    transcript: String,
}

impl Client {
    fn spawn(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if send.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines,
            transcript: String::new(),
        }
    }

    fn raw(&mut self, input: &[u8]) {
        self.child.stdin.as_mut().unwrap().write_all(input).unwrap();
    }

    fn send(&mut self, message: Value) {
        self.raw(format!("{message}\n").as_bytes());
    }

    fn recv(&mut self) -> Value {
        let line = self.lines.recv_timeout(WAIT).expect("expected MCP frame");
        self.transcript.push_str(&line);
        serde_json::from_str(&line).unwrap()
    }

    fn initialize(&mut self, version: &str) -> Value {
        self.send(json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
            "protocolVersion":version, "capabilities":{}, "clientInfo":{"name":"test","version":"1"}
        }}));
        let reply = self.recv();
        self.send(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}));
        reply
    }

    fn finish(mut self) {
        self.child.stdin.take();
        let status = self.child.wait().unwrap();
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(!self.transcript.contains(&Fixture::credential()));
        assert!(!self.transcript.contains(&URL_SAFE_NO_PAD.encode(KEY)));
        assert!(stderr.is_empty(), "unexpected MCP stderr output");
        assert!(status.success());
        assert!(matches!(
            self.lines.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn rpc(id: u32, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params})
}

fn call(id: u32, name: &str, arguments: Value) -> Value {
    rpc(
        id,
        "tools/call",
        json!({"name":name, "arguments":arguments}),
    )
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code,"message":message}})
}

fn result(id: u32, value: Value) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "result":value})
}

fn tool(id: u32, text: &str, is_error: bool) -> Value {
    result(
        id,
        json!({"content":[{"type":"text", "text":text}], "isError":is_error}),
    )
}

#[test]
fn newline_framing_and_jsonrpc_errors() {
    let fs = Fixture::new();
    let mut client = fs.start();
    assert_eq!(
        client.initialize("2025-06-18")["result"]["protocolVersion"],
        "2025-06-18"
    );
    client.raw(b"not-json\n[]\n{\"jsonrpc\":\"1.0\",\"id\":2,\"method\":\"ping\"}\n");
    assert_eq!(client.recv(), error(Value::Null, -32700, "Parse error"));
    assert_eq!(client.recv(), error(Value::Null, -32600, "Invalid Request"));
    assert_eq!(client.recv(), error(Value::Null, -32600, "Invalid Request"));
    client.send(rpc(3, "missing", json!({})));
    assert_eq!(client.recv(), error(json!(3), -32601, "Method not found"));
    client.send(rpc(4, "tools/call", json!({})));
    assert_eq!(client.recv(), error(json!(4), -32602, "Invalid params"));
    client.send(call(5, "missing", json!({})));
    assert_eq!(client.recv(), error(json!(5), -32602, "Unknown tool"));
    client.send(rpc(6, "tools/list", json!({"cursor":"bad"})));
    assert_eq!(client.recv(), error(json!(6), -32602, "Invalid params"));
    client.send(json!({"jsonrpc":"2.0", "method":"unknown"}));
    client.send(json!({"jsonrpc":"2.0", "method":"tools/call", "params":{"name":"list_hosts"}}));
    client.raw(&vec![b' '; 65_537]);
    client.raw(b"\n{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\r\n");
    assert_eq!(client.recv(), error(Value::Null, -32700, "Parse error"));
    assert_eq!(client.recv(), result(7, json!({})));
    client.finish();
}

#[test]
fn current_mcp_discovery_and_per_request_negotiation() {
    let fs = Fixture::new();
    let mut client = fs.start();
    let params = |version: &str| {
        json!({"_meta":{
            "io.modelcontextprotocol/protocolVersion":version,
            "io.modelcontextprotocol/clientCapabilities":{}
        }})
    };
    client.send(rpc(1, "server/discover", params(VERSION)));
    let reply = client.recv();
    assert_eq!(reply["id"], 1);
    assert_eq!(reply["result"]["resultType"], "complete");
    assert_eq!(reply["result"]["supportedVersions"][0], VERSION);
    assert_eq!(reply["result"]["capabilities"], json!({"tools":{}}));
    assert_eq!(
        reply["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "nexterm-mcp"
    );
    client.send(rpc(2, "tools/list", params("1900-01-01")));
    let reply = client.recv();
    assert_eq!(reply["id"], 2);
    assert_eq!(reply["error"]["code"], -32022);
    assert_eq!(reply["error"]["data"]["requested"], "1900-01-01");
    client.send(rpc(
        3,
        "tools/list",
        json!({"_meta":{"io.modelcontextprotocol/protocolVersion":VERSION}}),
    ));
    assert_eq!(client.recv(), error(json!(3), -32602, "Invalid params"));
    client.send(rpc(4, "tools/list", params(VERSION)));
    let reply = client.recv();
    assert_eq!(reply["id"], 4);
    assert_eq!(reply["result"]["resultType"], "complete");
    assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), 4);
    client.send(rpc(5, "ping", params(VERSION)));
    assert_eq!(client.recv(), result(5, json!({"resultType":"complete"})));
    client.finish();
}

#[test]
fn tools_list_schema_and_argument_errors() {
    let fs = Fixture::new();
    let mut client = fs.start();
    assert_eq!(
        client.initialize("2025-11-25")["result"]["protocolVersion"],
        "2025-11-25"
    );
    client.send(rpc(2, "tools/list", json!({})));
    let reply = client.recv();
    let tools = reply["result"]["tools"].as_array().unwrap();
    assert_eq!(reply["id"], 2);
    assert_eq!(tools.len(), 4);
    for (entry, (name, required)) in tools.iter().zip([
        ("list_hosts", &[][..]),
        ("run_command", &["host", "command"][..]),
        ("list_dir", &["host", "path"][..]),
        ("read_file", &["host", "path"][..]),
    ]) {
        let schema = &entry["inputSchema"];
        assert_eq!(entry["name"], name);
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(required));
        assert_eq!(schema["additionalProperties"], false);
    }
    let timeout = &tools[1]["inputSchema"]["properties"]["timeout_secs"];
    assert_eq!(
        timeout,
        &json!({"type":"integer", "minimum":1, "maximum":600, "default":60})
    );
    client.send(call(
        3,
        "run_command",
        json!({"host":HOST,"command":"pwd","timeout_secs":0}),
    ));
    assert_eq!(client.recv(), tool(3, "Invalid tool arguments", true));
    client.send(call(4, "read_file", json!({"host":HOST,"path":"\0"})));
    assert_eq!(client.recv(), tool(4, "Invalid tool arguments", true));
    client.send(call(5, "list_hosts", json!({"alias":HOST})));
    assert_eq!(client.recv(), tool(5, "Invalid tool arguments", true));
    client.finish();
}

#[test]
fn unknown_and_ungranted_hosts_are_distinct_from_bad_arguments() {
    let fs = Fixture::new();
    let listener = fs.listen();
    let mut client = fs.start();
    client.initialize("2025-11-25");
    let peer = thread::spawn(move || {
        let mut stream = authenticate(&listener, true);
        let rid = expect_request(&mut stream, json!({"op":"list_hosts"}));
        respond(
            &mut stream,
            rid,
            json!({"hosts":[{"alias":HOST,"profile_name":"Staging","protected":false}]}),
        );
        // Only a previously discovered alias may reach the authoritative backend.
        let rid = expect_request(
            &mut stream,
            json!({"op":"read_file","alias":HOST,"path":"log"}),
        );
        frame(
            &mut stream,
            json!({"type":"response","rid":rid,"error":"HOST_NOT_GRANTED"}),
        );
        assert_eq!(stream.read(&mut [0u8]).unwrap(), 0);
    });
    client.send(call(2, "list_hosts", json!({})));
    assert_eq!(client.recv()["result"]["isError"], false);
    let unknown = "Unknown or ungranted host: call list_hosts to see available hosts";
    let invalid = "Invalid tool arguments";
    let cases = [
        ("read_file", json!({"host":"staging","path":"log"}), unknown),
        (
            "list_dir",
            json!({"host":"10000000-0000-4000-8000-000000000000","path":"."}),
            unknown,
        ),
        ("read_file", json!({"host":HOST,"path":"log"}), unknown),
        ("read_file", json!({"host":"staging","path":false}), invalid),
        (
            "run_command",
            json!({"host":"staging","command":"pwd","timeout_secs":0}),
            invalid,
        ),
        ("list_dir", json!({"host":42,"path":"."}), invalid),
        ("read_file", json!({"path":"log"}), invalid),
    ];
    let replies: Vec<_> = cases
        .into_iter()
        .enumerate()
        .map(|(index, (name, args, message))| {
            let id = 3 + index as u32;
            client.send(call(id, name, args));
            (client.recv(), tool(id, message, true))
        })
        .collect();
    client.finish();
    peer.join().unwrap();
    for (reply, expected) in replies {
        assert_eq!(reply, expected);
    }
}

fn rejected_file(fs: &Fixture, path: &Path, expected: &str) {
    let Output {
        status,
        stdout,
        stderr,
    } = fs
        .command()
        .arg("--credential-file")
        .arg(path)
        .output()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(stdout.is_empty());
    assert_eq!(stderr, format!("nexterm-mcp: {expected}\n").as_bytes());
}

#[test]
fn credential_file_permissions_and_no_secret_in_diagnostics() {
    let fs = Fixture::new();
    for mode in [0o640, 0o604, 0o620, 0o601] {
        std::fs::set_permissions(&fs.file, std::fs::Permissions::from_mode(mode)).unwrap();
        rejected_file(
            &fs,
            &fs.file,
            "Unsafe agent credential file (expected an owner-only regular file)",
        );
    }
    std::fs::set_permissions(&fs.file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link = fs.file.with_extension("link");
    std::os::unix::fs::symlink(&fs.file, &link).unwrap();
    rejected_file(&fs, &link, "Could not open agent credential file");
    let non_owner = fs.file.with_extension("foreign");
    // Root can construct an otherwise private file with the wrong owner.
    if unsafe { libc::geteuid() } == 0 {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        std::fs::write(&non_owner, Fixture::credential()).unwrap();
        std::fs::set_permissions(&non_owner, std::fs::Permissions::from_mode(0o600)).unwrap();
        let path = CString::new(non_owner.as_os_str().as_bytes()).unwrap();
        // SAFETY: the path is NUL-terminated and valid for the duration of the call.
        assert_eq!(unsafe { libc::chown(path.as_ptr(), 65534, 65534) }, 0);
        rejected_file(
            &fs,
            &non_owner,
            "Unsafe agent credential file (expected an owner-only regular file)",
        );
    }
    std::fs::write(
        &fs.file,
        format!("{} not a credential", Fixture::credential()),
    )
    .unwrap();
    rejected_file(&fs, &fs.file, "Invalid agent credential file");
}

#[test]
fn credential_path_from_env_and_missing_socket_are_reported_safely() {
    let fs = Fixture::new();
    let mut command = fs.command();
    let mut client = Client::spawn(command.env("NEXTERM_AGENT_CREDENTIAL_FILE", &fs.file));
    assert_eq!(
        client.initialize("unknown")["result"]["protocolVersion"],
        "2025-11-25"
    );
    client.send(call(2, "list_hosts", json!({})));
    assert_eq!(
        client.recv(),
        tool(
            2,
            "Agent access is disabled in NexTerm, or NexTerm is not running",
            true
        )
    );
    client.finish();
}

fn read_frame(stream: &mut UnixStream) -> Value {
    let mut prefix = [0; 5];
    stream.read_exact(&mut prefix).unwrap();
    assert_eq!(prefix[4], 1);
    let length = u32::from_be_bytes(prefix[..4].try_into().unwrap()) as usize;
    assert!((2..=16_385).contains(&length));
    let mut body = vec![0; length - 1];
    stream.read_exact(&mut body).unwrap();
    assert!(!body
        .windows(43)
        .any(|part| part == URL_SAFE_NO_PAD.encode(KEY).as_bytes()));
    serde_json::from_slice(&body).unwrap()
}

fn frame(stream: &mut UnixStream, value: Value) {
    let bytes = serde_json::to_vec(&value).unwrap();
    stream
        .write_all(&((bytes.len() + 1) as u32).to_be_bytes())
        .unwrap();
    stream.write_all(&[1]).unwrap();
    stream.write_all(&bytes).unwrap();
}

fn authenticate(listener: &UnixListener, valid: bool) -> UnixStream {
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream.set_write_timeout(Some(WAIT)).unwrap();
    let start = read_frame(&mut stream);
    assert_eq!(start["type"], "auth.start");
    assert_eq!(start["version"], 1);
    assert_eq!(start["agent_id"], AGENT);
    let client = URL_SAFE_NO_PAD
        .decode(start["client_nonce"].as_str().unwrap())
        .unwrap();
    assert_eq!(client.len(), 32);
    let instance = Uuid::new_v4();
    let epoch = Uuid::new_v4();
    let server = [91; 32];
    frame(
        &mut stream,
        json!({"type":"auth.challenge", "instance_id":instance, "epoch":epoch, "server_nonce":URL_SAFE_NO_PAD.encode(server)}),
    );
    let mac = |role: &[u8]| {
        let agent = Uuid::parse_str(AGENT).unwrap();
        let transcript = [
            &1u32.to_be_bytes()[..],
            instance.as_bytes(),
            epoch.as_bytes(),
            agent.as_bytes(),
            &client,
            &server,
        ]
        .concat();
        let mut mac = Hmac::<Sha256>::new_from_slice(&KEY).unwrap();
        mac.update(role);
        mac.update(&transcript);
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    };
    assert_eq!(
        read_frame(&mut stream),
        json!({"type":"auth.proof","proof":mac(b"nexterm-v1/agent/client\0")})
    );
    let proof = if valid {
        mac(b"nexterm-v1/agent/server\0")
    } else {
        URL_SAFE_NO_PAD.encode(KEY)
    };
    frame(&mut stream, json!({"type":"auth.ok", "proof":proof}));
    stream
}

fn expect_request(stream: &mut UnixStream, mut expected: Value) -> Value {
    let message = read_frame(stream);
    let rid = message["rid"].as_str().unwrap();
    assert!(!rid.is_empty() && rid.len() <= 128);
    expected["rid"] = json!(rid);
    expected["type"] = json!("request");
    assert_eq!(message, expected);
    json!(rid)
}

fn respond(stream: &mut UnixStream, rid: Value, value: Value) {
    frame(
        stream,
        json!({"type":"response", "rid":rid, "result":value}),
    );
}

#[test]
fn dispatches_all_tools_and_waits_for_approval_denial() {
    let fs = Fixture::new();
    let listener = fs.listen();
    let mut client = fs.start();
    client.initialize("2025-11-25");
    let (pending, observed) = mpsc::channel();
    let (approve, decision) = mpsc::channel();
    let peer = thread::spawn(move || {
        let mut stream = authenticate(&listener, true);
        let rid = expect_request(&mut stream, json!({"op":"list_hosts"}));
        respond(
            &mut stream,
            rid,
            json!({"hosts":[{"alias":HOST,"profile_name":"Staging","protected":false}]}),
        );
        let rid = expect_request(
            &mut stream,
            json!({"op":"run_command","alias":HOST,"command":"pwd","timeout_secs":120}),
        );
        respond(
            &mut stream,
            rid,
            json!({"stdout":"/srv\n","stderr":"notice\n","exitCode":2,"exitSignal":null,"stdoutTruncated":false,"stderrTruncated":false}),
        );
        let rid = expect_request(
            &mut stream,
            json!({"op":"list_dir","alias":HOST,"path":"."}),
        );
        respond(
            &mut stream,
            rid,
            json!({"entries":[{"name":"log","kind":"file","size":4}]}),
        );
        let rid = expect_request(
            &mut stream,
            json!({"op":"read_file","alias":HOST,"path":"log"}),
        );
        respond(&mut stream, rid, json!({"text":"log\n"}));
        let rid = expect_request(
            &mut stream,
            json!({"op":"read_file","alias":HOST,"path":"protected"}),
        );
        pending.send(()).unwrap();
        decision.recv_timeout(WAIT).unwrap();
        frame(
            &mut stream,
            json!({"type":"response","rid":rid,"error":"APPROVAL_DENIED"}),
        );
    });
    client.send(call(2, "list_hosts", json!({})));
    assert_eq!(client.recv(), tool(2, &format!("{{\"hosts\":[{{\"alias\":\"{HOST}\",\"profile_name\":\"Staging\",\"protected\":false}}]}}"), false));
    client.send(call(
        3,
        "run_command",
        json!({"host":HOST,"command":"pwd","timeout_secs":120}),
    ));
    assert_eq!(
        client.recv(),
        tool(
            3,
            r#"{"exitCode":2,"exitSignal":null,"stderr":"notice\n","stderrTruncated":false,"stdout":"/srv\n","stdoutTruncated":false}"#,
            false
        )
    );
    client.send(call(4, "list_dir", json!({"host":HOST,"path":"."})));
    assert_eq!(
        client.recv(),
        tool(
            4,
            r#"{"entries":[{"kind":"file","name":"log","size":4}]}"#,
            false
        )
    );
    client.send(call(5, "read_file", json!({"host":HOST,"path":"log"})));
    assert_eq!(client.recv(), tool(5, "log\n", false));
    client.send(call(
        6,
        "read_file",
        json!({"host":HOST,"path":"protected"}),
    ));
    observed.recv_timeout(WAIT).unwrap();
    client.send(rpc(7, "ping", json!({})));
    assert_eq!(client.recv(), result(7, json!({})));
    approve.send(()).unwrap();
    assert_eq!(client.recv(), tool(6, "NexTerm: APPROVAL_DENIED", true));
    peer.join().unwrap();
    client.finish();
}

#[test]
fn rejects_forged_server_and_never_writes_its_error_payload() {
    let fs = Fixture::new();
    let listener = fs.listen();
    let mut client = fs.start();
    client.initialize("2025-11-25");
    let peer = thread::spawn(move || {
        let mut stream = authenticate(&listener, false);
        assert_eq!(stream.read(&mut [0u8]).unwrap(), 0);
    });
    client.send(call(2, "list_hosts", json!({})));
    assert_eq!(
        client.recv(),
        tool(2, "NexTerm agent authentication failed", true)
    );
    peer.join().unwrap();
    client.finish();
}

#[test]
fn reconnects_once_without_replaying_a_command_or_reusing_a_stale_host() {
    let fs = Fixture::new();
    let listener = fs.listen();
    let mut client = fs.start();
    client.initialize("2025-11-25");
    let peer = thread::spawn(move || {
        let mut first = authenticate(&listener, true);
        expect_request(&mut first, json!({"op":"list_hosts"}));
        drop(first);
        let mut second = authenticate(&listener, true);
        let rid = expect_request(&mut second, json!({"op":"list_hosts"}));
        respond(
            &mut second,
            rid,
            json!({"hosts":[{"alias":HOST,"profile_name":"Test","protected":false}]}),
        );
        expect_request(
            &mut second,
            json!({"op":"run_command","alias":HOST,"command":"pwd"}),
        );
        drop(second);
        let mut third = authenticate(&listener, true);
        let rid = expect_request(&mut third, json!({"op":"list_hosts"}));
        respond(&mut third, rid, json!({"hosts":[]}));
    });
    client.send(call(2, "list_hosts", json!({})));
    assert_eq!(client.recv()["result"]["isError"], false);
    client.send(call(3, "run_command", json!({"host":HOST,"command":"pwd"})));
    assert_eq!(
        client.recv(),
        tool(
            3,
            "NexTerm disconnected; command outcome unknown. Call list_hosts again before retrying",
            true
        )
    );
    client.send(call(4, "list_dir", json!({"host":HOST,"path":"."})));
    assert_eq!(
        client.recv(),
        tool(
            4,
            "Unknown or ungranted host: call list_hosts to see available hosts",
            true
        )
    );
    client.send(call(5, "list_hosts", json!({})));
    assert_eq!(client.recv(), tool(5, "{\"hosts\":[]}", false));
    peer.join().unwrap();
    client.finish();
}

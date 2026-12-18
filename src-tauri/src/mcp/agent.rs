//! Client for the sequential, policy-enforced NexTerm Unix socket.

use std::{
    collections::HashSet,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as BASE64, Engine};
use hmac::{Hmac, Mac};
use rand::{rngs::OsRng, RngCore};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    task::spawn_blocking,
    time::timeout,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::endpoint::{check_parent, check_peer, owned_socket, uid, CONNECT_TIMEOUT};

const VERSION: u32 = 1;
const CLIENT: &[u8] = b"nexterm-v1/agent/client\0";
const SERVER: &[u8] = b"nexterm-v1/agent/server\0";
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUEST: usize = 16 * 1024;
const MAX_RESPONSE: usize = 7 * 1024 * 1024;
const MISSING: &str = "Agent access is disabled in NexTerm, or NexTerm is not running";
const AUTH_FAILED: &str = "NexTerm agent authentication failed";
pub(super) const UNKNOWN_HOST: &str =
    "Unknown or ungranted host: call list_hosts to see available hosts";

#[derive(Clone)]
pub(super) enum Credential {
    File(PathBuf),
    #[cfg(target_os = "macos")]
    Keychain(Uuid),
}

impl Credential {
    pub(super) fn key(&self) -> Result<(Uuid, Zeroizing<[u8; 32]>), &'static str> {
        match self {
            Self::File(path) => read_credential(path),
            #[cfg(target_os = "macos")]
            Self::Keychain(id) => {
                let bytes = Zeroizing::new(
                    security_framework::passwords::get_generic_password(
                        "com.jeffersonalvarez.nexterm.agent.v1",
                        &id.to_string(),
                    )
                    .map_err(|_| "Could not read agent key from macOS Keychain")?,
                );
                let mut key = Zeroizing::new([0; 32]);
                if bytes.len() != key.len() {
                    return Err("Invalid NexTerm agent key in macOS Keychain");
                }
                key.copy_from_slice(&bytes);
                Ok((*id, key))
            }
        }
    }
}

fn read_credential(path: &Path) -> Result<(Uuid, Zeroizing<[u8; 32]>), &'static str> {
    // Inspect the opened descriptor, not a prior lookup of the path. A FIFO
    // must not block startup and a final symlink is never followed.
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "Could not open agent credential file")?;
    let meta = file
        .metadata()
        .map_err(|_| "Could not inspect agent credential file")?;
    if !meta.is_file() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err("Unsafe agent credential file (expected an owner-only regular file)");
    }
    let invalid = "Invalid agent credential file";
    let mut raw = Zeroizing::new([0u8; 128]);
    let mut size = 0;
    while size < raw.len() {
        match file.read(&mut raw[size..]) {
            Ok(0) => break,
            Ok(n) => size += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(invalid),
        }
    }
    if size == raw.len() {
        return Err(invalid);
    }
    let text = std::str::from_utf8(&raw[..size]).map_err(|_| invalid)?;
    let (id, encoded) = text
        .trim_end_matches(['\r', '\n'])
        .strip_prefix("nxa1.")
        .and_then(|value| value.split_once('.'))
        .ok_or(invalid)?;
    let id = Uuid::parse_str(id).map_err(|_| invalid)?;
    let mut key = Zeroizing::new([0; 32]);
    if encoded.len() != 43 || BASE64.decode_slice(encoded, &mut *key) != Ok(32) {
        return Err(invalid);
    }
    Ok((id, key))
}

#[derive(Clone)]
pub(super) struct Endpoint {
    pub path: PathBuf,
    pub credential: Credential,
}

#[derive(Default)]
pub(super) struct Agent {
    stream: Option<UnixStream>,
    hosts: HashSet<Uuid>,
}

pub(super) struct Operation {
    pub host: Option<Uuid>,
    pub name: &'static str,
    pub request: Value,
    pub timeout: Duration,
}

impl Endpoint {
    async fn connect(&self) -> Result<UnixStream, &'static str> {
        let parent = self
            .path
            .parent()
            .ok_or("Invalid NexTerm agent socket path")?;
        check_parent(parent, false).map_err(socket_error)?;
        let meta = owned_socket(&self.path).map_err(socket_error)?;
        if meta.mode() & 0o7777 != 0o600 {
            return Err("Unsafe NexTerm agent socket permissions");
        }
        let mut stream = timeout(CONNECT_TIMEOUT, UnixStream::connect(&self.path))
            .await
            .map_err(|_| "Timed out connecting to the NexTerm agent socket")?
            .map_err(socket_error)?;
        check_peer(&stream, uid()).map_err(|_| "NexTerm agent socket peer UID does not match")?;

        let source = self.credential.clone();
        let (id, key) = timeout(AUTH_TIMEOUT, spawn_blocking(move || source.key()))
            .await
            .map_err(|_| "Timed out opening the NexTerm agent credential")?
            .map_err(|_| AUTH_FAILED)??;
        timeout(AUTH_TIMEOUT, authenticate(&mut stream, id, &key))
            .await
            .map_err(|_| "Timed out authenticating with NexTerm")?
            .map_err(|_| AUTH_FAILED)?;
        Ok(stream)
    }
}

fn socket_error(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => MISSING,
        io::ErrorKind::PermissionDenied => "Unsafe NexTerm agent socket path or ownership",
        _ => "Could not connect to the NexTerm agent socket",
    }
}

async fn authenticate(stream: &mut UnixStream, id: Uuid, key: &[u8; 32]) -> io::Result<()> {
    let mut client = [0u8; 32];
    OsRng.try_fill_bytes(&mut client).map_err(|_| invalid())?;
    write_frame(stream, &json!({"type":"auth.start", "version":VERSION, "agent_id":id, "client_nonce":BASE64.encode(client)})).await?;
    let challenge = read_frame(stream, MAX_REQUEST).await?;
    if challenge["type"] != "auth.challenge" {
        return Err(invalid());
    }
    let instance = uuid(&challenge["instance_id"]).ok_or_else(invalid)?;
    let epoch = uuid(&challenge["epoch"]).ok_or_else(invalid)?;
    let server = proof(&challenge["server_nonce"])?;
    let mac = |role: &[u8]| {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts 32-byte keys");
        for bytes in [
            role,
            &VERSION.to_be_bytes(),
            instance.as_bytes(),
            epoch.as_bytes(),
            id.as_bytes(),
            &client,
            &server,
        ] {
            mac.update(bytes);
        }
        mac
    };
    let tag = BASE64.encode(mac(CLIENT).finalize().into_bytes());
    write_frame(stream, &json!({"type":"auth.proof", "proof":tag})).await?;
    let reply = read_frame(stream, MAX_REQUEST).await?;
    if reply["type"] != "auth.ok" {
        return Err(invalid());
    }
    mac(SERVER)
        .verify_slice(&proof(&reply["proof"])?)
        .map_err(|_| invalid())
}

fn proof(field: &Value) -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    let encoded = field.as_str().ok_or_else(invalid)?;
    if encoded.len() != 43 || BASE64.decode_slice(encoded, &mut bytes) != Ok(32) {
        return Err(invalid());
    }
    Ok(bytes)
}

pub(super) fn uuid(value: &Value) -> Option<Uuid> {
    Uuid::parse_str(value.as_str()?).ok()
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid agent frame")
}

async fn read_frame(stream: &mut UnixStream, limit: usize) -> io::Result<Value> {
    let size = stream.read_u32().await? as usize;
    if !(2..=1 + limit).contains(&size) || stream.read_u8().await? != 1 {
        return Err(invalid());
    }
    let mut body = vec![0; size - 1];
    stream.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map_err(|_| invalid())
}

async fn write_frame(stream: &mut UnixStream, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value).map_err(|_| invalid())?;
    if body.len() > MAX_REQUEST {
        return Err(invalid());
    }
    stream.write_u32((body.len() + 1) as u32).await?;
    stream.write_u8(1).await?;
    stream.write_all(&body).await
}

impl Agent {
    pub(super) async fn call(
        &mut self,
        endpoint: &Endpoint,
        mut op: Operation,
    ) -> Result<String, String> {
        if op.host.is_some_and(|host| !self.hosts.contains(&host)) {
            return Err(UNKNOWN_HOST.into());
        }
        let rid = Uuid::new_v4().to_string();
        op.request["type"] = json!("request");
        op.request["rid"] = json!(rid);
        for attempt in 0..=1 {
            let mut stream = match self.stream.take() {
                Some(stream) => stream,
                None => endpoint.connect().await?,
            };
            let reply = timeout(op.timeout, async {
                timeout(AUTH_TIMEOUT, write_frame(&mut stream, &op.request))
                    .await
                    .map_err(|_| io::ErrorKind::TimedOut)??;
                let reply = read_frame(&mut stream, MAX_RESPONSE).await?;
                if reply["type"] != "response" || reply["rid"] != rid {
                    return Err(invalid());
                }
                match (
                    reply.get("result"),
                    reply.get("error").and_then(Value::as_str),
                ) {
                    (Some(result), None) if result.is_object() => Ok(Ok(result.clone())),
                    (None, Some(code)) => Ok(Err(agent_error(code))),
                    _ => Err(invalid()),
                }
            })
            .await;
            match reply {
                Ok(Ok(response)) => {
                    self.stream = Some(stream);
                    let data = response?;
                    return self.text(op.name, data);
                }
                other => {
                    self.hosts.clear();
                    drop(stream);
                    let disconnected = matches!(&other, Ok(Err(e)) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::NotConnected));
                    if disconnected && attempt == 0 {
                        if op.name == "list_hosts" {
                            continue;
                        }
                        // All target aliases die with the connection. Never replay a
                        // target request, even if delivery of the bytes was uncertain.
                        self.stream = endpoint.connect().await.ok();
                        return Err(if op.name == "run_command" {
                            "NexTerm disconnected; command outcome unknown. Call list_hosts again before retrying"
                        } else {
                            "NexTerm disconnected. Call list_hosts again"
                        }.into());
                    }
                    let problem = match other {
                        Err(_) => "NexTerm agent request timed out",
                        Ok(Err(e)) if e.kind() == io::ErrorKind::TimedOut => {
                            "NexTerm agent request timed out"
                        }
                        _ if disconnected => "NexTerm disconnected",
                        _ => "Invalid response from the NexTerm agent socket",
                    };
                    return Err(if op.name == "run_command" {
                        format!("{problem}; command outcome unknown. Call list_hosts again before retrying")
                    } else {
                        problem.into()
                    });
                }
            }
        }
        unreachable!("each attempt resolves or spends the one retry")
    }

    fn text(&mut self, op: &str, data: Value) -> Result<String, String> {
        let invalid = "Invalid response from the NexTerm agent socket";
        if op == "list_hosts" {
            self.hosts = data["hosts"]
                .as_array()
                .and_then(|hosts| hosts.iter().map(|host| uuid(&host["alias"])).collect())
                .ok_or(invalid)?;
        }
        if op == "read_file" {
            return data["text"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid.into());
        }
        Ok(data.to_string())
    }
}

fn agent_error(code: &str) -> String {
    // Never reflect arbitrary error strings or serializer diagnostics into MCP.
    match code {
        "HOST_NOT_GRANTED" => UNKNOWN_HOST.into(),
        "APPROVAL_DENIED"
        | "APPROVAL_EXPIRED"
        | "APPROVAL_MISMATCH"
        | "APPROVAL_UNAVAILABLE"
        | "AUDIT_UNAVAILABLE"
        | "BINARY_FILE"
        | "BUSY"
        | "CANCELED"
        | "DIRECTORY_TOO_LARGE"
        | "FILE_TOO_LARGE"
        | "INTERNAL_ERROR"
        | "INVALID_REQUEST"
        | "NOT_A_FILE"
        | "PROTECTED_HOST"
        | "RATE_LIMITED"
        | "SESSION_CHANGED"
        | "SESSION_GONE"
        | "SFTP_FAILED"
        | "SSH_FAILED"
        | "TIMEOUT"
        | "TOO_MANY_HOSTS"
        | "UNAUTHENTICATED" => {
            format!("NexTerm: {code}")
        }
        _ => "NexTerm rejected the agent request".into(),
    }
}

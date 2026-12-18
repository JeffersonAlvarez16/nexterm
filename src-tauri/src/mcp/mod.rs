//! MCP line-delimited stdio transport for 2026-07-28 and legacy initialization.

mod agent;
mod tools;

use std::{
    ffi::OsString,
    future::{pending, Future},
    io,
    path::{Component, Path, PathBuf},
    pin::Pin,
    time::Duration,
};

use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Stdin, Stdout},
    sync::mpsc,
    time::timeout,
};

use self::{
    agent::{Agent, Credential, Endpoint, Operation},
    tools::Tool,
};

const CURRENT: &str = "2026-07-28";
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const SUPPORTED: [&str; 5] = [CURRENT, LEGACY[0], LEGACY[1], LEGACY[2], LEGACY[3]];
const VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_META: &str = "io.modelcontextprotocol/clientCapabilities";
const MAX_LINE: usize = 64 * 1024;
const MAX_REPLY: usize = 15 * 1024 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(target_os = "macos")]
pub(crate) const USAGE: &str = "Usage: nexterm-mcp [--credential-file <path> | --keychain <agent_id>] [--socket <path>]\nIf no credential option is supplied, NEXTERM_AGENT_CREDENTIAL_FILE must contain the file path.";
#[cfg(not(target_os = "macos"))]
pub(crate) const USAGE: &str = "Usage: nexterm-mcp [--credential-file <path>] [--socket <path>]\nIf no credential option is supplied, NEXTERM_AGENT_CREDENTIAL_FILE must contain the file path.";

pub(crate) struct Config(Endpoint);

impl Config {
    pub(crate) fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self, &'static str> {
        let mut credential = None;
        let mut socket = None;
        while let Some(flag) = args.next() {
            match flag.to_str() {
                Some("--credential-file") if credential.is_none() => {
                    credential = Some(Credential::File(path(args.next().ok_or(USAGE)?)?));
                }
                #[cfg(target_os = "macos")]
                Some("--keychain") if credential.is_none() => {
                    let id = args.next().ok_or(USAGE)?;
                    let id = id
                        .to_str()
                        .and_then(|id| uuid::Uuid::parse_str(id).ok())
                        .ok_or("Invalid agent ID for --keychain")?;
                    credential = Some(Credential::Keychain(id));
                }
                Some("--socket") if socket.is_none() => {
                    socket = Some(path(args.next().ok_or(USAGE)?)?);
                }
                _ => return Err(USAGE),
            }
        }
        let credential = match credential {
            Some(credential) => credential,
            None => Credential::File(path(
                std::env::var_os("NEXTERM_AGENT_CREDENTIAL_FILE").ok_or(USAGE)?,
            )?),
        };
        if matches!(credential, Credential::File(_)) {
            // Validate the owner/mode and parse before starting stdio. Zeroize
            // immediately; each new authenticated link reloads its credential.
            credential.key()?;
        }
        let path = match socket {
            Some(path) => path,
            None => default_socket()?,
        };
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return Err("NexTerm agent socket path must be absolute and must not contain '..'");
        }
        Ok(Self(Endpoint { path, credential }))
    }
}

fn path(arg: OsString) -> Result<PathBuf, &'static str> {
    let path = PathBuf::from(arg);
    if let Ok(relative) = path.strip_prefix(Path::new("~")) {
        return Ok(dirs::home_dir()
            .ok_or("Cannot determine the home directory")?
            .join(relative));
    }
    Ok(path)
}

fn default_socket() -> Result<PathBuf, &'static str> {
    let config: Value = serde_json::from_str(include_str!("../../tauri.conf.json"))
        .map_err(|_| "Invalid NexTerm app configuration")?;
    let identifier = config["identifier"]
        .as_str()
        .ok_or("Missing NexTerm app identifier")?;
    let data = dirs::data_dir().ok_or("Cannot determine the NexTerm data directory")?;
    crate::endpoint::socket_path_named(&data.join(identifier), "agent.sock")
        .map_err(|_| "Invalid NexTerm agent socket path")
}

#[derive(Default, PartialEq, Eq)]
enum Legacy {
    #[default]
    New,
    Initializing,
    Ready,
}

fn server_info() -> Value {
    json!({"name":"nexterm-mcp", "version":env!("CARGO_PKG_VERSION")})
}

#[derive(Clone, Copy)]
enum RpcError {
    Parse,
    Request,
    Method,
    Params,
    UnknownTool,
}

impl RpcError {
    fn reply(self, id: Value) -> Value {
        let (code, message) = match self {
            Self::Parse => (-32700, "Parse error"),
            Self::Request => (-32600, "Invalid Request"),
            Self::Method => (-32601, "Method not found"),
            Self::Params => (-32602, "Invalid params"),
            Self::UnknownTool => (-32602, "Unknown tool"),
        };
        json!({"jsonrpc":"2.0", "id":id, "error":{"code":code, "message":message}})
    }
}

fn result(id: Value, mut data: Value, current: bool) -> Value {
    if current {
        data["resultType"] = json!("complete");
    }
    json!({"jsonrpc":"2.0", "id":id, "result":data})
}

fn tool_result(id: Value, output: Result<String, String>, current: bool) -> Value {
    let is_error = output.is_err();
    let text = output.unwrap_or_else(|message| message);
    result(
        id,
        json!({"content":[{"type":"text", "text":text}], "isError":is_error}),
        current,
    )
}

struct Call {
    id: Value,
    current: bool,
    op: Operation,
}

#[allow(clippy::large_enum_variant)] // Own the request data once, without another allocation.
enum Action {
    Reply(Value),
    Call(Call),
    Cancel(Value),
    Ignore,
}

fn valid_id(id: &Value) -> bool {
    id.is_string() || id.is_i64() || id.is_u64()
}

fn handle(mut msg: Value, legacy: &mut Legacy) -> Action {
    if msg["jsonrpc"] != "2.0" || msg.get("id").is_some_and(|id| !valid_id(id)) {
        return Action::Reply(RpcError::Request.reply(Value::Null));
    }
    let params = msg.get_mut("params").map(Value::take);
    let Some(method) = msg["method"].as_str() else {
        return Action::Reply(RpcError::Request.reply(Value::Null));
    };
    let Some(id) = msg.get("id").cloned() else {
        return match method {
            "notifications/initialized" if *legacy == Legacy::Initializing => {
                *legacy = Legacy::Ready;
                Action::Ignore
            }
            "notifications/cancelled" => params
                .and_then(|mut value| value.get_mut("requestId").map(Value::take))
                .filter(valid_id)
                .map_or(Action::Ignore, Action::Cancel),
            _ => Action::Ignore,
        };
    };
    let mut params = params.unwrap_or_else(|| json!({}));
    if !params.is_object() {
        return Action::Reply(RpcError::Params.reply(id));
    }
    let capabilities = json!({"tools":{}});
    if method == "initialize" {
        let Some(requested) = params["protocolVersion"].as_str() else {
            return Action::Reply(RpcError::Params.reply(id));
        };
        let info = &params["clientInfo"];
        if *legacy != Legacy::New
            || !params["capabilities"].is_object()
            || !info["name"].is_string()
            || !info["version"].is_string()
        {
            return Action::Reply(RpcError::Params.reply(id));
        }
        *legacy = Legacy::Initializing;
        let version = if LEGACY.contains(&requested) {
            requested
        } else {
            LEGACY[0]
        };
        return Action::Reply(result(
            id,
            json!({"protocolVersion":version,"capabilities":capabilities,"serverInfo":server_info()}),
            false,
        ));
    }
    let meta = &params["_meta"];
    let current =
        method == "server/discover" || *legacy == Legacy::New || meta.get(VERSION_META).is_some();
    if current {
        let Some(version) = meta[VERSION_META]
            .as_str()
            .filter(|_| meta[CAPABILITIES_META].is_object())
        else {
            return Action::Reply(RpcError::Params.reply(id));
        };
        if version != CURRENT {
            return Action::Reply(json!({"jsonrpc":"2.0", "id":id, "error":{
                "code":-32022, "message":"Unsupported protocol version",
                "data":{"supported":SUPPORTED, "requested":version}
            }}));
        }
    } else if *legacy != Legacy::Ready && method != "ping" {
        return Action::Reply(RpcError::Request.reply(id));
    }
    let reply = match method {
        "server/discover" => result(
            id,
            json!({
                "supportedVersions":SUPPORTED, "capabilities":capabilities,
                "_meta":{"io.modelcontextprotocol/serverInfo":server_info()},
                "ttlMs":3600000, "cacheScope":"public"
            }),
            true,
        ),
        "ping" => result(id, json!({}), current),
        "tools/list" if params.get("cursor").is_none() => {
            let mut data = tools::list();
            if current {
                data["ttlMs"] = json!(3600000);
                data["cacheScope"] = json!("public");
            }
            result(id, data, current)
        }
        "tools/list" => RpcError::Params.reply(id),
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return Action::Reply(RpcError::Params.reply(id));
            };
            let Some(tool) = Tool::named(name) else {
                return Action::Reply(RpcError::UnknownTool.reply(id));
            };
            let args = params
                .get_mut("arguments")
                .map_or_else(|| json!({}), Value::take);
            if !args.is_object() {
                return Action::Reply(RpcError::Params.reply(id));
            }
            match tool.operation(args) {
                Ok(op) => return Action::Call(Call { id, current, op }),
                Err(message) => tool_result(id, Err(message.into()), current),
            }
        }
        _ => RpcError::Method.reply(id),
    };
    Action::Reply(reply)
}

type Work = Pin<Box<dyn Future<Output = (Agent, Value)>>>;

async fn wait_active(active: &mut Option<(Value, Work)>) -> (Agent, Value) {
    match active {
        Some((_, work)) => work.await,
        None => pending().await,
    }
}

pub(crate) async fn serve(Config(endpoint): Config) -> io::Result<()> {
    let (send, mut input) = mpsc::channel(4);
    tokio::spawn(read_lines(tokio::io::stdin(), send));
    let mut stdout = tokio::io::stdout();
    let mut legacy = Legacy::New;
    let mut agent = Agent::default();
    let mut active = None;
    loop {
        let reply = tokio::select! {
            biased;
            (next, reply) = wait_active(&mut active) => {
                active = None;
                agent = next;
                reply
            }
            line = input.recv() => match line {
                None => return Ok(()),
                Some(Err(error)) => return Err(error),
                Some(Ok(bytes)) => {
                    let msg = bytes.as_deref().and_then(|bytes| serde_json::from_slice(bytes).ok());
                    match msg.map_or_else(|| Action::Reply(RpcError::Parse.reply(Value::Null)), |msg| handle(msg, &mut legacy)) {
                        Action::Reply(reply) => reply,
                        Action::Ignore => continue,
                        Action::Cancel(id) => {
                            if active.as_ref().is_some_and(|(pending, _)| pending == &id) {
                                // Dropping the in-flight socket cancels on the backend too.
                                active = None;
                            }
                            continue;
                        }
                        Action::Call(call) if active.is_some() => {
                            tool_result(call.id, Err("Another NexTerm tool call is in progress".into()), call.current)
                        }
                        Action::Call(Call { id, current, op }) => {
                            let mut agent = std::mem::take(&mut agent);
                            let endpoint = endpoint.clone();
                            let pending_id = id.clone();
                            active = Some((pending_id, Box::pin(async move {
                                let output = agent.call(&endpoint, op).await;
                                (agent, tool_result(id, output, current))
                            })));
                            continue;
                        }
                    }
                }
            }
        };
        write_reply(&mut stdout, reply).await?;
    }
}

// The buffered reader is owned by one task so a ping or completed operation
// cannot interrupt a partially read JSON line. Overlong lines are drained.
async fn read_lines(stdin: Stdin, output: mpsc::Sender<io::Result<Option<Vec<u8>>>>) {
    let mut stdin = BufReader::new(stdin);
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let available = match stdin.fill_buf().await {
            Ok([]) => {
                if oversized || !line.is_empty() {
                    let _ = output.send(Ok(None)).await;
                }
                return;
            }
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = output.send(Err(error)).await;
                return;
            }
        };
        let newline = available.iter().position(|byte| *byte == b'\n');
        let size = newline.unwrap_or(available.len());
        if !oversized && line.len() + size <= MAX_LINE {
            line.extend_from_slice(&available[..size]);
        } else {
            oversized = true;
        }
        stdin.consume(size + usize::from(newline.is_some()));
        if newline.is_some() {
            let bytes = std::mem::take(&mut line);
            if output
                .send(Ok((!oversized).then_some(bytes)))
                .await
                .is_err()
            {
                return;
            }
            oversized = false;
        }
    }
}

async fn write_reply(stdout: &mut Stdout, reply: Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(&reply)?;
    if bytes.len() > MAX_REPLY {
        let reply = json!({"jsonrpc":"2.0", "id":reply["id"], "error":{
            "code":-32603, "message":"MCP response exceeds the message limit"
        }});
        bytes = serde_json::to_vec(&reply)?;
    }
    bytes.push(b'\n');
    timeout(WRITE_TIMEOUT, async {
        stdout.write_all(&bytes).await?;
        stdout.flush().await
    })
    .await
    .map_err(|_| io::ErrorKind::TimedOut)?
}

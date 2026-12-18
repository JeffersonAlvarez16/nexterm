use std::time::Duration;

use serde_json::{json, Value};

use super::agent::{uuid, Operation, UNKNOWN_HOST};

const INVALID_ARGS: &str = "Invalid tool arguments";
const MAX_TEXT: usize = 4096;
const DEFAULT_TIMEOUT: u64 = 60;
const MAX_TIMEOUT: u64 = 600;
// Backend approvals last 120 seconds. Allow another 10 seconds for transport
// and final auditing, in addition to the operation's own execution budget.
const APPROVAL_AND_IO: u64 = 130;

#[derive(Clone, Copy)]
pub(super) enum Tool {
    ListHosts,
    RunCommand,
    ListDir,
    ReadFile,
}

const TOOLS: [Tool; 4] = [
    Tool::ListHosts,
    Tool::RunCommand,
    Tool::ListDir,
    Tool::ReadFile,
];

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::ListHosts => "list_hosts",
            Self::RunCommand => "run_command",
            Self::ListDir => "list_dir",
            Self::ReadFile => "read_file",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::ListHosts => "List live SSH sessions granted to this agent. Use the returned alias as host in other tools.",
            Self::RunCommand => "Run a non-interactive command on a granted non-protected session, subject to NexTerm approval. Returns masked stdout, stderr and exit status.",
            Self::ListDir => "List a directory on a granted session, subject to NexTerm approval.",
            Self::ReadFile => "Read a regular UTF-8 file on a granted session, subject to NexTerm approval. Returns masked text.",
        }
    }

    fn target(self) -> Option<&'static str> {
        match self {
            Self::ListHosts => None,
            Self::RunCommand => Some("command"),
            Self::ListDir | Self::ReadFile => Some("path"),
        }
    }

    pub(super) fn named(name: &str) -> Option<Self> {
        TOOLS.into_iter().find(|tool| tool.name() == name)
    }

    pub(super) fn operation(self, args: Value) -> Result<Operation, &'static str> {
        let args = args.as_object().ok_or(INVALID_ARGS)?;
        let name = self.name();
        let mut request = json!({"op":name});
        let mut budget = APPROVAL_AND_IO;
        let host = if let Some(key) = self.target() {
            let host_arg = args.get("host").ok_or(INVALID_ARGS)?;
            let host_text = argument_text(Some(host_arg))?;
            if host_text.trim().is_empty() {
                return Err(INVALID_ARGS);
            }
            let host = uuid(host_arg);
            let text = argument_text(args.get(key))?;
            // A non-UUID string can be a mistaken host label. Complete
            // argument validation before reporting it as an unknown alias.
            request["alias"] = host.map_or_else(|| host_arg.clone(), |alias| json!(alias));
            request[key] = json!(text);
            // Escaping control characters can push a valid UTF-8 string over
            // the 16 KiB socket request limit. Reserve room for type/rid.
            if request.to_string().len() > 16 * 1024 - 128 {
                return Err(INVALID_ARGS);
            }
            if matches!(self, Self::RunCommand) {
                let timeout = if let Some(value) = args.get("timeout_secs") {
                    let value = value.as_u64().ok_or(INVALID_ARGS)?;
                    if !(1..=MAX_TIMEOUT).contains(&value) {
                        return Err(INVALID_ARGS);
                    }
                    request["timeout_secs"] = json!(value);
                    value
                } else {
                    DEFAULT_TIMEOUT
                };
                if args.len() != 2 + usize::from(args.contains_key("timeout_secs")) {
                    return Err(INVALID_ARGS);
                }
                budget += timeout;
            } else {
                if args.len() != 2 {
                    return Err(INVALID_ARGS);
                }
                budget += 60;
            }
            Some(host.ok_or(UNKNOWN_HOST)?)
        } else {
            if !args.is_empty() {
                return Err(INVALID_ARGS);
            }
            budget = 10;
            None
        };
        Ok(Operation {
            host,
            name,
            request,
            timeout: Duration::from_secs(budget),
        })
    }

    fn definition(self) -> Value {
        let mut properties = json!({});
        let mut required = Vec::new();
        if let Some(key) = self.target() {
            properties["host"] = json!({"type":"string", "minLength":1, "maxLength":MAX_TEXT, "description":"Current UUID alias returned by list_hosts, not the host name"});
            properties[key] = json!({"type":"string", "minLength":1, "maxLength":MAX_TEXT});
            required.extend(["host", key]);
        }
        let read_only = !matches!(self, Self::RunCommand);
        if !read_only {
            properties["timeout_secs"] = json!({"type":"integer", "minimum":1, "maximum":MAX_TIMEOUT, "default":DEFAULT_TIMEOUT});
        }
        json!({
            "name": self.name(),
            "description": self.description(),
            "inputSchema": {"type":"object", "properties":properties, "required":required, "additionalProperties":false},
            "annotations": {"readOnlyHint":read_only, "openWorldHint":true}
        })
    }
}

fn argument_text(value: Option<&Value>) -> Result<&str, &'static str> {
    let text = value.and_then(Value::as_str).ok_or(INVALID_ARGS)?;
    if text.is_empty() || text.len() > MAX_TEXT || text.contains('\0') {
        return Err(INVALID_ARGS);
    }
    Ok(text)
}

pub(super) fn list() -> Value {
    json!({"tools":TOOLS.map(Tool::definition)})
}

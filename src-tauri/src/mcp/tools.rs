use std::time::Duration;

use serde_json::{json, Value};

use super::agent::{uuid, Operation};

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

    pub(super) fn operation(self, args: Value) -> Option<Operation> {
        let args = args.as_object()?;
        let name = self.name();
        let mut request = json!({"op":name});
        let mut budget = APPROVAL_AND_IO;
        let host = if let Some(key) = self.target() {
            let host = uuid(args.get("host")?)?;
            let text = args.get(key)?.as_str()?;
            if text.is_empty() || text.len() > MAX_TEXT || text.contains('\0') {
                return None;
            }
            request["alias"] = json!(host);
            request[key] = json!(text);
            // Escaping control characters can push a valid UTF-8 string over
            // the 16 KiB socket request limit. Reserve room for type/rid.
            if request.to_string().len() > 16 * 1024 - 128 {
                return None;
            }
            if matches!(self, Self::RunCommand) {
                let timeout = if let Some(value) = args.get("timeout_secs") {
                    let value = value.as_u64()?;
                    if !(1..=MAX_TIMEOUT).contains(&value) {
                        return None;
                    }
                    request["timeout_secs"] = json!(value);
                    value
                } else {
                    DEFAULT_TIMEOUT
                };
                if args.len() != 2 + usize::from(args.contains_key("timeout_secs")) {
                    return None;
                }
                budget += timeout;
            } else {
                if args.len() != 2 {
                    return None;
                }
                budget += 60;
            }
            Some(host)
        } else {
            if !args.is_empty() {
                return None;
            }
            budget = 10;
            None
        };
        Some(Operation {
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
            properties["host"] = json!({"type":"string", "format":"uuid", "description":"Current alias from list_hosts"});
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

pub(super) fn list() -> Value {
    json!({"tools":TOOLS.map(Tool::definition)})
}

# Local AI agent access (v1)

## Backend design

- `app_data_dir()/remote/agent.sock` is a sibling of the experimental phone socket. The agent listener can run in macOS release builds; enabling it does not enable phone access. Like the phone socket, it uses an owner-only directory (`0700`), socket (`0600`), kernel peer UID check and ownership-checked stale socket cleanup. There is no TCP fallback. Before sending a proof, clients should check the path, socket owner/mode and the desktop's kernel peer UID.
- `app_data_dir()/agents.json` (mode `0600`) stores agent metadata, granted profile UUIDs, command rules, the enable preference and the kill switch. Access defaults off. Every 32-byte random key is stored in macOS Keychain under service `com.jeffersonalvarez.nexterm.agent.v1`, account `<agent_id>`; there is no plaintext key fallback. Enrollment returns `nxa1.<agent_id>.<base64url key>` once. Store it only in an owner-only file or Keychain, not in arguments, environment variables, logs or chat. Disabling access preserves enrollment. Kill overrides the enable preference across restarts. Update disconnects that identity's connections; revoke also removes its grant and key. Disable, kill, update and revoke cancel affected in-flight approvals and operations.
- The app resolves aliases, permissions and current profile classification locally. Only explicitly granted live SSH sessions appear in `list_hosts`. Development and staging are non-protected; production and unclassified profiles are protected. Protected hosts forbid command execution and require desktop approval for each file/directory read. On non-protected hosts, commands require approval unless the allowlist matches. There are no new SSH connections, PTYs, agent-forwarding requests or file writes in this API.
- The main window receives `agent-approval-request` with `request_id`, `agent_name`, `host` (profile label), `operation`, `target` (exact command/path), and `expires_at` (UTC). Decisions expire in 120 seconds and are one-shot. The backend hashes the agent UUID, profile UUID, operation and exact target (no path or command normalization), and checks the request and live session again at execution. UI rendering must treat the exact text as untrusted and never log it.
- One shared audit log at `app_data_dir()/remote/agent-audit.jsonl` records each authenticated request's decision and outcome. A `STARTED` entry must be durable before a target operation can run; its final outcome uses the same audit request ID. A missing final entry means the outcome is unknown. The log and responses mask known secret patterns. The log includes the full masked command/path, result metadata and a masked output excerpt.

## Agent socket protocol

Frames consist of a four-byte big-endian length (including the kind byte), kind `1`, and a UTF-8 JSON body. The body limit is 16 KiB inbound and 7 MiB outbound. Handshakes and writes have a five-second timeout. An authenticated socket is sequential: do not send a new frame before its response. Pipelining or disconnect abandons the outstanding request. Up to 32 peers can connect, with 30 requests per rolling minute and four concurrent target operations per agent across connections. Idle links expire after 120 seconds.

1. Client: `auth.start` with `version: 1`, `agent_id`, and `client_nonce`.
2. Server: `auth.challenge` with `instance_id`, `epoch`, and `server_nonce`.
3. Client: `auth.proof` with `proof`; server: `auth.ok` with its own `proof`. A failure yields `{"type":"error","error":"UNAUTHENTICATED"}` and closes the connection.

Nonces (32 random bytes each) and MACs use base64url without padding. Each proof is HMAC-SHA-256 over the role prefix `nexterm-v1/agent/client\0` or `nexterm-v1/agent/server\0` (terminal NUL), then the canonical transcript: version (4 big-endian bytes), instance UUID, epoch UUID, agent UUID (16 raw bytes each), client nonce, server nonce. Verify the server proof before sending requests. The credential never goes on the wire.

Each operation is a `request` frame with `rid` (a nonempty string of at most 128 UTF-8 bytes), `op`, and the fields below. A `response` echoes `rid` with `result` or an `error` code. An alias is an opaque UUID scoped to this connection.

| `op` | Request fields | `result` |
| --- | --- | --- |
| `list_hosts` | None | `hosts`: entries with `alias`, `profile_name`, `protected`. |
| `run_command` | `alias`, `command`, optional `timeout_secs` (1–600, default 60), optional `output_cap_bytes` (1–1,048,576, default 262,144). | Separate `stdout`, `stderr`, `exitCode`, `exitSignal`, `stdoutTruncated`, `stderrTruncated`. Returned stdout/stderr share the UTF-8 byte budget, stdout first. |
| `list_dir` | `alias`, `path` | `entries`: masked `name`, `kind`, `size`. At most 4,096 entries and 256 KiB of serialized entries; larger results are refused. |
| `read_file` | `alias`, `path` | `text`: masked UTF-8. Refuses files larger than 1 MiB, non-regular files, invalid UTF-8 or embedded NUL. |

Paths and commands are nonempty, at most 4,096 UTF-8 bytes and cannot contain NUL. SFTP uses the target account's permissions, not a NexTerm sandbox; the server resolves relative paths, `..` and links. SSH command execution is non-interactive on a separate channel of the existing connection. Closing an SSH channel stops NexTerm from collecting output; it cannot guarantee the target stops a process it already started or undo earlier side effects.

Representative errors include `INVALID_REQUEST`, `HOST_NOT_GRANTED`, `PROTECTED_HOST`, `SESSION_GONE`, `SESSION_CHANGED`, `APPROVAL_DENIED`, `APPROVAL_EXPIRED`, `RATE_LIMITED`, `BUSY`, `TIMEOUT`, `FILE_TOO_LARGE`, `BINARY_FILE`, and `AUDIT_UNAVAILABLE`. Remote error text is not passed through.

## Main-window Tauri API

| Command | JavaScript arguments | Result |
| --- | --- | --- |
| `agent_create` | `name`, `hosts`, `allowlist` | `{agent_id, credential}` |
| `agent_update` | `agentId`, `update: {name, hosts, allowlist, enabled}` | None |
| `agent_revoke` | `agentId` | None |
| `agent_list` | None | `{enabled, kill_switch, agents}` (metadata only) |
| `agent_access_enabled` | Optional `enabled`; omit it to query | `{enabled, kill_switch}` |
| `agents_kill_switch` | `on` | None |
| `agent_approval_respond` | `requestId`, `approve` | None; unknown, used or expired IDs fail |

`hosts` is an array of profile UUIDs, not hostnames or client-provided protection flags. An allowlist rule is `{"kind":"exact","pattern":"git status"}` or `{"kind":"prefix","pattern":"git status *"}`. Prefix rules validate syntax, not the executable's behavior. Prefer exact rules. The UI and stdio MCP client are separate work.

## Security limits

Not handing out SSH keys does not prevent an agent from reading secrets that the SSH user can read. Use least-privilege SSH users on the servers. Redaction is defense in depth; arbitrary, obfuscated or split secrets may not be recognizable. Malware running as the same macOS user is out of scope. If persisting a kill, disable or revoke reports an error, the current app still blocks the relevant access; check that disk settings or Keychain changes have been saved before relying on them after restart.

# Local AI agent access (v1)

## Backend design

- `app_data_dir()/remote/agent.sock` is a sibling of the experimental phone socket. The agent listener can run in macOS release builds; enabling it does not enable phone access. Like the phone socket, it uses an owner-only directory (`0700`), socket (`0600`), kernel peer UID check and ownership-checked stale socket cleanup. There is no TCP fallback. Before sending a proof, clients should check the path, socket owner/mode and the desktop's kernel peer UID.
- `app_data_dir()/agents.json` (mode `0600`) stores agent metadata, granted profile UUIDs, command rules, the enable preference and the kill switch. Access defaults off. Every 32-byte random key is stored in the legacy macOS login Keychain under service `com.jeffersonalvarez.nexterm.agent.v1`, account `<agent_id>`, with the label `NexTerm agent access key` for new enrollments. The app has no plaintext key fallback. Enrollment returns `nxa1.<agent_id>.<base64url key>` once. Store it only in an owner-only file or Keychain, not in arguments, environment variables, logs or chat. Disabling access preserves enrollment. Kill overrides the enable preference across restarts. Update disconnects that identity's connections; revoke also removes its grant and key. Disable, kill, update and revoke cancel affected in-flight approvals and operations.
- For every operation the backend checks that global access is enabled, the kill switch is off, and the authenticated agent still exists and is enabled in the live registry. It rechecks before target execution, including after an approval. The app resolves aliases, permissions and current profile classification locally. Only explicitly granted live SSH sessions appear in `list_hosts`. Development and staging are non-protected; production and unclassified profiles are protected. Protected hosts forbid command execution and require desktop approval for each file/directory read. On non-protected hosts, commands require approval unless the allowlist matches. There are no new SSH connections, PTYs, agent-forwarding requests or file writes in this API.
- The main window receives `agent-approval-request` with `request_id`, `agent_name`, `host` (profile label), `profile_id` (UUID), `protected` (boolean), `operation`, `target` (exact command/path), and `expires_at` (UTC). The backend resolves `profile_id` and `protected` using the live profile when creating the approval, not values supplied by the agent. Decisions expire in 120 seconds and are one-shot. The backend hashes the agent UUID, profile UUID, operation and exact target (no path or command normalization), and checks the request and live session again at execution. UI rendering must treat the exact text as untrusted and never log it.
- One shared audit log at `app_data_dir()/remote/agent-audit.jsonl` records each authenticated request's decision and outcome. Protocol rejections use decision `rejected` and a fixed request kind: `malformed_request`, `unknown_operation`, `oversized_frame` or `auth_failure`. These entries omit raw frame content, client request IDs, commands/paths, and authentication material. Before authentication, `agent_id` and `agent_name` are empty; the log does not attribute failed proofs to the claimed identity. A `STARTED` entry must be durable before a target operation can run; its final outcome uses the same audit request ID. A missing final entry means the outcome is unknown. The log and responses mask known secret patterns. The log includes the full masked command/path, result metadata and a masked output excerpt.

## Agent socket protocol

Frames consist of a four-byte big-endian length (including the kind byte), kind `1`, and a UTF-8 JSON body. The body limit is 16 KiB inbound and 7 MiB outbound. Handshakes and writes have a five-second timeout. An authenticated socket is sequential: do not send a new frame before its response. Pipelining or disconnect abandons the outstanding request. Up to 32 peers can connect, with 30 requests per rolling minute and four concurrent target operations per agent across connections. Idle links expire after 120 seconds.

1. Client: `auth.start` with `version: 1`, `agent_id`, and `client_nonce`.
2. Server: `auth.challenge` with `instance_id`, `epoch`, and `server_nonce`.
3. Client: `auth.proof` with `proof`; server: `auth.ok` with its own `proof`. A failure yields `{"type":"error","error":"UNAUTHENTICATED"}` and closes the connection.

Nonces (32 random bytes each) and MACs use base64url without padding. Each proof is HMAC-SHA-256 over the role prefix `nexterm-v1/agent/client\0` or `nexterm-v1/agent/server\0` (terminal NUL), then the canonical transcript: version (4 big-endian bytes), instance UUID, epoch UUID, agent UUID (16 raw bytes each), client nonce, server nonce. Verify the server proof before sending requests. The credential never goes on the wire.

Each operation is a `request` frame with `rid` (a nonempty string of at most 128 UTF-8 bytes), `op`, and the fields below. A `response` echoes `rid` with `result` or an `error` code. A malformed request with a valid `rid`, or an unknown operation, normally gets `INVALID_REQUEST`. The server closes the connection if it cannot decode the frame, the declared size exceeds the limit, or the request ID is missing or invalid. An alias is an opaque UUID scoped to this connection.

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
| `agent_audit_recent` | `limit`, optional `agent_id` (UUID; snake case) | `AuditRecord[]`, newest first, optionally filtered by agent. `limit: 0` returns `[]`. |
| `agent_access_enabled` | Optional `enabled`; omit it to query | `{enabled, kill_switch}` |
| `agents_kill_switch` | `on` | None |
| `agent_approval_respond` | `requestId`, `approve` | None; unknown, used or expired IDs fail |

`hosts` is an array of profile UUIDs, not hostnames or client-provided protection flags. An allowlist rule is `{"kind":"exact","pattern":"git status"}` or `{"kind":"prefix","pattern":"git status *"}`. Prefix rules validate syntax, not the executable's behavior. Prefer exact rules.

## Setup for agents

Open **Agents** from the sidebar, or choose **Agent access** in Settings. The Agents screen opens in the main workspace; pending approval dialogs stay on top. On an approval’s initial focus, Enter denies the request, as does Escape.

NexTerm must be running on the same Mac as the MCP client, with agent access enabled, a separate identity enrolled for that client, and live SSH sessions for its explicitly granted profiles. Enable access and grant the minimum set of hosts and exact command rules in NexTerm. Approve requests on the desktop only after checking the agent, host and exact command or path. An approval applies to one request, not future calls. Protected and unclassified hosts prohibit commands and require approval for each read.

### Install and store the credential

Tauri bundles the native Cargo binary at `/Applications/NexTerm.app/Contents/MacOS/nexterm-mcp`, alongside the main executable and `nexterm-remote-bridge`. No `bundle.externalBin` or separate install is needed. The macOS release workflow checks that the bundled MCP executable contains both Apple Silicon and Intel slices and has a Developer ID Application signature.

Agent access is supported only on macOS. Linux and Windows retain Tauri's default Cargo binary packaging, but NexTerm does not expose the agent listener there; `nexterm-mcp.exe` is an unsupported-platform stub on Windows. For source testing on macOS, build `cargo build --manifest-path src-tauri/Cargo.toml --bin nexterm-mcp` and point your client to `src-tauri/target/debug/nexterm-mcp`. The MCP executable does not start or host the NexTerm UI.

Replace `<name>` in the examples before running them. On macOS, copy the one-time enrollment credential from NexTerm to the local clipboard, then save it to a new owner-only file without typing the secret into a command or printing it:

```sh
(
  umask 077
  mkdir -p "$HOME/.config/nexterm/agents" &&
  chmod 700 "$HOME/.config/nexterm/agents" &&
  set -C &&
  pbpaste > "$HOME/.config/nexterm/agents/<name>.cred"
)
```

The new file has mode `0600`; this command refuses to overwrite an existing file. Clear the clipboard after saving it (`pbcopy </dev/null`), and avoid clipboard history or sync while handling the credential. If using an existing credential file, make sure it is owned by your user, has mode `0600`, and has no ACL granting access to other users. The MCP process rejects files owned by a different user, files with any group/other permission bits, symlinks and non-regular files.

Use the recommended `--credential-file <path>` option or set `NEXTERM_AGENT_CREDENTIAL_FILE` to the **path**, never the credential. On macOS, `--keychain <agent_id>` remains an alternative: it looks up the enrolled key in the legacy login Keychain, and macOS may prompt before allowing the MCP binary to read the item. Neither the credential nor SSH passwords or keys belong in MCP config, environment variables, arguments, logs or chat.

### Claude Code

```sh
claude mcp add nexterm -- /Applications/NexTerm.app/Contents/MacOS/nexterm-mcp --credential-file ~/.config/nexterm/agents/<name>.cred
```

### Codex (`~/.codex/config.toml`)

```toml
[mcp_servers.nexterm]
command = "/Applications/NexTerm.app/Contents/MacOS/nexterm-mcp"
args = ["--credential-file", "~/.config/nexterm/agents/<name>.cred"]
tool_timeout_sec = 780
```

### Gentle Shell / pi (`~/.pi/agent/mcp.json`)

Merge this entry into your user-level MCP configuration, then run `pi mcp list` or reload the session:

```json
{
  "mcpServers": {
    "nexterm": {
      "command": "/Applications/NexTerm.app/Contents/MacOS/nexterm-mcp",
      "args": ["--credential-file", "~/.config/nexterm/agents/<name>.cred"],
      "timeout": 780
    }
  }
}
```

### Other MCP clients (generic stdio JSON)

```json
{
  "mcpServers": {
    "nexterm": {
      "command": "/Applications/NexTerm.app/Contents/MacOS/nexterm-mcp",
      "args": ["--credential-file", "~/.config/nexterm/agents/<name>.cred"]
    }
  }
}
```

The server supports MCP `2026-07-28` discovery and per-request versioning, plus `initialize` negotiation for older clients. If a client times out before you can approve a request, increase its tool timeout. Approval can take up to 120 seconds, plus the operation's own time budget (up to 600 seconds for a command). Claude Code's `MCP_TOOL_TIMEOUT` is in milliseconds (for example `780000`). The server bounds requests and output and runs one target call at a time per MCP process.

Call `list_hosts` first and pass its current `alias` as `host` to `run_command`, `list_dir` or `read_file`. A missing socket reports `Agent access is disabled in NexTerm, or NexTerm is not running`. By default the socket is `~/Library/Application Support/com.jeffersonalvarez.nexterm/remote/agent.sock`; use `--socket <absolute-path>` to override it. After reconnecting, call `list_hosts` again; aliases cannot be carried across sockets. A disconnected command is never replayed automatically. Check the result on the host or in the audit log before deciding whether to repeat it.

## Security limits

The legacy login Keychain does not sync these items via iCloud Keychain; the app does not set the synchronizable flag. It cannot enforce `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` on this store, so screen lock is not an agent-access control. Disable agent access or use the kill switch to close active links. Once the app and MCP binary are signed with an Apple team ID, the planned hardening is to use the Data Protection Keychain with a shared access group, explicit non-synchronizability, and `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`.

Not handing out SSH keys does not prevent an agent from reading secrets that the SSH user can read. Use least-privilege SSH users on the servers. Redaction is defense in depth; arbitrary, obfuscated or split secrets may not be recognizable. Malware running as the same macOS user is out of scope. If persisting a kill, disable or revoke reports an error, the current app still blocks the relevant access; check that disk settings or Keychain changes have been saved before relying on them after restart.

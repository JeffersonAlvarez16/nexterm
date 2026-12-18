# Secure AI agent access to NexTerm SSH sessions

Branch `feat/agent-access` (from main f229019). AI coding agents (Claude Code, Codex, Gentle Shell/pi, any MCP client) use NexTerm's SSH sessions through a local MCP server; SSH keys and passwords never leave NexTerm, and NexTerm enforces every permission.

## Specs

- S1 (user, verbatim): "quiero una integracion para que un agente de AI como codex, claude o cualquiera puesa usar con permisos y todas las seguridades para no darles a los agentes las llaves ssh"
- S2 (user choice — capabilities v1): "Ver sesiones conectadas", "Ejecutar comandos (run_command)", "Leer archivos y listar carpetas". No write/upload/download in v1.
- S3 (user choice — approvals): "Según reglas: allowlist de comandos sin aprobación, el resto con aprobación".
- S4 (user choice — production): "Solo lectura y siempre con aprobación". Interpretation: on protected/production sessions only read operations (list dir, read file) are possible, each requiring desktop approval; run_command is denied there in v1.
- S5 (user choice — hosts): "Solo los que yo elija por agente (lista explícita)". Deny by default.
- S6 (user choice — agents): "Claude Code, Codex, Gentle Shell / pi, Otros MCP" → standard stdio MCP server plus setup snippets for each.
- S7 (user choice — audit): "Registrar comando completo + resultado (con secretos enmascarados)".
- S8 (user choice — extra fixes): "Cancelar listado de respaldo SFTP", "Liberar canal retenido sin respuesta", "Sobrescritura SFTP segura sin posix-rename", "Validar @cert-authority", "Aviso de permisos en exportación".
- S9 (agreed design): architecture `agent → nexterm-mcp (stdio) → local control socket (0600, peer UID, challenge/response with a per-agent key, revocable) → NexTerm policy engine (+ desktop approval + audit) → existing SSH session`. Authorization is enforced in the NexTerm backend, never trusted to the MCP wrapper. Agent credentials are per agent, revocable, never printed in MCP responses, args or env of the agent. Global kill switch and per-agent revoke cancel in-flight work. Agent access is off by default and must be explicitly enabled by the user. Command execution uses the existing non-interactive exec path (`src-tauri/src/ssh/exec.rs`: timeout, output cap) — never a PTY. Approvals show agent, host, exact command/path, are one-shot, expire, and are bound to the exact request (no change between approval and execution). Output returned to agents and stored in audit has known secret patterns masked.
- S10 (agreed limits, documented to the user): not giving SSH keys does not stop an agent from reading secrets the SSH user can read; least-privilege SSH users on servers are recommended. Malware running as the same macOS user is out of scope (same as phone remote control).

## Tasks

- T1 — S2–S5, S9 — worker: agent policy engine — commit 035e666 (9 tests, 86 bypass inputs rejected); verify GREEN (caveat: prefix rules are syntax-only; prefer exact rules)
- T2 — S7, S9 — worker: audit log — commit 035e666 (8 tests, 59 masking cases); verify GREEN (masking is defense in depth; one AuditLog instance per path)
- T3 — S8 — worker: the five extra fixes — pending
- T4 — S1, S9 — worker: agent identities and credentials (enroll, store, challenge/response over the control socket, revoke, kill switch, enable toggle incl. release builds) — pending
- T5 — S2–S4, S9 — worker: agent operations over the protocol (list_hosts, run_command via exec.rs, list_dir, read_file with size caps) wired to policy, approvals and audit — pending
- T6 — S3, S4, S9 — worker: desktop approval UI + agents settings panel (create/revoke agents, hosts, allowlist, kill switch, audit viewer) — pending
- T7 — S6, S9 — worker: `nexterm-mcp` stdio MCP binary + setup docs/snippets for Claude Code, Codex, pi, generic MCP — pending
- T8 — all — parent: integration, full suites, independent security verification, real-app test, PR — pending

## Log

- L1 (user, verbatim): "revisa que mas podemos mejorar y aparte quiero una integracion para que un agente de AI como codex, claude o cualquiera puesa usar con permisos y todas las seguridades para no darles a los agentes las llaves ssh"
- L2 (user form answers): capabilities=[list_hosts, run_command, read_files]; approval=policy; production=readonly_approval; hosts=explicit; agents=[claude, codex, pi, other]; audit=full; other_fixes=[sftp_fallback_cancel, channel_open_lock, safe_overwrite, cert_authority, export_perms_warning]; notes=—.
- L7 (verify on 24d2f4d): NOT approved yet (static review only; its offline sandbox could not build). Confirmed: separate socket 0700/0600 + kernel UID, HMAC-SHA256 with nonce and constant-time verify, one-shot SHA-256-bound approvals with expiry, limits (32 conns, 30 req/min, 4 concurrent), exec without PTY/forwarding, 1 MiB read cap, binary refusal. To fix: P1 Keychain item accessibility/synchronizable not set explicitly (set WhenUnlockedThisDeviceOnly, non-synchronizable, verify attributes); P2 re-validate agent identity against the registry on every operation; P2 define/audit protocol-level rejections; add test agent_disable_closes_links_and_preserves_metadata. Bundle with T6 backend contract (L6).
- L6 (decision, parent, T6 contracts): approval event `ApprovalView` gains `profile_id` and `protected: bool` (resolved live by the backend); new Tauri command `agent_audit_recent({limit, agent_id?}) -> AuditRecord[]` reading through the shared AuditLog instance; MCP snippet contract: binary `/Applications/NexTerm.app/Contents/MacOS/nexterm-mcp --credential-file <path>` (0600 file), generic MCP JSON `{"mcpServers":{"nexterm":{"command":...,"args":["--credential-file",...]}}}` also used for Gentle Shell/pi. T6 resumes after T3b releases the crate build.
- L5 (verify on eb04979): NOT approved. Recovery on injected failures OK; phone protocol compatible. Defects: P1 temp/backup acted on by name without identity checks (concurrent replacement could publish foreign content and delete the original backup); P1 restore check-then-act; P2 desktop never uses posix-rename. Desktop fixes sent to a worker; phone path (remote/upload.rs) follow-up after T4/T5 (shared surface).
- L4 (decision, parent, T3): DEFER S8 items "Cancelar listado de respaldo SFTP" (russh-sftp 2.1.1 hides RawSftpSession), "Liberar canal retenido sin respuesta" (only fix would disconnect the whole SSH session; russh 0.50.4 gives no handle before confirmation) and "Validar @cert-authority" (russh 0.50.4 passes only PublicKey to check_server_key; certificates never reach the verifier). Implement safe overwrite (backup+restore, keep backup and report uncertain on double failure) and export permission warning.
- L3 (explorer evidence): remote control stack reusable (socket 0600 + peer UID, HMAC challenge/response per device, revoke, framing/credit) — docs/REMOTE_CONTROL.md:19,101,153-170; src-tauri/src/remote/endpoint.rs:22,33. Gaps: all paired devices get all scopes on all sessions (remote/policy.rs:130); no exec API; no per-operation desktop approval; no command audit; listener gated to debug/experimental (remote/mod.rs:39). Existing exec with timeout/output cap: src-tauri/src/ssh/exec.rs:56-92.

# NexTerm remote control from Android

**Status:** macOS supports opt-in phone linking with Jarvis, one-tap pairing,
access to connected sessions, phone terminals, and SFTP browse, stat, download and upload.
Only pairing requires desktop approval. N9 exposes protected-session classification for
phone-side warnings and biometrics (L8).
Android integration is separate.
Scope and policy decisions are tracked in `odd/tasks/audit-fixes.md`, S35–S37.

## Recommendation and scope

Add a **NexTerm** screen to the existing Kotlin Android launcher. Reuse its authenticated
SSH session to the Mac (direct or over its embedded Tailscale `tsnet` route). Run a fixed
`nexterm-remote-bridge` command on a separate, non-PTY JSch exec channel. The bridge relays
bytes to a local-only Unix socket owned by the running NexTerm app. NexTerm, not the bridge
or phone, approves devices, authorizes operations, and owns the upstream SSH connections.

```text
Android launcher → JSch / SSH to Mac → nexterm-remote-bridge → Unix socket → NexTerm
                                                                            │
                                                     desktop-owned SSH session to target
                                                             ├─ new phone-owned PTY
                                                             └─ SFTP subsystem
```

- v1: list all saved profiles by user, list connected sessions, and open a saved profile
  without desktop interaction when trust and credentials are already in place. On a live
  connection, open a dedicated interactive PTY or browse, stat, download, and upload
  individual files via SFTP. Show progress, support cancel, and confirm overwrites.
- Keep desktop PTYs private. No arbitrary targets or exec API, tunnel control, metrics,
  screen sharing, recursive transfers, or desktop filesystem access in v1. Tunnels
  and metrics remain future S35 work; each needs its own scopes and review.
- No HTTP/TCP listener, PWA, new mobile app, cloud relay, or additional Tailscale service.
  The launcher repository is `/Users/desarrollo/Documents/TWS/launcher`. Future launcher
  implementation belongs on a new branch, without pushing.

## Fit with the repositories

- NexTerm's `src-tauri/src/lib.rs` manages `AppState`, starts the idle/suspend watchdog,
  and registers local Tauri IPC. Add the socket service alongside IPC; do not expose
  `generate_handler!`, change Tauri capabilities, or forward arbitrary invoke names.
- `src-tauri/src/state.rs` holds live SSH handles, PTYs, SFTP state and cancellation,
  plus the SSH vault and independent password store. Publish a narrow session projection,
  not `SessionInfo`, `SessionHandle`, a profile, or an authentication struct.
- `src-tauri/src/commands/terminal.rs` passes a per-PTY `tauri::ipc::Channel<TerminalEvent>`
  to `src-tauri/src/ssh/terminal.rs`. The SSH channel task emits raw SSH data and extended
  data as `Output`, plus `Closed` and `Error`; these are not global Tauri events. Add a
  transport-neutral sink with the current Tauri channel as one adapter and the socket as
  another. Keep the existing desktop emulator and its IPC behavior.
- `src-tauri/src/commands/sftp.rs` uses `src-tauri/src/ssh/sftp.rs` and tracks transfer
  progress and cancel. Reuse list/stat and the SFTP channel logic, not Tauri handlers that
  take a desktop local path. Add streaming adapters on the existing target SSH connection;
  do not open a second authenticated SSH session to the target or close desktop-owned SFTP.
- Terminal open and lazy SFTP subsystem open resolve the live session under the sessions
  mutex, then do I/O outside it. Recheck policy and generation before publishing resources;
  reclaim late opens and never hold that lock on queue waits.
- Launcher uses Kotlin Views/ViewBinding. `MacConnection.kt` builds `SshMac` with an optional
  `TailnetSocketFactory`; `SshMac.kt` already opens exec, PTY, and SFTP channels. Its list,
  download and upload operate against the Mac itself (upload currently overwrites), not
  against a NexTerm target. Reuse the SSH connection and UI patterns, not those SFTP calls.
- `MacSshTransport` drives `TerminalSession` in `terminal-emulator` and renders through
  `terminal-view`. Launcher `hook/README.md` provides a Unix socket, kernel peer UID and
  HMAC device-key precedent; `mac-screen/README.md` documents a loopback service forwarded
  over SSH. Reuse their locality and lifecycle patterns, not their keys or protocols.

## Phone-to-socket transport

| Option | Assessment |
| --- | --- |
| OpenSSH `direct-streamlocal@openssh.com` | Direct Unix socket forwarding avoids a helper. It depends on compatible JSch client support and Mac `sshd` allowing stream-local forwards. The launcher pins `com.github.mwiede:jsch:2.27.3`; `ChannelDirectStreamLocal` in that Android artifact was not verified, and the launcher has no existing call site. Do not depend on it or enable forwarding globally. |
| JSch `ChannelExec` + `nexterm-remote-bridge` | **Choose for v1.** The launcher already uses `ChannelExec` on its live session, including over `tsnet`. No extra SSH connection or stream-local forwarding permission is needed. The trade-off is shipping and locating a small Mac executable and reliably handling two-way binary I/O. |

- Bundle/sign the bridge with NexTerm and expose a stable, documented absolute command path
  that noninteractive SSH can run. Send a fixed command with no phone-supplied arguments,
  shell interpolation, arbitrary endpoint or socket path. Do not allocate an SSH PTY.
- Bridge and desktop resolve the same fixed socket name under the NexTerm app data directory.
  The bridge checks expected ownership, node type and desktop peer UID, then copies bytes
  concurrently in both directions. Keep stdout binary-only; drain bounded, non-secret stderr
  separately. Fail visibly for missing bridge, wrong owner, noisy shell startup, or a missing
  listener. EOF and deadline failures clean up this channel, not the shared JSch session.
- The bridge holds no credentials or policy and never starts NexTerm, enables remote access,
  uses `sudo`, or falls back to TCP. Test EOF, partial writes, both directions under load,
  and sibling SSH channels staying responsive on a real Mac over direct and `tsnet` routes.

### Verify the Mac host key first

Replace `StrictHostKeyChecking=no` (`app/src/main/java/app/olauncher/mac/SshMac.kt:118`)
with strict verification against an app-managed known-host store. Key pins by configured
Mac host identity and SSH port, not a transient forwarded address. Bind both dial routes to
one pin only when they refer to the same configured Mac; do not infer identity from Tailscale.

On first use (including existing unpinned setups), capture the offered key during SSH key
exchange and halt before sending credentials. Show the key type and SHA-256 fingerprint;
ask the user to compare it with the Mac's fingerprint from a trusted local source. Only after
explicit confirmation, pin that exact key and reconnect with strict checks. Do not trust the
key from a second connection automatically. A changed key blocks every route with no accept
prompt; provide a separate, deliberate reset/re-enrollment flow. No bridge or pairing data
is sent over a previously open connection that bypassed verification.

## Local listener, pairing, and lifecycle

- macOS only. **Remote access** is off by default. The first enable requires a local
  action and an initialized, unlocked SSH vault; later launches honor that choice without
  requiring vault unlock. Bind only
  `app_data_dir()/remote/control.sock`, with an owner-only `0700` parent and `0600` socket
  before accepting clients. Reject wrong owner, unsafe parents and symlinks; fail closed if
  the path exceeds the OS Unix-socket limit. Remove only a verified stale owned socket under
  the single-instance lock, or this instance's socket on shutdown; never substitute `/tmp`.
- Read the kernel peer UID on accept (macOS `getpeereid` or equivalent) and allow only the
  NexTerm user's effective UID. The existing SSH login must run the bridge as that same user.
  Mode bits are not the sole boundary. This check does not distinguish two processes under
  one UID, so the socket still requires device authentication.
- SSH with strict host-key verification (launcher L1) protects the phone-to-Mac network
  path on both routes. The hop to the app is local, and NexTerm's existing SSH connection
  encrypts the Mac-to-target hop. A stolen Mac SSH login alone does not grant this API.
- Anyone with access to the Mac user session can use paired-device access while the
  SSH vault is locked. The vault lock does not remove access to connected sessions from paired phones
  or someone acting with their access. Stop remote access explicitly or revoke the device
  if it should no longer have access. The device registry is outside the vault and is not
  encrypted by NexTerm. Owner-only permissions protect it from other local users; a malicious
  process running as the same macOS user is outside the threat model (L12) and can read the
  registry or relay the local socket. v1 does not authenticate individual frames after
  `auth.ok`. A compromised Mac or Android OS and actions taken with legitimate shell privileges
  are also out of scope.

### N1 implementation contract

- The default macOS install runs the fixed SSH exec command
  `/Applications/NexTerm.app/Contents/MacOS/nexterm-remote-bridge` without arguments or a PTY.
  This is a second Cargo binary; verify its inclusion, signature and noninteractive SSH
  startup in the packaged macOS app before shipping. A missing binary is an SSH exec
  failure; the bridge itself reports a missing or inactive socket on stderr and exits 1.
- Both processes use the same app identifier and platform data directory. On macOS the
  endpoint is `~/Library/Application Support/com.jeffersonalvarez.nexterm/remote/control.sock`.
  The bridge does not create or remove anything, and closes on EOF in either direction.
  NexTerm remote control is unsupported outside macOS; there is no plaintext fallback.
- Local main-window commands `enable_remote_access` and `disable_remote_access` write the
  last explicit preference atomically to `app_data_dir()/remote/settings.json` (mode
  `0600`). An enabled preference records the current consent version and the Mac's
  platform UUID locally. Only current consent for this Mac restores the listener.
  A legacy `{"enabled":true}` or consent copied from another Mac leaves access off.
  Disable closes only phone connections; paired devices and revocation IDs remain
  visible in Settings even while off. `agent.sock` is independent.
- `app_data_dir()/remote/devices.json` stores the device registry with mode `0600`, in
  the same owner-only `0700` directory. Use the vault's atomic replacement and file/parent
  `fsync` semantics. Each replacement is marked for Time Machine exclusion via
  `com.apple.metadata:com_apple_backup_excludeItem` on a best-effort basis. The registry is
  independent of macOS code signatures and of the SSH vault lock. Settings and registry
  must be singly linked regular files owned by the desktop user (mode `0600`).
  Settings are limited to 1 KiB and the registry to 1 MiB. Unreadable, oversized, unsafe,
  or invalid files disable phone access and surface an error in Settings. **Reset phone
  access** keeps access off and moves rejected files into unique owner-only sibling
  backup directories without following links. Repair requires an unlocked SSH vault and
  a file that is still damaged. A settings-only repair preserves valid pairings and
  revocations; a repaired registry requires phones to be linked again.
  Full SSH vault reset can run while locked: it durably disables access and invalidates
  the registry before deleting the vault. If vault deletion fails, it restores the
  registry and leaves access off. An interruption may lose pairings but cannot carry
  them into a new vault.
  If access cannot be saved as off, the reset stops before deleting anything and the app
  offers to retry turning it off.
- **Manual recovery after a failed rollback.** "Could not restore the phone registry after
  reset failed" means that both the reset and its rollback failed. The vault was not deleted
  and access stays off. Quit NexTerm and give the `remote` folder of the app data mode `0700`.
  First check `remote/devices.json`: if it already lists the phones, the rollback restored it
  and nothing else is needed. If it is missing or contains only `null`, look for the
  `devices.json` of that attempt inside a `devices.json.rollback-*` folder and move it back.
  Never restore a copy from `devices.json.rejected-*`: it is damaged and kept only for
  diagnosis. If there is no rollback copy, open NexTerm and link the phones again.
- The listener holds up to 32 UID-checked peers. N2 replaces N1's EOF watcher with
  the client-initiated `hello` / `hello.ok` negotiation below; it does not authenticate
  peers or activate channels. Pairing, the vault lock/reset and suspend lifecycle,
  and production/biometric policy are not wired in N1 or N2. Do not ship this as access
  to sessions or expose an enable switch before those gates are in place.

### Pair and authenticate

1. In the desktop UI, **Pair phone** creates a QR with a desktop identifier, protocol
   version, invitation ID and a one-use 256-bit random seed (90-second TTL).
   The phone uses only the already verified Mac connection and checks the invitation's
   desktop ID; the QR cannot redirect SSH or specify a command. Do not send the seed on
   the wire or use a short comparison code as the shared key.
2. Over the socket, prove possession of the seed with HMAC-SHA-256 over a fresh pairing
   transcript: version, desktop and invite IDs, proposed device ID, and both nonces. Use
   distinct role labels and an unambiguous byte encoding. Atomically reserve the invite
   on the first valid proof. Both UIs show a short code derived from that transcript.
3. NexTerm asks **Allow <device name>?** in its main window, even if Settings is closed.
   Select **Allow** or **Deny**. The six-digit code is available for an optional visual check;
   no code entry or name edit is required. Only approve a phone you expect to pair.
   Derive a distinct device key with HKDF-SHA-256 from the seed and transcript. Before
   sending authenticated acceptance, the desktop stores the desktop ID,
   device keys, metadata and revocation IDs together in `remote/devices.json`. L3 stores
   the independently derived phone copy in Android Keystore-backed storage. Burn the seed
   on valid proof, denial, timeout or cancel.
4. Each new bridge connection negotiates the version and exchanges fresh random nonces.
   Both sides prove possession of the device key using role-separated HMACs over a canonical
   transcript binding the version, desktop and device IDs, nonces and enablement epoch.
   Compare proofs in constant time, accept one response per challenge under a short deadline,
   and bind the resulting authorization to that connection. No bearer credential travels in
   an exec argument or frame; the bridge is a byte relay, not an authentication endpoint.

The **Remote access** panel contains an enable/disable switch, **Pair phone**
with a QR, paired phones with **Revoke**, and active phone terminals with **Close terminal**.
Revoking a device invalidates its challenges and aliases, disconnects it, closes its PTYs,
and cancels its transfers and pending session open. Re-pairing uses a new key. Global disable, vault reset, or quit
invalidate the current epoch for all devices. Vault reset removes the device keys and
revocations from the registry, leaving an empty marker so an old Keychain item cannot be
re-imported, and turns off the saved preference. Quit leaves it unchanged. Manual/idle vault lock
and sleep do not invalidate remote links, and phone activity does not extend the vault idle
window. Sleep can still interrupt an underlying transport or expire deadlines. Same-device
reconnects need fresh authentication. Never stop unrelated desktop resources. Use bounded
handshake attempts, connections, and streams; log action category, device ID and outcome,
not proofs, paths, filenames, terminal content, or file bytes.

**Upgrade:** If `devices.json` is missing at startup, NexTerm tries the previous Keychain
item (`com.jeffersonalvarez.nexterm` / `remote.devices.v1`) once without prompting. It deletes
that item only after a durable file commit. If the item cannot be read, NexTerm logs a warning
and continues with no Keychain devices. Pair again if neither legacy source restores them.
An existing unreadable or corrupt file is reported in Remote access settings and is not
replaced during reads or migration.

On the first vault unlock after upgrading, NexTerm also migrates any older registry still
inside the vault to `devices.json`. The vault entry is removed only after the file is durable.
If migration fails, the vault still unlocks and NexTerm retries on the next unlock. An existing
registry with the same desktop ID is authoritative, so retrying cannot undo a revocation.
New enrollment waits until the vault migration is complete.

## Authorization and production safety

Every authenticated paired phone gets the scopes below for saved profiles and live
sessions, including sessions connected later. Existing paired phones get the same default
without migrating shares or pairing again.

Dispatch a closed set of typed operations. Check device authentication, the typed alias,
session and connection generations, enablement epoch, and resource ownership on each
operation, including data frames and before side effects or delivery. The profile list adds
SSH usernames, ports, connection status, and the SSH vault's locked flag. It never exposes
credentials, SSH configuration, startup commands, vault records, or password-store state.

| Scope | Operations | Limits |
| --- | --- | --- |
| `profiles.read` | `profiles.list` | Saved profiles by SSH user, paginated; available with the vault locked. |
| `sessions.read` | `sessions.list` | All connected sessions with a live SSH connection; unchanged for older phones. |
| `sessions.open` | `session.open`, `cancel` request control | Saved targets only; unlocked vault, pre-existing trust and credentials, one pending open per device. |
| `terminal.use` | `terminal.open`, input data, `terminal.resize`, `terminal.close` | A new PTY on the existing SSH connection; one authenticated writer, owning device only; no desktop PTY attach, shell startup command or remote exec. |
| `sftp.read` | `sftp.list`, `sftp.stat`, `sftp.download` | Metadata and regular-file reads with the connected session's SSH identity. |
| `sftp.write` | `sftp.upload` | Regular files only. Replacing an existing file requires explicit `overwrite:true`. |
| Transfer owner | `cancel` channel control | Cancels only the authenticated connection's transfer. |

The desktop projects its profile's `environment` as the `protected` flag described below.
L18 supersedes S37's and L14's desktop approval requirements: an authenticated phone
can open a terminal, download, or upload (including an explicit overwrite) in any listed
session without desktop approval. Pairing still requires one tap on the desktop.
Before sending `session.open`, `terminal.open`, `sftp.download`, or `sftp.upload` for a protected
target, the phone shows `Esto es PRODUCCIÓN` (the existing warning for unclassified targets)
before requiring biometrics. Require biometrics for every session open, new terminal and
upload, even on unprotected targets. For any overwrite, confirm
the specific destination on the phone before biometrics. Listing and stat need neither
an operation warning nor biometrics. These user-presence controls are phone-side only;
the wire carries no biometric proof or operation approval field.

Invalidate affected work when the classification changes or the session disconnects.
Keep risky-paste confirmation in the phone UI for eligible PTYs; never try to parse shell
bytes as a production safety filter.

Vault records, passwords, reusable SSH credentials, private keys and desktop access to
secrets never get a wire representation. Terminal and SFTP data may nevertheless contain
secrets accessible to the *target* SSH identity. Remote SFTP has no NexTerm-defined root:
the phone has the same target SFTP access as the SSH user on the desktop. Pair only trusted
phones, revoke access when it is no longer needed, and use least-privilege SSH identities.
Treat target output and filenames as untrusted
(no terminal-triggered clipboard or URL actions).

### SFTP transfer and overwrite rules

- Phone paths must be absolute target paths (`/` prefix), at most 4,096 UTF-8 bytes, with
  no NUL. Pass them unchanged to SFTP: the target resolves `.`/`..`, repeated separators and
  symlinks, just as for desktop SFTP. Validation is only for well-formedness, not confinement.
  Downloads require a regular file; listing may display symlinks and special-file metadata.
- Stream bytes directly between the target's SFTP handle and the phone. NexTerm never
  stages data locally. An upload opens an exclusively created temporary sibling on the
  target and publishes after the exact declared size, acknowledged writes, `fsync` when
  advertised, successful close, and a final policy check. Before publication, `lstat` must
  identify a regular file of the written size and match the metadata captured by `fstat`
  on the open upload handle after writing. The upload owns an SFTP subsystem on the
  existing SSH connection; it does not close or change desktop SFTP transfers.
- No overwrite by default: an existing destination (including a dangling symlink) yields
  `EXISTS`. On a server advertising `hardlink@openssh.com` v1, atomically create the target
  link then remove the temporary name. If not advertised, check the destination with
  `lstat` and rename only on `NoSuchFile`. This fallback has a race between the check and
  rename: a file created in that interval may be overwritten by some servers. An advertised
  operation that fails is not silently retried using the fallback.
- The phone must explicitly send `overwrite:true` to replace a file. Confirm the
  destination and require biometrics in the launcher. With `posix-rename@openssh.com` v1,
  replace by atomic rename. Without it, choose a unique sibling backup name and verify it
  is absent just before renaming the existing regular file aside. If publication is canceled
  before dispatch or is definitively rejected, try to restore the verified backup only if
  the destination is absent and the server is expected to implement no-replace plain
  `SSH_FXP_RENAME`. OpenSSH normally uses link + unlink for regular files, so a destination
  created during restoration blocks the rename. NexTerm treats the presence of
  `hardlink@openssh.com` or `posix-rename@openssh.com` as an OpenSSH compatibility heuristic,
  not proof of a third-party server's filesystem behavior. Otherwise leave the backup in
  place and report `OUTCOME_UNKNOWN` with its path. Never restore after an unconfirmed
  publication.
  Before deleting a backup, confirm that the destination matches the staged file and that
  the backup is still a regular file matching the original's pre-swap size, modification
  time and permissions. If any of these comparisons fails, preserve the recovery entries
  and report `OUTCOME_UNKNOWN` with `backupPath` when available. A backup unlink failure
  without an observed mismatch gives a cleanup warning, not a rollback.
  Desktop file and folder uploads use the same publication rules and create replacements
  with owner-only permissions rather than copying the old file's ACL. Desktop lazily
  negotiates and reuses one upload channel per shared SFTP session, caching an unavailable
  result until the session is reopened. Small new files do not wait for this probe. An
  unavailable result refuses only replacements; upload to a different name or reconnect to
  retry negotiation. With the folder overwrite policy, the transfer continues past each
  refusal and lists the refused paths in the final transfer error; the skip policy leaves
  existing files untouched as before.
  These checks are not atomic with rename or unlink: SFTP v3 lacks a stable file ID and
  conditional rename/unlink. A concurrent writer could recreate the same attributes or
  replace a path between a check and the next operation. The fallback can also leave the
  destination temporarily absent, or absent until manual recovery. Avoid concurrent writes
  to the same destination or its parent directory when using the fallback.
- Report acknowledged bytes separately from successful publication. Cancel/link loss closes
  only the transfer's resources and discards staged data where possible. A cancel racing
  commit reports its actual outcome; if unknown, report `OUTCOME_UNKNOWN` and re-stat before
  retry. Cleanup failures are logged locally without paths. Download to phone staging and
  only publish after success; cancellation must not replace an existing file.

## Wire protocol (v1 draft)

### Framing and negotiation (N2)

Each bridge connection is a full-duplex byte stream. Read exactly four prefix bytes, then
`length` bytes; reads and writes may split anywhere or contain several frames. All binary
integers are unsigned, big-endian. There is no delimiter, padding, checksum or compression.

| Offset | Size | Field |
| --- | ---: | --- |
| 0 | 4 | `length` = byte count of kind + payload, excluding the prefix. Valid range: 2–65,537. |
| 4 | 1 | `kind`: `1` = JSON control, `2` = binary data; no other kinds. |
| 5 | `length - 1` | Payload, as specified below. |

- Control: one UTF-8 JSON object, up to 65,536 **bytes**, no BOM. The string `type` is
  required. Member order and JSON whitespace are insignificant; defined members must not
  be repeated. Receivers ignore unrecognized members. Control never carries terminal or
  file bytes. Channel IDs and credits in JSON are integer numbers, not strings.
- Data: at offset 5, `channel` (4 bytes); at offset 9, `sequence` (8 bytes); at offset 17,
  1–32,768 raw bytes. `length` for kind 2 is 14–32,781. Validate lengths before allocating
  payloads. Desktop-allocated channel IDs start at 1, increase, and are never reused on
  the connection. Sequence numbers start at 1 **per channel and direction**, increment by
  one per data frame, and never wrap. Kotlin can use `UInt`/`ULong`; check lengths before
  converting to an array size. Use binary streams, not line or character readers.
- The client sends `{"type":"hello","versions":[1]}` as its first frame. `versions` is an
  array of unsigned 32-bit version numbers. Wait for `{"type":"hello.ok","version":1}`
  before sending any other frame. N2 supports only version 1 and never sends an unsolicited
  hello. No overlap gives a fatal `VERSION_UNSUPPORTED`; never fall back to another transport
  or silently downgrade. A non-hello first frame or a second hello is a `PROTOCOL_ERROR`.
  N3 must bind the negotiation to the authenticated transcript; `hello.ok` is not auth.

Examples (prefix and kind in hex; the text after `|` is exact UTF-8, not including `|`):

```text
00 00 00 20 01 | {"type":"hello","versions":[1]}
00 00 00 20 01 | {"type":"hello.ok","version":1}
00 00 00 28 01 | {"type":"credit","channel":7,"bytes":2}
00 00 00 29 01 | {"type":"error","code":"PROTOCOL_ERROR"}
00 00 00 0f 02 00 00 00 07 00 00 00 00 00 00 00 01 00 ff
```

The final example is data on channel 7, sequence 1, containing `00 ff`; it is only legal
once channel 7 is authorized and at least two bytes of send credit have been granted.

### Control, credit, and shutdown (N2)

| Client control after hello | Desktop reply / effect |
| --- | --- |
| `{"type":"ping"}` | `{"type":"pong"}`. Send a ping when idle (e.g. every 15 seconds) and reconnect with jitter on loss. |
| `{"type":"request","rid":"r1","op":"terminal.open","params":{"session":"s1","cols":80,"rows":24}}` | In N2, `{"type":"response","rid":"r1","error":{"code":"UNAUTHENTICATED"}}` for **every** operation. `rid` is a nonempty, connection-unique string of at most 64 UTF-8 bytes; `op` is a nonempty string; `params` is an optional object. N2 echoes IDs but has no outstanding application dispatch and does not deduplicate rejected IDs. |
| `{"type":"credit","channel":7,"bytes":2}` | An additive grant to the receiver of this control (no reply). Either side sends this same control to grant the other side permission to send data. |
| `{"type":"cancel","channel":7}` | Discard queued data for that channel and reply `{"type":"closed","channel":7,"code":"CANCELED"}`. |
| `{"type":"close","channel":7}` | Discard queued data for that channel and reply `{"type":"closed","channel":7}`. This is not an application completion acknowledgment. |
| Unrecognized `type` | Nonfatal `{"type":"error","code":"UNSUPPORTED"}`. |

- N2's listener never opens a channel: well-formed credit/cancel/close controls receive
  nonfatal `{"type":"error","code":"UNAUTHENTICATED"}` and binary data is a fatal
  `PROTOCOL_ERROR`. An authorized desktop response allocates a channel before N4+ data
  flows. The flow engine is exercised with pre-provisioned fake channels only in N2.
- On an open channel, both directions begin with zero credit. Grant positive raw payload
  bytes (no overhead) only for bounded sink capacity. Sending a frame deducts its entire
  chunk from outstanding credit; the sender waits if the whole chunk does not fit. Each
  grant is additive and outstanding credit cannot exceed 262,144 bytes per direction.
  Replenish after confirmed sink admission frees capacity, not on packet receipt. A credit
  grant is effective when written. Acceptance does not mean a remote command executed or
  a file was committed. Excess credits, out-of-sequence data, data beyond credit, and
  sending on an unknown/closed channel are fatal protocol errors.
- Limits: 8 open channels per connection, 256 KiB or 64 queued chunks per channel, and
  512 KiB of queued data per connection. At the N1 listener's 32-peer cap this is at most
  16 MiB of queued payload plus framing/parser overhead and one selected frame per peer.
  N3 must add budgets per authenticated device across connections. The desktop queues up
  to 16 pending controls and dispatches no application requests in N2. One writer gives
  queued controls priority, then sends one FIFO chunk per eligible channel in round-robin
  channel order. One already-selected frame may go first. Cancel/close removes any unsent
  selected frame for that channel; a partially written frame can finish before `closed`.
  After sending cancel or close, send no further frames for that channel, but continue
  reading and handle or discard any in-flight data until `closed`.
- A head chunk blocked by credit for 10 seconds closes only that channel with
  `{"type":"closed","channel":7,"code":"BACKPRESSURE"}` when the desktop is the blocked
  writer. `closed` is desktop-to-phone only: when the phone is the blocked writer it sends
  `cancel` for that channel and reports `BACKPRESSURE` locally once the desktop's `closed`
  confirmation arrives. A frame that cannot be written
  in 5 seconds closes the connection, since skipping part of a frame would desynchronize
  all channels. The desktop allows 5 seconds for the complete hello and 30 seconds for
  each subsequent inbound frame (including idle time; partial reads do not reset it).
- A bad length/kind, invalid JSON or control fields, truncated frame, or flow violation
  produces a fatal `{"type":"error","code":"PROTOCOL_ERROR"}` followed by EOF. A read
  deadline uses `TIMEOUT`; a full control queue uses `BACKPRESSURE`. The error write is
  best-effort within 5 seconds: finish any partially sent frame first or close without
  the error if transport progress is impossible. Clean EOF between frames, transport
  failure, or local shutdown closes the connection without draining queued data.

### Pairing, authentication and lifecycle (N3)

N3 exposes no SSH or SFTP operations or data channels. After `auth.ok`, a valid `request`
returns `{"type":"response","rid":"r1","error":{"code":"UNSUPPORTED"}}`; unauthenticated
requests, `ping`, unknown controls and channel controls retain their N2 behavior.

**Encoding.** These are kind 1 frames; the JSON examples use the framing specified above.
`D`, `I`, `X`, and `E` below stand for desktop, invitation, phone device, and enablement
UUIDs. Send canonical lowercase hyphenated UUID strings; use their 16 RFC 9562 octets in MAC
inputs (not the text). All nonces, seeds and HMAC tags are 32 bytes, encoded in JSON or QR
as 43 unpadded Base64url characters (RFC 4648 §5). Decode before computing a MAC. Strings in
MAC inputs are UTF-8. `name` is 1–64 UTF-8 bytes, cannot have leading/trailing whitespace or
control characters, and is sent unchanged for the initial challenge.

**Invitation.** The desktop **Pair device** button produces a QR whose payload is exactly
`nexterm-pair:1:D:I:S`, where `S` is the 32-byte seed encoded as above. It has no trailing
newline, URL, host or command. Use the QR only after checking the configured Mac SSH host
key; do not send `S` in any frame. `D` becomes stable when the first pairing is saved;
`I`, `S`, and the 90-second invitation are single-use and in memory only.

**Pairing transcript** `P` is the concatenation:

```text
u32be(1) || D || I || X || clientNonce || serverNonce || u16be(nameUtf8ByteLength) || nameUtf8
```

- Phone → `{"type":"pair.start","desktopId":"D","inviteId":"I","deviceId":"X","clientNonce":"N","name":"Phone"}`.
  Generate `X` as a fresh UUIDv4 and `N` as a fresh 32-byte nonce.
- Desktop → `{"type":"pair.challenge","serverNonce":"N2","proof":"TAG"}`. Verify the
  tag with the seed, role `pair/server`, and `P` before sending a proof.
- Phone → `{"type":"pair.proof","proof":"TAG"}`. Use the seed, role `pair/client`, and `P`.
  Send it once, within 5 seconds and before invitation expiry. The first valid proof
  consumes the invitation; a second peer cannot redeem it even if already challenged.
- Desktop → `{"type":"pair.pending"}`. At this point both sides display the same six ASCII
  digits, the unsigned big-endian first four bytes of `tag(S, pair/code, P)` modulo 1,000,000,
  left-padded with zeros. The desktop displays the code without asking the user to type it.
  A phone can still display it; an optional extra code field in the phone's proof is ignored.
  The protocol messages, proofs and key derivation are unchanged. The phone may send `ping`
  during the wait.
- On local approval, desktop → `{"type":"pair.ok","proof":"TAG"}` then EOF. Verify the
  tag with the device key, role `pair/accept`, and `P`. The key is HKDF-SHA-256 with
  IKM `S`, salt 32 zero bytes, info `ASCII("nexterm-v1/pair/key") || 00 || P`, output
  length 32. Do not persist the key on the phone until the acceptance verifies. Failure
  before publishing the registry denies approval. A denied, expired or disconnected request
  cannot be used again. Pair with a new `X` after revocation.

**Authentication transcript** `A` is `u32be(1) || D || E || X || clientNonce || serverNonce`.
After `hello.ok`, an enrolled phone sends
`{"type":"auth.start","desktopId":"D","deviceId":"X","clientNonce":"N"}` with a new
nonce. The desktop replies `{"type":"auth.challenge","epoch":"E","serverNonce":"N2","proof":"TAG"}`
with a fresh nonce and tag using the device key, role `auth/server`, and `A`. Verify it
before sending `{"type":"auth.proof","proof":"TAG"}` using role `auth/client` and `A`.
The desktop replies `{"type":"auth.ok"}` only on valid proof, within 5 seconds, once per
challenge. Authorization belongs to that connection only; there is no bearer token.

For every role above, `tag(key, role, transcript) = HMAC-SHA-256(key, ASCII("nexterm-v1/" + role) || 00 || transcript)`.
Each connection accepts at most one pairing/authentication attempt. Invalid or out-of-order
proofs give `UNAUTHENTICATED`. N4 adds the specific device failures below.
A malformed field gives `PROTOCOL_ERROR`; pairing denial/cancellation uses `PAIRING_DENIED`,
a missing/expired/already redeemed invitation uses `PAIRING_EXPIRED`, a new pairing attempt
while approval is pending uses `PAIRING_BUSY`, and an expired auth challenge uses `TIMEOUT`.
All these handshake errors use the N2 fatal `error` frame and then EOF. Global invalidation
or revocation may close without a frame. A device occupies one authenticated or challenged
connection slot; the listener retains the 32-peer cap and permits up to 32 enrolled devices.

**Enablement.** On macOS, open **Settings → Remote access** and enable access explicitly.
The panel and listener are unavailable on other platforms. Explicit enablement and
enrollment require an unlocked SSH vault; restoring consent on launch, disabling access,
and revoking devices do not. The SSH vault lock screen shows when phone access is on and
lets you turn it off, but cannot enable it or pair a phone. If saving the off setting
fails, the link closes immediately; Settings and the lock screen warn that it could return
on restart and offer a retry. Each listener start gets a
fresh random epoch.
Restart restores the listener, not old links, terminals, transfers, or session aliases.
Revocation persists the removed device ID and disconnects its challenged or authenticated
connection without affecting other devices.

**Desktop audit.** Phone activity is recorded separately from agent activity in
`remote/phone-audit.jsonl`, with up to four rotated archives (1 MiB per file, mode `0600`).
Records contain a timestamp, fixed event and result, and device ID and session alias
when known. They cover enable/disable, pairing decisions, authentication, revocation,
terminal open/close, and file operations, including transfer outcomes. Paths, file and
device names, contents, session labels, and proofs are never recorded. A dedicated writer
consumes a bounded queue without blocking the phone protocol. On overflow it records a
`dropped` event with the count; disable and shutdown give queued records a short chance to
flush. Audit I/O failures emit a generic local warning without crashing the app.

Never forward raw SSH errors.
v1 does **not** resume PTYs or partial transfers: on loss, clear queues and cancel owned
work. Reconnect with a fresh challenge, re-list, and offer a new PTY or explicit transfer
retry. Do not replay input, resize, confirmations or uploads. If the final transfer outcome
was lost, refresh destination state first. Policy changes apply during an open connection.

### Connected sessions and terminals (N4, N8, N9)

After a valid `auth.start` for the current desktop, the desktop sends one of these fatal
kind 1 controls then EOF if the device cannot start authentication. `DEVICE_BUSY` means the
registered device is already challenged, linked or finishing old terminal cleanup. Other
authentication failures (including wrong desktop or incorrect proof) retain `UNAUTHENTICATED`.

```text
00 00 00 29 01 | {"code":"DEVICE_REVOKED","type":"error"}
00 00 00 29 01 | {"code":"DEVICE_UNKNOWN","type":"error"}
00 00 00 26 01 | {"code":"DEVICE_BUSY","type":"error"}
```

Every connected session is automatically visible with terminal and SFTP access. An alias is
specific to the paired device and enablement epoch. Disconnecting or changing a session's
classification invalidates its old alias; after a classification change, the next list returns
a fresh alias. No session identifier from local IPC is on the wire.

| Phone control after `auth.ok` | Desktop success |
| --- | --- |
| `{"type":"request","rid":"s1","op":"sessions.list"}` | `{"type":"response","rid":"s1","result":{"sessions":[{"id":"70533dda-8e87-40ab-a78c-356d9875f08a","profileLabel":"Build box","host":"build.example","production":false,"protected":true,"sftpRead":true,"sftpWrite":true}]}}` |
| `{"type":"request","rid":"t1","op":"terminal.open","params":{"session":"70533dda-8e87-40ab-a78c-356d9875f08a","cols":80,"rows":24}}` | `{"type":"response","rid":"t1","result":{"channel":1}}` then `{"type":"credit","channel":1,"bytes":32768}`. |
| `{"type":"request","rid":"t2","op":"terminal.resize","params":{"channel":1,"cols":92,"rows":28}}` | `{"type":"response","rid":"t2","result":{}}` when queued. |
| `{"type":"close","channel":1}` | `{"type":"closed","channel":1}`. `cancel` uses `CANCELED` as in N2. |

- `sessions.list` has no defined parameters. It returns an empty `sessions` array if nothing
  is currently connected. If the response would exceed the v1 JSON frame limit, NexTerm
  returns `BACKPRESSURE` rather than a partial list. `id` is an opaque UUID. `profileLabel` and `host` are
  at most 128 Unicode scalar values each. Every row includes both JSON booleans (never
  strings, null, or omitted). No username, credentials, startup commands, or SSH configuration
  are returned. The table above shows an unclassified session.

  | Desktop profile environment | `production` | `protected` |
  | --- | --- | --- |
  | Production | `true` | `true` |
  | Unclassified (no environment) | `false` | `true` |
  | Development or staging | `false` | `false` |

  `production` is unchanged for compatibility. If `protected` is absent, the desktop is
  older than N9 and `production:false` alone cannot distinguish an unclassified session
  from development or staging.
- `terminal.open` uses the device's session alias and allocates a new PTY on the existing SSH connection.
  Both dimensions are required: integer `cols` is 1–512 and `rows` is 1–256 for open and resize.
  The desktop waits for explicit SSH PTY and shell acknowledgments, ignoring interleaved SSH
  flow-control notifications. Do not send channel controls or data before the successful response.
  Phone → desktop raw input uses the desktop's credits;
  desktop → phone raw SSH data (including extended data) requires separate credits from the phone.
  After clean SSH EOF, the desktop drains queued output before `closed`, subject to N2 deadlines.
  On phone EOF, discard queued data and close its PTYs only, including SSH channels that open late.
- `terminal.open` starts without a desktop prompt for any environment. Disconnect,
  revocation, disable or vault reset cancels pending work and closes the link without an
  application response. Reclassification or a lost target cancels in-flight work with
  `SESSION_GONE` while the link remains alive.
- In Settings, **Close terminal** targets one listed phone PTY, discards its queued output
  and sends `closed` with `CANCELED` on that channel. Other phone and desktop PTYs are
  unaffected. A partially written frame can finish first. Valid credit and already-credited
  input in flight on the canceled channel are validated and discarded; no new credit is
  issued for it.
- Application errors have exactly the shape `{"type":"response","rid":"t1","error":{"code":"FORBIDDEN"}}`.
  Codes: `UNAUTHENTICATED` before `auth.ok`; `UNSUPPORTED` for an unknown operation;
  `INVALID_PARAMS` for missing/invalid values; `FORBIDDEN` without a matching device session alias;
  `SESSION_GONE` if the target session or requested resize channel is no longer live;
  `TERMINAL_FAILED` for SSH open/PTY/shell failures; `BACKPRESSURE` at capacity.
  Legacy `APPROVAL_DENIED` and `APPROVAL_TIMEOUT` are no longer sent by N9 or newer desktops.
  Pairing errors (`PAIRING_*`) are unchanged.
  After open, terminal failure or policy loss may instead send `closed` with `TERMINAL_FAILED`
  or `SESSION_GONE`. Reconnect and re-list if a policy change interrupts a frame.
- Eight PTYs per authenticated device/link, including pending opens and cleanup. Up to 4,096
  authenticated request IDs per connection; reuse is a fatal `PROTOCOL_ERROR` and exhaustion
  is fatal `BACKPRESSURE`. Credit grants bound input bytes; a 16-entry PTY input queue bounds
  tiny frames/resizes, and exhaustion closes that PTY with `BACKPRESSURE` for a data frame.

Exact `sessions.list` request and unclassified-session response, then desktop close of
channel `1` (hex length and kind, then UTF-8 without a trailing newline; JSON member order
is insignificant to receivers):

```text
00 00 00 33 01 | {"op":"sessions.list","rid":"s1","type":"request"}
00 00 00 dc 01 | {"result":{"sessions":[{"host":"build.example","id":"70533dda-8e87-40ab-a78c-356d9875f08a","production":false,"profileLabel":"Build box","protected":true,"sftpRead":true,"sftpWrite":true}]},"rid":"s1","type":"response"}
00 00 00 30 01 | {"channel":1,"code":"CANCELED","type":"closed"}
```

### Saved profiles and non-interactive session open (v1)

The desktop loads saved profiles independently of the vault and the window. A newer
phone that receives `UNSUPPORTED` for `profiles.list` falls back to `sessions.list`.
The connected-session operation and its rows are unchanged.

```json
{"type":"request","rid":"p1","op":"profiles.list"}
{"type":"response","rid":"p1","result":{"locked":false,"next":null,"profiles":[{"id":"70533dda-8e87-40ab-a78c-356d9875f08a","profileLabel":"Build box","user":"deploy","host":"build.example","port":22,"production":false,"protected":true,"connected":false,"sessions":[]}]}}
```

- One row per saved profile and user, in desktop order. Every member is present.
  `profileLabel`, `user` and `host` are limited to 128 Unicode scalar values;
  the environment flags use the same definitions as `sessions.list`.
- At most 50 rows per page and within the JSON frame limit. `next` is `null` on the last
  page, otherwise pass it back as `"params":{"cursor":"<next>"}`. Cursors are opaque strings
  up to 128 characters. A stale or invalid cursor yields `INVALID_PARAMS`; start again.
- The profile `id` is an opaque UUID scoped to the device and enablement epoch. It stays
  stable while the profile, user, host, port and environment identities stay the same.
  It is not a session alias; session-scoped operations reject it with `FORBIDDEN`.
- `connected` means a live session matches the saved profile ID, user ID, host, port,
  and SSH username. `sessions` is empty if there is no match; otherwise it contains up
  to eight of the same device session aliases as `sessions.list`. If the saved destination
  changes, the old connection remains visible in `sessions.list`, not under the edited row.

```json
{"type":"request","rid":"o1","op":"session.open","params":{"profile":"70533dda-8e87-40ab-a78c-356d9875f08a"}}
{"type":"response","rid":"o1","result":{"session":{"id":"b3484dcb-42b9-4bde-bab7-5af5afa48fb0","profileLabel":"Build box","host":"build.example","production":false,"protected":true,"sftpRead":true,"sftpWrite":true}}}
```

An existing live session is reused only if it matches the profile row as described above.
Otherwise the desktop opens
and registers a standard SSH session using its saved configuration. The window discovers
it without selecting a tab, taking focus or running or previewing startup commands.
Production and unclassified profiles use the same backend flow as other profiles.

Errors have the standard response envelope. `VAULT_LOCKED` means unlock on the desktop;
`PROFILE_GONE` means the saved profile or user changed or was deleted, so list again;
`FORBIDDEN` means an unknown alias; `INVALID_PARAMS` means malformed parameters;
`CONNECT_FAILED` covers network, rejected login or bastion failures. `NEEDS_DESKTOP` has a
`reason` beside `code`: `host_key` (unknown or changed key), `credentials` (missing
password or passphrase), `mfa` (keyboard-interactive or an additional authentication factor),
or `known_hosts` (read permission denied). A phone-opened connection never starts a
keyboard-interactive exchange, even if the target or bastion would ask no questions.
The phone does not supply answers or connection configuration. No desktop prompt is queued, no trust or credential is saved, and no
server text or internal details are returned.

For `session.open`, `BACKPRESSURE` means this device already has an open pending.
The desktop ends a pending open after 60 seconds with `TIMEOUT`; the phone waits up to
75 seconds and continues sending pings while it waits.

The link queues up to 16 pending `sessions.list` and `profiles.list` requests combined;
excess list requests get `BACKPRESSURE`. Accepted lists reply in request order with their
own `rid`. A list waiting for a snapshot makes progress independently of request dispatch,
including terminal and SFTP requests waiting for a session lookup. Queued and active lists
are discarded on link loss or revocation.

`{"type":"cancel","rid":"o1"}` cancels a pending open and returns
`{"type":"response","rid":"o1","error":{"code":"CANCELED"}}`.
The attempt is also canceled on link loss, device revocation, disable, vault lock or reset,
or profile edit or deletion. A late connection is closed, not registered.

### SFTP browse and download (N5)

Every listed session includes `"sftpRead":true`. For compatibility with older desktops,
the phone still interprets an absent field as false.

| `op` | `params` | Successful `result` |
| --- | --- | --- |
| `sftp.list` | `{"session":"70533dda-8e87-40ab-a78c-356d9875f08a","path":"/tmp","limit":1}` | `{"entries":[{"name":"a","kind":"file","size":2,"modified":10}],"next":"a"}` |
| `sftp.stat` | `{"session":"70533dda-8e87-40ab-a78c-356d9875f08a","path":"/tmp/a"}` | `{"kind":"file","size":2,"modified":10}` |
| `sftp.download` | `{"session":"70533dda-8e87-40ab-a78c-356d9875f08a","path":"/tmp/a"}` | `{"channel":1,"size":2}` |

- `list` sorts names by ascending unsigned UTF-8 bytes. `limit` is 1–32 (default 32).
  Pass the previous `next` name as `after`; omitted or null starts at the beginning;
  `next:null` ends pagination. The shared SFTP client reads the directory afresh per page:
  response size is bounded, but upstream directory enumeration is not and is not a snapshot.
  Names are 1–255 UTF-8 bytes and exclude `.`, `..`, `/` and NUL. Invalid names are omitted.
  `kind` is `file`, `directory`, `symlink` or `other`. Stat follows target symlinks. `size`
  and `modified` are unsigned bytes and Unix seconds respectively, or null when unknown.
- Downloads in any environment start without desktop approval. SFTP shares the link's
  eight worker slots with terminals and uses the existing eight-channel cap.
- Use N2 `credit` after the download response. Grant at least 32,768 bytes for a full chunk.
  Downloads are one-way: the desktop grants no credit. `progress.bytes` is cumulative bytes
  written to the bridge, not bytes persisted on the phone. The initial `size` is advisory.
  Publish staged bytes only on `closed` with matching unsigned `finalSequence` and `bytes`
  (both zero for empty files). `cancel` sends `closed` with `CANCELED`; plain `close` is not success.
- Both stop unsent data without closing desktop SFTP. A partly written frame may finish
  before `closed`. Errors use the N4 response shape before open and `closed` with `code`
  after open: `SFTP_FAILED`, `NOT_A_FILE`, `SESSION_GONE`, or the applicable N2/N4 code.

Exact example frames (hex prefix and kind, then UTF-8 without a newline, or inline hex data):

```text
00 00 00 84 01 | {"rid":"d1","type":"request","op":"sftp.download","params":{"session":"70533dda-8e87-40ab-a78c-356d9875f08a","path":"/tmp/report"}}
00 00 00 3f 01 | {"result":{"channel":1,"size":2},"rid":"d1","type":"response"}
00 00 00 0f 02 00 00 00 01 00 00 00 00 00 00 00 01 00 ff
00 00 00 2a 01 | {"bytes":2,"channel":1,"type":"progress"}
00 00 00 3a 01 | {"bytes":2,"channel":1,"finalSequence":1,"type":"closed"}
00 00 00 34 01 | {"channel":1,"code":"SESSION_GONE","type":"closed"}
```

### SFTP upload (N6)

Every listed session includes `"sftpWrite":true`. For compatibility with older desktops,
the phone still interprets an absent field as false. Device revocation cancels pending
work and removes access to all sessions.

| `op` | `params` | Successful `result` |
| --- | --- | --- |
| `sftp.upload` | `{"session":"70533dda-8e87-40ab-a78c-356d9875f08a","path":"/tmp/report","size":2,"overwrite":false}` | `{"channel":1,"size":2}` |

- `size` is a required unsigned 64-bit integer byte count (Kotlin `ULong`, never floating
  point); zero is allowed. `overwrite` is an optional JSON boolean, default false.
  Upload paths obey the absolute UTF-8 path rules above. The final component cannot be
  empty, `.` or `..`; an existing replacement target must be a regular file.
- Uploads (including replacements) start without desktop approval. Only the JSON boolean
  `"overwrite":true` permits replacement. Omitting `overwrite` or setting it to `false`
  yields `EXISTS` for an existing destination; non-boolean values yield `INVALID_PARAMS`.
  Wait for the successful response before sending any channel frames.
- After the response, the desktop grants up to 32,768 bytes, replenished after a target
  write is acknowledged, without granting more cumulatively than `size`. Only the phone
  sends data, and only the desktop sends credit. `progress.bytes` counts acknowledged SFTP
  writes, not publication. No end-of-data control is needed: the desktop begins publication
  when it receives and writes exactly `size` bytes (immediately after open for size zero).
  An early `close` or `cancel` requests cancellation; neither can declare success. Do not
  send more data or controls while awaiting `closed`.
- `closed` with no `code` and matching `finalSequence` and `bytes` means published (both
  zero for an empty file). `warning:"TEMP_CLEANUP_FAILED"` on that success means the target
  was published but a temporary or backup name may remain. Before open, use the regular request
  error shape; after open, `closed` carries the applicable code instead of success fields.
  `EXISTS` means an existing destination blocked a no-overwrite upload, `CANCELED` means
  no commit completed. The legacy `DESTINATION_REMOVED` code retains its meaning: an
  older desktop removed the old file but did not publish the new one. `OUTCOME_UNKNOWN`
  means publication or recovery could not be confirmed. Its optional `backupPath` string
  names the sibling recovery path on the target; the phone should display it when present
  and re-stat both paths before retrying. The backup may be absent or may no longer identify
  the original file; verify it before attempting recovery. Older clients may ignore this field and still
  treat the upload as uncertain. If the phone loses the link without the final outcome, it
  must treat the upload as unknown, refresh destination state, and never replay automatically.
  Other applicable errors include `SFTP_FAILED`, `NOT_A_FILE`, and the N2/N4 codes.

Exact example frames (hex prefix and kind, then UTF-8 without a newline, or inline hex data):

```text
00 00 00 9d 01 | {"rid":"u1","type":"request","op":"sftp.upload","params":{"session":"70533dda-8e87-40ab-a78c-356d9875f08a","path":"/tmp/report","size":2,"overwrite":false}}
00 00 00 3f 01 | {"result":{"channel":1,"size":2},"rid":"u1","type":"response"}
00 00 00 28 01 | {"bytes":2,"channel":1,"type":"credit"}
00 00 00 0f 02 00 00 00 01 00 00 00 00 00 00 00 01 00 ff
00 00 00 2a 01 | {"bytes":2,"channel":1,"type":"progress"}
00 00 00 3a 01 | {"bytes":2,"channel":1,"finalSequence":1,"type":"closed"}
00 00 00 5a 01 | {"bytes":2,"channel":1,"finalSequence":1,"type":"closed","warning":"TEMP_CLEANUP_FAILED"}
00 00 00 39 01 | {"error":{"code":"EXISTS"},"rid":"u1","type":"response"}
00 00 00 2e 01 | {"channel":1,"code":"EXISTS","type":"closed"}
00 00 00 37 01 | {"channel":1,"code":"OUTCOME_UNKNOWN","type":"closed"}
00 00 00 63 01 | {"backupPath":"/tmp/.nexterm-backup-example","channel":1,"code":"OUTCOME_UNKNOWN","type":"closed"}
00 00 00 3b 01 | {"channel":1,"code":"DESTINATION_REMOVED","type":"closed"}
```

## Launcher UI

Add NexTerm alongside existing Mac surfaces. Show pairing/approval, checked Mac identity,
connected session labels and badges, then the Terminal and Files tabs advertised by the desktop.
Own the bridge and its flows outside Views so rotation doesn't leak channels or replay work;
explicit exit closes owned work, and revoked/offline/disabled states offer no stale actions.

- Implement `NexTermTerminalTransport` using `TerminalSession`/`TerminalView` and follow
  `MacSshTransport` for byte copying and resize/close, not its `exec` passthrough. Consume
  output on a worker through `processToEmulator`; replenish credit only after confirmed
  admission to the emulator's bounded queue, not on packet receipt or after close. Add an
  admission signal if needed rather than treating a dropped write as success. Keep IME
  and soft keys, debounce
  resize, gate clipboard/paste, and show close, lag, and disconnected states explicitly.
- Build a simple SFTP browser with paginated breadcrumbs, stat, byte progress, cancel and
  a replace confirmation showing the specific destination. Use Android's Storage Access
  Framework or app staging for local I/O; do not request broad storage access or assume
  document providers honor atomic replace. Offer a new name when safe replacement cannot
  be guaranteed. Keep files off shared storage until the user chooses to save them.

## Ordered implementation units

Aim for **about 400 changed lines per unit including tests**; split any larger unit. This
pass is a passive design (test-first exception). Future behavior is test-first: demonstrate
RED on the public boundary, implement to GREEN, and preserve affected desktop/Mac behavior.
Land NexTerm behind the default-off setting; don't ship remote access until all security and
interoperability gates pass. Finish NexTerm's socket contract before wiring the launcher UI.

### NexTerm units

1. **N1 — Listener and bridge:** test local-only binding, modes and UID refusal, stale paths,
   version-independent byte relay, missing helper, noninteractive startup and EOF.
2. **N2 — Framing and flow control:** test short reads, malformed lengths, mixed streams,
   credit limits, fair scheduling, responsive cancel and bounded shutdown with fake peers.
3. **N3 — Local pairing and lifecycle:** test expired/replayed proofs, double redemption,
   comparison code display, denial, relaunch, explicit enablement, and lock/suspend/revoke races.
4. **N4 — Session policy and terminal:** test alias isolation, no SSH I/O under the sessions
   lock, late-open cleanup, per-request protected-session approval, desktop close isolation,
   raw byte fidelity and desktop IPC parity.
5. **N5 — SFTP browse and download:** test bounded pages, path well-formedness and SSH
   path semantics, streaming progress/cancel, disconnect, approval and no desktop-local I/O.
6. **N6 — SFTP upload:** test no-clobber races, overwrite denial/approval and stale grants,
   capability fallbacks, cancellation and final outcomes; preserve desktop transfers.
7. **N7 — Persistent enablement:** verify launch with a locked vault, wake, revocation, reset,
   and migration from Keychain and the vault to the device registry file.
8. **N8 — Desktop simplification:** verify one-tap pairing approval and automatic session
   access for existing and newly paired phones.
9. **N9 — Phone operation confirmation:** remove the desktop operation approval introduced in
   N4–N6. Verify the `protected` flag, protected terminals and transfers without desktop approval,
   explicit overwrites, unchanged pairing approval, and desktop close isolation.

### Launcher units (new branch, no push)

7. **L1 — Host trust:** test first-use fingerprint confirmation before authentication, strict
   matches, changed keys, non-default ports, explicit reset, and direct/`tsnet` route identity.
8. **L2 — Exec and protocol client:** test byte framing, stderr isolation, deadlines, fresh
   reconnect and sibling channel survival; smoke-test the pinned JSch on physical Android.
9. **L3 — Pairing and session screen:** test key storage, approval/expiry, wrong desktop proof,
   revocation, rotation and scope-filtered UI without access to existing Mac credentials.
10. **L4 — Terminal transport:** test emulator bytes, IME input, resize, close races and
    disconnect without replay; preserve existing Mac terminal, shell and mosh behavior.
11. **L5 — Files screen:** test listing/stat, byte progress, cancel, overwrite dialog, unknown
    outcomes and local provider errors; run an end-to-end PTY and SFTP check over both routes.

## Open questions before implementation

1. Which Mac installation layout and minimum macOS/Android versions should v1 support?
   Can we guarantee a stable signed bridge path, a short enough socket path, and quiet SSH
   startup for the same Mac user running NexTerm?
2. Verify the documented SFTP capability paths against real targets before shipping.

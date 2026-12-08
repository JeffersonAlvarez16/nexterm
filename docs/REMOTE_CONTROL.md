# NexTerm remote control from Android

**Status:** Proposed for approval — `odd/tasks/audit-fixes.md`, T11 / S35–S36 (L6).
This is a design, not approval to implement or change either app.

## Recommendation and scope

Add a **NexTerm** screen to the existing Kotlin Android launcher. Reuse its authenticated
SSH session to the Mac (direct or over its embedded Tailscale `tsnet` route). Run a fixed
`nexterm-remote-bridge` command on a separate, non-PTY JSch exec channel. The bridge relays
bytes to a local-only Unix socket owned by the running NexTerm app. NexTerm, not the bridge
or phone, approves devices, authorizes operations, and owns the upstream SSH connections.

```text
Android launcher → JSch / SSH to Mac → nexterm-remote-bridge → Unix socket → NexTerm
                                                                            │
                                                         existing SSH session to target
                                                             ├─ new phone-owned PTY
                                                             └─ SFTP subsystem
```

- v1: list live, explicitly shared NexTerm sessions; open a dedicated interactive PTY on
  an already-connected target; browse, stat, download, and upload individual files via
  that target's SFTP subsystem. Show progress, support cancel, and confirm overwrites.
- Keep desktop PTYs private. No new target connections, arbitrary exec API, tunnel control,
  metrics, screen sharing, recursive transfers, or desktop filesystem access in v1. Tunnels
  and metrics remain future S35 work; each needs its own scopes and review.
- No HTTP/TCP listener, PWA, new mobile app, cloud relay, or additional Tailscale service.
  The launcher repository is `/Users/desarrollo/Documents/TWS/launcher`. Future launcher
  implementation belongs on a new branch, without pushing. This design changes only NexTerm docs.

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
- Fix the S13-style lock boundary for reused paths before exposure: terminal open and lazy
  SFTP subsystem open currently await under the sessions mutex. Resolve handles and capture
  generation under the lock; perform bounded I/O outside it; recheck policy and generation
  before publishing resources. Reclaim late opens and never hold that lock on queue waits.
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

- macOS first. In NexTerm settings, **Remote access** is off by default and off at launch.
  Enabling requires a local action and an initialized, unlocked SSH vault. Bind only
  `app_data_dir()/remote/control.sock`, with an owner-only `0700` parent and `0600` socket
  before accepting clients. Reject wrong owner, unsafe parents and symlinks; fail closed if
  the path exceeds the OS Unix-socket limit. Remove only a verified stale owned socket under
  the single-instance lock, or this instance's socket on shutdown; never substitute `/tmp`.
- Read the kernel peer UID on accept (macOS `getpeereid` or equivalent) and allow only the
  NexTerm user's effective UID. The existing SSH login must run the bridge as that same user.
  Mode bits are not the sole boundary. This check does not distinguish two processes under
  one UID, so the socket still requires device authentication.
- The phone-to-Mac link is encrypted and authenticated by SSH, the hop to the app is local,
  and NexTerm's existing SSH connection encrypts the Mac-to-target hop. A stolen Mac SSH
  login alone does not grant this API, but same-UID malware, a compromised Mac or Android OS,
  and actions taken with legitimate shell privileges are outside the protection offered here.

### N1 implementation contract

- The default macOS install runs the fixed SSH exec command
  `/Applications/NexTerm.app/Contents/MacOS/nexterm-remote-bridge` without arguments or a PTY.
  This is a second Cargo binary; verify its inclusion, signature and noninteractive SSH
  startup in the packaged macOS app before shipping. A missing binary is an SSH exec
  failure; the bridge itself reports a missing or inactive socket on stderr and exits 1.
- Both processes use the same app identifier and platform data directory. On macOS the
  endpoint is `~/Library/Application Support/com.jeffersonalvarez.nexterm/remote/control.sock`.
  The bridge does not create or remove anything, and closes on EOF in either direction.
  Non-Unix builds report remote access as unsupported.
- Local main-window commands `enable_remote_access` and `disable_remote_access` write the
  last explicit preference atomically to `app_data_dir()/remote/settings.json` (mode
  `0600`, `{"enabled":true}` or `{"enabled":false}`). Launch never starts the listener,
  even if the last preference was enabled. Disable closes only remote connections.
- N1 holds up to 32 UID-checked peers, drains input only to observe EOF, and never emits
  a hello or handles an operation. N2 replaces the EOF watcher with the `hello` /
  `hello.ok` negotiation below. Pairing, the vault lock/reset and suspend lifecycle,
  and production/biometric policy are not wired in N1. Do not ship this as access to
  sessions or expose an enable switch before those gates are in place.

### Pair and authenticate

1. In the desktop UI, **Pair device** creates a QR with a desktop identifier, protocol
   version, invitation ID and a one-use 256-bit random seed (proposed TTL: 90 seconds).
   The phone uses only the already verified Mac connection and checks the invitation's
   desktop ID; the QR cannot redirect SSH or specify a command. Do not send the seed on
   the wire or use a short comparison code as the shared key.
2. Over the socket, prove possession of the seed with HMAC-SHA-256 over a fresh pairing
   transcript: version, desktop and invite IDs, proposed device ID, and both nonces. Use
   distinct role labels and an unambiguous byte encoding. Atomically reserve the invite
   on the first valid proof. Both UIs show a short code derived from that transcript.
3. Compare the code and approve locally in NexTerm. Set the device name, operation scopes
   and permitted shared sessions. Derive a distinct per-device HMAC key with HKDF-SHA-256
   from the seed and transcript; send acceptance authenticated with that key only after
   approval. Persist the key in Android Keystore-backed storage and macOS Keychain; keep
   policy in a separate owner-only registry. Burn the seed on use, denial, timeout or cancel.
4. Each new bridge connection negotiates the version and exchanges fresh random nonces.
   Both sides prove possession of the device key using role-separated HMACs over a canonical
   transcript binding the version, desktop and device IDs, nonces and enablement epoch.
   Compare proofs in constant time, accept one response per challenge under a short deadline,
   and bind the resulting authorization to that connection. No bearer credential travels in
   an exec argument or frame; the bridge is a byte relay, not an authentication endpoint.

Show paired and connected devices, scopes, active work, and **Revoke** in desktop settings.
Revoking a device invalidates its challenges and grants, disconnects it, closes its PTYs,
and cancels its transfers. Re-pairing uses a new key. Global disable, vault lock/reset,
suspend or quit invalidate an enablement epoch before cleanup for all devices. Wire manual
and watchdog paths into the same gate; suspend disables remote access even if the SSH vault
remains unlocked. Reject stale connections on wake before new side effects; unlocking alone
does not re-enable. Never stop unrelated desktop resources. Use bounded handshake attempts,
connections, and streams; log action category, device ID and outcome, not proofs, paths,
filenames, terminal content, or file bytes.

## Authorization and production safety

Dispatch a closed set of typed operations. Check device scope, live session share, session
and connection generations, enablement epoch and resource ownership on each operation,
including data frames and before side effects or delivery. Return opaque session aliases,
user-approved labels and environment badges. Do not enumerate unshared sessions or expose
host credentials, SSH config, usernames, or vault/password store state.

| Scope | Operations | Limits |
| --- | --- | --- |
| `sessions.read` | `sessions.list` | Only connected, explicitly shared sessions approved for this device. |
| `terminal.use` | `terminal.open`, input data, `terminal.resize`, `terminal.close` | A new PTY on the existing SSH connection; one authenticated writer, owning device only; no desktop PTY attach, shell startup command or remote exec. |
| `sftp.read` | `sftp.list`, `sftp.stat`, `sftp.download` | Paginated browsing and regular-file reads beneath a desktop-approved target root. |
| `sftp.write` (also needs `sftp.read`) | `sftp.upload`, `sftp.confirmOverwrite` | Regular files only under the approved root. Single-use, expiring overwrite confirmation. |
| Transfer owner | `transfer.cancel` | Only the authenticated owner's transfer; the desktop can also cancel it. |

The desktop paste guard is not backend authorization. Store a desktop-owned classification
for the share; the current Rust profile has no frontend `environment` field. Treat production
and unclassified sessions as protected: **deny phone PTY creation and uploads**, including
input and resize on a previously open PTY when policy changes. Allow listing/stat/download
only if explicitly granted, with a warning about sensitive data. Invalidate affected work
when the classification or share changes. Keep risky-paste confirmation in the phone UI
for eligible PTYs; never try to parse shell bytes as a production safety filter.

Vault records, passwords, reusable SSH credentials, private keys and desktop access to
secrets never get a wire representation. Terminal and SFTP data may nevertheless contain
secrets accessible to the *target* SSH identity. Show that risk when sharing; a writable
shell is not confined by the SFTP root. Use least-privilege identities, and treat target
output and filenames as untrusted data (no terminal-triggered clipboard or URL actions).

### SFTP transfer and overwrite rules

- Use opaque server-issued directory/file handles scoped to device, session generation and
  root, and a single validated name for a new child. Reject traversal, absolute input paths,
  symlinks and special files. Canonicalize authoritative target paths and enforce component
  containment. Check again at use/commit. Canonicalize-then-open alone loses races: require
  server-enforced beneath-root resolution with no symlink following, or enforce that no
  concurrent actor can substitute any traversed component or leaf between check and use.
  If the configured target cannot provide that guarantee, do not enable its SFTP share.
- Stream bytes directly between the target's SFTP file handle and the phone; do not stage
  them in NexTerm's local filesystem. Stage uploads in an exclusively created temporary
  sibling on the target. Publish only after successful size/flush/close and a final policy
  check, using an atomic no-clobber commit for a new file. Default to no overwrite.
- For an existing destination, return `OVERWRITE_REQUIRED` with safe name/metadata and a
  short-lived grant bound to device, session, destination revision and transfer. Prompt
  explicitly in the launcher. Consume the grant once and revalidate at commit; if the file
  changed or a check failed, refuse and require a new confirmation. Ordinary SFTP stat
  followed by rename is not compare-and-replace. Require server-backed or enforced exclusive
  commit semantics; otherwise refuse overwrite rather than deleting or truncating in place.
- Report byte counts as accepted by the sink, separately from `completed` after commit.
  Cancel/link loss closes only the transfer handle and discards staged data where possible.
  A cancel racing commit returns the actual outcome; if the outcome cannot be known, report
  `OUTCOME_UNKNOWN` and re-stat before retry. Report cleanup failures locally. Download to
  phone staging and only publish after success; cancellation must not replace an existing file.

## Wire protocol (v1 draft)

One full-duplex byte stream per bridge connection. Each frame is
`[length:u32 BE][kind:u8][payload]`; length includes kind and payload, not the prefix.
`kind=1` is bounded UTF-8 JSON;
`kind=2` is binary: `channel:u32 BE`, `sequence:u64 BE`, then raw bytes. Channel IDs are
allocated by the desktop and never reused on a connection. Sequences start at 1 per channel
and direction. Reject bad lengths before allocation, unexpected kinds, invalid sequences,
or binary frames before auth/channel setup. Control JSON never carries terminal or file bytes.

- The initial `hello`/`hello.ok` JSON exchanges supported versions and selects one before
  pairing/auth; include the negotiation in the authenticated transcript. Reject incompatible
  versions (`VERSION_UNSUPPORTED`), with no silent downgrade or transport fallback.
- Post-auth JSON requests use a connection-unique `rid`; responses echo it with a result or
  stable code. Example request: `{"type":"request","rid":"r1","op":"terminal.open","params":{"session":"s1","cols":80,"rows":24}}`.
  The success response allocates a channel before output flows. JSON events and credit
  updates carry that channel ID. Use typed `closed`, `error`, `progress` and terminal transfer
  outcomes; end-of-stream identifies the final sequence on normal completion. Other codes
  include `FORBIDDEN`, `SESSION_GONE`, `BACKPRESSURE`, `CANCELED` and `CONFLICT_CHANGED`.
  Do not forward raw SSH errors or reveal unauthorized identifiers.
- Start with ceilings of 64 KiB JSON, 32 KiB binary chunks, bounded outstanding requests and
  256 KiB of queued data per stream, with aggregate per-device and global budgets. Both sides
  grant byte credits per channel direction as data drains; no extra data beyond credit. Keep
  a bounded control lane with priority and schedule data fairly so SFTP does not starve input
  or cancel. Input acceptance means queued, not executed. On prolonged stall close the
  affected stream with an explicit error; never silently skip a terminal byte or wait while
  holding shared state. Bound PTY dimensions, input bursts, and parser/read deadlines.
- Use heartbeats, idle expiry and jittered reconnect. v1 does **not** resume PTYs or partial
  transfers: on channel loss, cancel owned work, clear queues, and close the old PTY. Reconnect
  with a fresh challenge, re-list, then offer a new PTY or an explicit transfer retry. Do not
  replay input, resize, confirmations or uploads. If the final transfer result was lost,
  refresh destination state first. Policy changes take effect during an open connection.

## Launcher UI

Add NexTerm alongside existing Mac surfaces. Show pairing/approval, checked Mac identity,
shared session labels and badges, then only the Terminal and Files tabs allowed by policy.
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
   wrong comparison code, denial, relaunch, explicit enablement, and lock/suspend/revoke races.
4. **N4 — Session policy and terminal:** test share filtering, no SSH I/O under the sessions
   lock, late-open cleanup, production refusal, raw byte fidelity and desktop IPC parity.
5. **N5 — SFTP browse and download:** test bounded pages, confinement under path races,
   streaming progress/cancel, session disconnect and no desktop-local file access.
6. **N6 — SFTP upload:** test no-clobber races, overwrite denial/approval and stale grants,
   unsupported commit guarantees, cancellation and final outcomes; preserve desktop transfers.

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
2. Which target SFTP servers, confined roots and commit guarantees are actually available?
   Confirm no overwrite on servers that cannot enforce it, and no browse on unsafe roots.
3. What desktop signal owns production classification? Is explicitly granted production
   download acceptable, or should protected sessions never expose file contents?
4. Confirm re-enable after lock/suspend/restart, no stream resume in v1, and whether uploads
   or new PTYs need an additional desktop approval or Android biometric step-up.

# NexTerm audit fixes + mobile remote control

Fix the 38 findings from the 2026-12-07 static audit (high severity first), restore a green
CI baseline, and design (then build) remote control of the desktop app from a phone.
Branch: `fix/audit-2026-12`. Evidence paths are `file:line` at commit 08ef52a.

## Specs

- S0 — User request (verbatim): "revisa mi proyecto para ver y corregir todos los bugs y mejoras ya que hay full cosas mal y como tener una app para control desde el celular". User decisions: scope "Todo (38), por fases: altas primero"; mobile "Control remoto del escritorio".
- S1 — CI baseline: `cargo clippy --all-targets -- -D warnings` passes (currently fails: `needless_late_init` at `src-tauri/src/passwords.rs:935` and a `try_update` suggestion near line 469 of some file). `tsc --noEmit`, `vitest`, `cargo fmt --check`, `cargo test` stay green.

### Rust — data and secrets
- S2 — Vault concurrency (`commands/vault.rs:104-110,126-128,154-167`): create/unlock/reset/writes serialized under one lock; create uses exclusive creation so an existing vault is never overwritten.
- S3 — Vault transactional state (`vault.rs:325-328,352-360,363-390`): store/delete/change-password build the new state, persist atomically, and only then replace in-memory state; on disk failure memory is unchanged.
- S4 — Keygen (`commands/keygen.rs:100-114,140-143`): private/public files created exclusively (no overwrite, no TOCTOU); if the second write fails the first file is removed.
- S5 — Orphaned credentials on profile delete (`commands/profile.rs:108-113`, `commands/vault.rs:292-297`): result is not discarded; deletion while vault is locked is queued and applied on unlock, or the failure is reported.
- S6 — Legacy credential keys (`commands/vault.rs:205-206,221-222,247-256`): has/delete use the same lookup policy as auth (legacy key migrated or included).
- S7 — Profiles transactional (`commands/profile.rs:38-55,97-108`): memory updated only after disk save succeeds.
- S8 — Password reveal grant (`commands/passwords.rs:437-459`): check+consume the grant in one critical section; concurrent reveals cannot both pass.
- S9 — Stale reauth (`commands/passwords.rs:398-415`): grant bound to a store generation; lock/reset/password change in between invalidates it.

- S37 — Remote control policy (user, verbatim choices): production sessions "Todo, con confirmación en la PC" (every phone terminal or upload on a production session needs desktop approval); biometric on Android "Sí, siempre" before every new terminal or upload.

### Rust — SSH core
- S10 — SFTP download symlink escape (`ssh/sftp.rs:1060,1123`): recursive download never writes through a pre-existing symlink in the destination tree; such targets are rejected.
- S11 — SFTP flush failure (`ssh/sftp.rs:1145`): every error exit of recursive download emits `TransferEvent::Failed`.
- S12 — SOCKS5 handshake (`ssh/tunnel.rs:655,668`, `ssh/socks5.rs:96`): each handshake phase has a timeout and observes the cancellation token; concurrent connections are bounded; stopping the tunnel ends pending handshakes.
- S13 — Global session mutex held during SSH I/O (`ssh/monitoring.rs:170-184`, `commands/tunnel.rs:203-217,251-268`, `commands/terminal.rs:25-38`): the global sessions lock is not held across network awaits; channel open has a timeout.
- S14 — Tunnel lifecycle races (`commands/tunnel.rs:39-54,115-121,141-166,221-232`): ID reserved as Starting under the mutex; duplicate create/start rejected; removal during start cancels resources.
- S15 — IPv6 tunnel addresses (`ssh/tunnel.rs:107,419,598`): bind/connect use `(host, port)` or `SocketAddr`, never `format!("{}:{}")`; `::1` works.
- S16 — known_hosts (`ssh/known_hosts.rs:281-288,189-198`): any exact match among all entries wins before classifying `Changed`; fields parsed with `split_whitespace()` (repeated spaces/tabs).
- S17 — Metrics process parsing (`ssh/metrics_parser.rs:344-347`): aligned `ps` output with repeated spaces keeps every row; name keeps its inner spaces.

### Frontend — connection and terminal
- S18 — Cancel connect (`features/connection/useConnection.ts:355,212`): cancel aborts the attempt (attempt id); late results/events (host key, MFA, addSession) are discarded and any session created after cancel is closed.
- S19 — Concurrent connects (`useConnection.ts:153,193,198`): per-attempt auth state or global serialization; one attempt finishing never clears another's guard.
- S20 — Startup commands (`useConnection.ts:377`): if no terminal appears, the user is informed (not silent console only).
- S21 — Terminal open after unmount (`features/terminal/TerminalView.tsx:162`): late open result closes the orphan PTY/instance.
- S22 — Open failure (`useTerminal.ts:538,571`): xterm disposed on failure, error shown, retry possible (`initializedRef` reset).
- S23 — Reattach races (`useTerminal.ts:858,871`): generation check after await; no leaked ResizeObserver.
- S24 — Unhandled write/resize rejections (`useTerminal.ts:455,598,617,1024`): `.catch` attached and logged/surfaced.

### Frontend — SFTP, panels, app
- S25 — Conflict check failure (`features/sftp/useSftpTransfers.ts:134-139,178-183`): transfer aborted and error shown; never transfer when the conflict could not be verified.
- S26 — Transfer errors visible (`useSftpTransfers.ts:124-131,216-232`): every per-file failure surfaced to the user.
- S27 — Concurrent conflict dialogs (`useSftpConflicts.ts:30-40`): queued; no lost resolver; pending resolved on unmount.
- S28 — Remote edit sync (`RemoteEditCoordinator.ts:149-156`, `RemoteEditCoordinator.tsx:77,183-192`): edits made during upload stay dirty (version/hash compare); external change detection does not rely only on `mtime >`; diff view uses `remotePath` and shows errors instead of empty content.
- S29 — Stale SFTP responses (`useSftp.ts:72-75,125-133,186-189,228-235`): session generation + per-request id; history index updated only on success.
- S30 — Stale search results (`useSftpSearch.ts:32-36,58-64`): generation invalidation on criteria/session change.
- S31 — Docker/Proxmox polling (`features/docker/useDocker.ts:53-80`, `features/proxmox/useProxmox.ts:60-104`): no overlapping requests/stale overwrite; errors shown in panel.
- S32 — Transfer cancel (`stores/transferStore.ts:67-80`): cancel failure distinguished; terminal states not overwritten.
- S33 — Update check (`App.tsx:425-429`): marked done when it fires, not when scheduled.
- S34 — Clipboard clear (`lib/clipboard.ts:104-113`): rejection caught.

### Mobile remote control
- S35 — "Control remoto del escritorio": phone controls the desktop NexTerm (sessions, tunnels, metrics). Requires explicit pairing, strong auth, encryption, per-operation permissions, revocation; Tauri commands never exposed directly. First deliverable: design doc `docs/REMOTE_CONTROL.md` for user approval before implementation.
- S36 — Phone client is the user's existing Android app at `/Users/desarrollo/Documents/TWS/launcher` ("ya tengo una app revisa /Users/desarrollo/Documents/TWS/launcher"). User choices: integration "API local de NexTerm vía el SSH actual (recomendado)"; first release features "sftp" + "Terminal interactiva"; launcher repo may be modified "Sí, en una rama nueva" (no push). NexTerm exposes a local-only (Unix socket / loopback) versioned API, reached from the phone over its existing SSH to the Mac; vault never leaves the desktop. Launcher must also enable SSH host key verification (today `StrictHostKeyChecking` is off, `SshMac.kt:118`).

## Tasks

| ID | Specs | Route | Risk | Commit |
|---|---|---|---|---|
| T0 | S1 | worker | none | f2a30b4 |
| T1 | S2-S7 | worker | 1 | see git log (fix(vault)) |
| T2 | S8-S9 | worker | 2 | a4d025d |
| T3 | S10-S11 | worker | 2 | 9fd185a |
| T4 | S12-S15 | worker | 4 | 1cff37e, 07916e6 |
| T5 | S16-S17 | worker | 2 | c688ab4 |
| T6 | S18-S20 | worker | 4 | bc3c210 |
| T7 | S21-S24 | worker | 4 | 69964a8 |
| T8 | S25-S28 | worker | 1 | 8b2c6e0 (S28 partial) |
| T9 | S29-S34 | worker | 4 | a5c3369 |
| T8b | S28 (content hash) | worker | 2 | cf78031 |
| T6b | S19 | worker | 4 | f481420 |
| T9b | S29,S31,S32 | worker | 4 | 44f2233 |
| T10 | S35 | worker (design doc) | none | 0a50ab6 |
| T11 | S36 | worker (design doc rev: local API over SSH) | none | 0bae1b4 |
| T1b | S3,S5,S7 | worker | 1 | cd661df |
| T4c | S13,S14 | worker | 4 | 99e858b |
| T4d | S13 | worker | 4 | 5b79939 |
| N1-N6 | S36,S37 | worker per unit (docs/REMOTE_CONTROL.md) | 2 | 1a106c7, 03aff19, 124f1be, 74ca2df, e708119, 449d2e5, 4a41cae, 3992ef3 |
| L1-L5 | S36,S37 | worker per unit, launcher repo branch feat/nexterm-remote | 2 | 3faca1bc, 9bd1436e, e14d8687, e4ae8ac0, 5db6853b, 44157190, cfa61f5a |
| N3b | S36 | worker | 2 | 74ca2df |
| N7 | S36,L16 | worker | 2 | |

## Log

- L1 — User (verbatim): "revisa mi proyecto para ver y corregir todos los bugs y mejoras ya que hay full cosas mal y como tener una app para control desde el celular"
- L2 — Baseline 2026-12-07: tsc OK; vitest 96 files / 1258 tests pass; cargo fmt OK; clippy FAILS (2 errors, rust 1.100 lints); cargo test pending.
- L4 — T8: S28 partial; frontend cannot read temp edit files (capabilities/default.json allows metadata only). Decision (parent): do NOT widen fs capability; add T8b = Rust command returning SHA-256 of a file confined to the NexTerm edit temp dir, used by RemoteEditCoordinator for content comparison.
- L5 — Verifiers: T7 PASS; T6 S19 FAIL (hung attempt blocks queue; lost error) -> T6b; T9 S29/S31/S32 regressions -> T9b; T8 S25-S27 PASS, S28 partial -> T8b.
- L6 — User: mobile client = "ya tengo una app revisa /Users/desarrollo/Documents/TWS/launcher"; features "sftp" + "Terminal interactiva"; integration "API local de NexTerm vía el SSH actual (recomendado)"; launcher repo "Sí, en una rama nueva".
- L7 — User approved docs/REMOTE_CONTROL.md (0bae1b4): "Aprobado, implementar"; production sessions: "Todo, con confirmación en la PC"; Android biometric step-up: "Sí, siempre" (every new terminal or upload).
- L8 — T1 verifier: S2,S4,S6 PASS; S3 FAIL (no fsync of file+dir on create/replace, vault.rs:490-520, fs_secure/mod.rs:61-77); S5 FAIL (bastion secret stored under jumpHost.id not deleted, ConnectionDialog.tsx:468-485 vs commands/profile.rs:139-149); S7 FAIL (import_profiles and reorder_profiles mutate memory before save, commands/profile.rs:180-193,553-560). Probes in /tmp/nexterm-t1.IQ6Nhuif. -> T1b.
- L9 — T4b 07916e6 verifier (inspection only): S13 FAIL: SFTP takes per-session write lock then re-locks global mutex and holds write during subsystem open/close (commands/sftp.rs:210-239,288-305); remote tunnel holds write across tcpip_forward/cancel (commands/tunnel.rs:145-191,300-322); queued writer blocks disconnect's read (tokio RwLock fairness) so SSH close may never be sent; PTY/SFTP/exec channel opens have no timeout. S14 FAIL: local listener task starts accepting and emits Active before reservation is published; stop_tunnel abort() does not await listener release, so immediate rebind of same port can fail (proposed test cancelled_local_start_releases_port_before_returning). -> T4c.
- L10 — T4c 99e858b re-verify: all L9 items PASS except remote start still holds per-session write lock while awaiting tcpip_forward reply (bounded 15s; russh 0.50.4 tcpip_forward takes &mut self). Regression: on remote start/cancel timeout the code disconnects the whole SSH session (ssh/tunnel.rs:389-394,922-927), killing terminals. Parent decision (T4d): never disconnect the session on a forward timeout; on start timeout with a known port send cancel_tcpip_forward for that host:port; with port 0 surface a warning that the server-side listener may linger until disconnect; on cancel timeout report error only. Do not patch/upgrade russh (dependency change) in this feature; residual 15s write-lock window accepted and documented.
- L11 — All audit findings S1-S34 committed (f2a30b4..5b79939). Final checks on 5b79939: cargo test 582 pass, clippy -D warnings ok, fmt ok, tsc ok, vitest 105 files / 1344 tests pass. Residual (accepted): up to 15s per-session write lock during remote tcpip_forward (russh &mut self). Not tested against real SSH servers.
- L12 — N3 124f1be verifier: invitation single-use/expiry/approval PASS; crypto PASS (desktop); lifecycle PASS; limits PASS. FAIL items: (a) a same-UID relaying process could MITM post-auth frames (no per-frame auth) — parent decision: out of the approved threat model (docs/REMOTE_CONTROL.md excludes desktop malware; network path is covered by SSH host-key trust from L1); document explicitly, no per-frame MAC in v1. (b) vault approval write: if parent-dir fsync fails after rename, N3 replies PAIRING_DENIED but the device may reappear on reopen (fs_secure/mod.rs:64-68,84-93; remote/pairing.rs:274-282) -> N3b: treat post-rename failure as committed-uncertain (reload from disk, report uncertain, never a definitive deny), add verifier test rejected_approval_leaves_encrypted_vault_byte_identical. (c) prod bundle: parent ran `vite build` to a temp dir: only i18n strings present, no remote_* invoke names -> panel tree-shaken: PASS.
- L13 — N3b 74ca2df (cargo 606 ok). L3 launcher e14d8687 (JUnit 22/22, compile ok): pairing by pasted invitation, Keystore key, requireUserPresence() with androidx.biometric. User decision on QR: "Escanear con la cámara" (add a ZXing-based scanner, no Google services). Open: N3 returns UNAUTHENTICATED for revoked/unknown/busy alike -> distinguish in N4.
- L14 — N4b 449d2e5 (cargo 616, vitest 1349, prod bundle has no remote_* invokes). N5 blocked: approved doc required root confinement resistant to symlink races; NexTerm SFTP cannot guarantee it. User decision (verbatim choice): "Mismo acceso que el usuario SSH (recomendado)" — the phone sees the same filesystem the SSH user sees via NexTerm on the desktop, no root confinement; production and unclassified sessions still require single-use desktop approval. Update docs/REMOTE_CONTROL.md accordingly.
- L15 — Remote control v1 implemented on both sides. NexTerm 3992ef3: cargo 622, clippy/fmt ok, tsc ok, vitest 1352; prod bundle has no remote_* invokes. Launcher cfa61f5a: JUnit nexterm 47 + mac 687 pass, assembleDebug ok (parent fixed a raw-string JSON escaping bug in NexTermFiles.kt caught by FilesRemoteTest). Not verified: real Mac+Android end-to-end, bridge inclusion/signing in installed .app, suspend on hardware, SFTP servers without OpenSSH extensions. Known limits: 15s per-session write lock during remote tcpip_forward; sftp.list enumerates whole dir per page; no cancel-by-rid before channel; sftp.stat does not distinguish not-found; remote panel is dev-only until real-device validation.
- L16 — User (verbatim): "debe ser permenente la conexion". Choices: "Todo, también el bloqueo del vault" (remote access enable survives NexTerm restart, sleep/suspend and vault lock; device keys must live outside the vault, e.g. macOS Keychain) and "No contar actividad del teléfono" (phone activity does not reset vault idle auto-lock). Disable toggle, revocation and vault reset still turn access off. Supersedes the lifecycle part of S36/N3 (lock/suspend/restart invalidation). -> N7.
- L17 — User (verbatim): "esta tedioso eso debe ser mas facil de usar". Chosen simplifications: "Emparejar con un toque" (scan QR, desktop just clicks Permitir; no typing the 6-digit code), "Todas las sesiones, sin compartir una a una" (phone sees all connected sessions with terminal + files; production still requires desktop approval), "Entrar directo desde el teléfono" (tapping NexTerm opens the session list, auto reconnect). Not chosen: panel in the normal installed build (stays dev-only). Biometric: "Mantener cada vez". -> N8 (desktop) + L7 (phone).
- L18 — User (verbatim): "es iuncomodo aprobar cada rato en la pc si se supone que voya estar en remoto desde el vell". Choice: "Huella + aviso en el teléfono (recomendado)" — no desktop approval at all; for production/unclassified sessions the phone shows a "Esto es PRODUCCIÓN" warning and requires biometric (already every time); same for overwriting files. Supersedes S37 desktop-approval part ("Todo, con confirmación en la PC"). -> N9 (desktop: remove approval gate, expose a `protected` flag in sessions.list) + L8 (phone warning). Real-device bug in progress: every phone terminal.open returns TERMINAL_FAILED.
- L3 — User decisions: "Todo (38), por fases: altas primero"; "Control remoto del escritorio".

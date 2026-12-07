# NexTerm remote control from a phone

**Status:** Proposed for approval (ODD audit-fixes T10 / S35). No implementation is approved by this document.

## Goals and non-goals

- Let a paired phone see explicitly shared, connected desktop SSH sessions, use a terminal on them,
  view summary metrics, and start or stop desktop-approved tunnel configurations.
- Keep the desktop as the SSH client, policy authority, and place to approve or revoke devices.
  Make access from outside the LAN and read-only SFTP browsing separate opt-ins, not MVP requirements.
- Do not mirror the desktop screen or control the OS. Do not expose arbitrary SSH connection setup,
  host-key acceptance, MFA responses, profile management, file transfers, or a general command API.
- Do not export vault material, SSH credentials, or keys. A shell can still display secrets accessible
  to its SSH identity; terminal access is not equivalent to a read-only dashboard.

## Threat model

| Threat | Design response and limits |
| --- | --- |
| LAN peer or malicious Wi-Fi/DNS | Authenticate the HTTPS endpoint before loading the client; validate the paired desktop identity before device authentication. Apply origin checks, replay protection, and connection limits. A peer can still disrupt availability. |
| Stolen phone | Require possession of its device key and local user verification for sensitive actions; cap session and write-lease lifetimes. Revoke from the desktop. An unlocked stolen phone may retain its already-granted access until expiry or revocation. |
| Malicious or compromised relay | A future relay sees routing metadata and ciphertext, not application data or keys; it can drop, delay, or correlate traffic. It must not deliver executable client code. |
| Hostile SSH output or websites | Treat terminal bytes, filenames, and metadata as untrusted display data. No clipboard/title/link side effects from terminal output; no cross-origin control. |
| Desktop malware or compromised phone OS/browser | Out of scope, as are a compromised desktop administrator and attacks on SSH targets after legitimate shell access. Neither pairing nor TLS protects a compromised endpoint. |

## Fit with the current code

- `src-tauri/src/lib.rs` manages `AppState`, installs the watchdog in `setup`, and registers
  local IPC through `generate_handler!`. The new controller would live beside IPC, not behind
  an invocation bridge. `src-tauri/tauri.conf.json` has a desktop IPC-oriented CSP;
  `src-tauri/capabilities/default.json` applies to `main`. Leave both boundaries intact.
  Serve a separate phone build without Tauri APIs, desktop assets, or plugin permissions.
- `src-tauri/src/state.rs` holds shared session handles (terminal, tunnel, monitoring and SFTP state),
  profiles, the SSH vault and a separate password store. `commands/connection.rs` builds a broad
  `SessionInfo`; the remote API needs a narrower projection, not that struct on the wire.
- `commands/terminal.rs` passes a `Channel<TerminalEvent>` into `ssh/terminal.rs`. The PTY task
  owns the SSH channel and sends bytes from normal and extended data as `Output`, plus `Closed`
  and `Error` events. This is a per-terminal IPC channel, **not** a global Tauri event broadcast.
  `src/features/terminal/useTerminal.ts` converts the bytes to `Uint8Array` for xterm.js.
  Keep that adapter and introduce a typed, transport-neutral sink at the PTY source.
- `commands/monitoring.rs` uses its own `Channel<MetricEvent>`; `ssh/monitoring.rs` replaces the
  existing session sampler on start. Fan out one sampler rather than restarting it from a phone.
  `commands/tunnel.rs` already defines tunnel lifecycle operations; extract a shared service around
  those transitions. In a later SFTP slice, reuse the directory/stat service, not the transfer or
  desktop file-opening commands in `commands/sftp.rs`.
- Treat S13/S14 (session-lock and tunnel lifecycle work) as prerequisites to exposing those paths.
  Acquire handles and validate IDs under the shared lock, release it before SSH I/O or queue waits,
  then recheck generation and authorization before committing results. Preserve desktop behavior.

## Architecture decision

| Option | Benefits | Costs and decision |
| --- | --- | --- |
| A. Embedded Rust `axum` HTTPS/WSS + bundled phone PWA | Same desktop process and state, local traffic, no client install, no data-plane service | LAN only; browser TLS onboarding and mobile testing are release gates. **Recommend for Phase 1** with browser-trusted TLS as described below. |
| B. Optional cloud rendezvous/relay or private overlay | Reaches a desktop off-LAN without router port forwarding | Opt-in Phase 2. Workers/Durable Objects can match outbound connections and forward opaque ciphertext; adds uptime, abuse, metadata, and cost obligations. Tailscale offers encrypted private routing with simpler operations, but users must install and trust the overlay/control plane. Keep application authorization either way. |
| C. Tauri mobile companion (iOS/Android) | Native networking can enforce QR certificate pins; OS keystore and biometric UX | Adds signing, store distribution, permissions, and platform maintenance. Use as the Phase 1 fallback if strict self-signed pinning is mandatory or browser onboarding fails; preferred first client for an untrusted cloud relay. No mobile SSH stack or vault. |

Phase 1: one explicitly selected interface, a separate phone PWA, and only already-connected
sessions. No automatic discovery, router configuration, or WAN listener. Phase 1 can ship in
read-only then control slices behind the same security gate. Phase 2 is independently approved;
prefer a private overlay for a small self-hosted audience. If a NexTerm relay is justified, carry
an audited authenticated end-to-end channel between paired desktop and phone (e.g. a reviewed
Noise implementation with paired static keys, fresh ephemeral keys, transcript binding, and replay
protection). Both dial out over TLS; relay TLS and routing tickets are not E2EE authentication.
Relay only the authorized app protocol, never a generic network tunnel. Use an independently
installed client; a PWA fetched from an untrusted relay would let it replace the JavaScript and
read decrypted data. Do not ship browser relay mode without an independent code-trust solution.

### TLS onboarding: browser trust is not certificate pinning

- **PWA default:** use a browser-trusted certificate for a stable, per-desktop DNS hostname that
  resolves to the selected private IP on the LAN. Prototype DNS-01 issuance/renewal and private or
  split DNS. Neither issuance nor renewal should require inbound Internet access. Use a random
  hostname label (public certificates can expose it through transparency logs), and do not ship
  shared DNS credentials. The listener must fail closed if the certificate or interface is invalid.
- A normal Safari/Chrome PWA cannot inspect the TLS peer certificate or override validation with
  a QR fingerprint. A self-signed `https://192.168.x.y` plus a warning click-through is **not** a
  supported path. An independently installed, verified trust anchor might suit managed phones,
  but is not app-enforced pinning and is not the consumer onboarding path.
- In the PWA, pin the desktop **application signing key** from the QR in browser storage after
  TLS validation and still require a signed fresh challenge. This adds desktop identity continuity;
  it does not replace Web PKI or protect a first load whose trusted origin serves malicious code.
- **Native option:** present a self-signed desktop TLS certificate, pin its SHA-256 SPKI from the QR
  before trusting any TLS payload, and require proof of the separate desktop signing key. Put this
  validation in the native networking layer, not the webview. Never accept arbitrary certificates
  on mismatch. Identity or pinned TLS key changes require local re-pairing; routine PWA certificate
  renewal need not rotate the application key. QR pinning does not silently fall back to Web PKI.

## Pairing and device lifecycle

1. On the desktop, unlock the SSH vault, select an eligible LAN interface and enable remote access.
   Open **Pair phone**. Show the canonical HTTPS origin, SHA-256 desktop signing-key fingerprint,
   and an expiring QR (suggested 90 seconds) with protocol version and a random, one-use token.
   For native self-signed mode also include the TLS SPKI fingerprint. Use a URL fragment for the
   bootstrap data; strip it from history immediately and never send it in a query, referrer, or log.
2. The phone loads the client only through the appropriate TLS trust path, checks the signed
   server challenge against the QR pin, and creates its own key. Use a non-exportable P-256 Web
   Crypto key per browser profile and store the handle in IndexedDB; native uses the OS keystore.
   Prove possession over a fresh nonce, origin, version, and pairing transcript. For the browser,
   also enroll a WebAuthn credential with user verification for step-up; use the exact RP hostname.
   A potentially synced passkey alone is not the device identity. Clearing browser storage requires
   re-pairing.
3. Atomically reserve the token for the first valid attempt. Both screens show a short comparison
   code derived from the transcript. The person checks the physical phone and approves locally,
   selects scopes and eligible profiles, and gives the device a name. Expiry, denial, and cancel
   burn the token; no access token is issued to a pending device. A stolen scan can deny pairing,
   but cannot bypass the desktop approval and code check.
4. Persist the pairing ID, keys/credential verifier, scopes, approved profiles, and revocation state
   in a separate owner-only Desktop device registry; protect the desktop identity private key in
   the OS credential store. Show online devices, last-seen time, scopes, and revoke/disable actions
   on the desktop. Revoke immediately across sockets, leases, subscriptions and outstanding grants;
   keep a revocation record, and require a new pairing rather than resurrecting a revoked key.

## Authentication, enablement, and revocation

- Off at launch and by default. Bind an exact address on a chosen non-public LAN interface, not
  `0.0.0.0` or `::`; show the address/port and require explicit re-enable after address/interface
  change, vault lock/reset, suspend, quit, or app restart. Do not alter the firewall automatically.
- Hook both the manual vault commands and `lib.rs` watchdog into a common remote-disable gate.
  Suspend also disables remote access even where the current watchdog leaves the SSH vault unlocked.
  Phase 1 requires an initialized, unlocked SSH vault. Do not consult the independent password store.
  Atomically invalidate an enablement epoch before canceling remote work and closing the listener;
  recheck at dispatch and before side effects. Unlocking alone does not restart it. Keep the desktop's
  own SSH lifecycle unchanged. Work already sent to the SSH server cannot be recalled.
- Authenticate each WSS connection with a signed, one-use challenge (include the socket challenge,
  paired identity, protocol version, and desktop origin). Require a registered key, current epoch,
  and exact browser `Origin`/expected HTTP host. Validate native clients with the same proof and
  an explicit native handshake path; a missing `Origin` is never a browser bypass. No CORS,
  wildcard origin, cookie auth, URL bearer tokens, or HTTP fallback. Limit unauthenticated time.
- Issue an opaque random session token (start with a five-minute TTL), held only in phone memory,
  tied to the authenticated socket, device and epoch. Renewal and reconnect need a fresh signed
  challenge. Enforce an idle timeout and a maximum control lifetime before user verification;
  backgrounding the phone should drop write control and require it to be reacquired.
- For starting or stopping a tunnel, opening a phone PTY, or acquiring terminal write control,
  require fresh WebAuthn user verification (native: biometric/device PIN-gated proof) over a server challenge bound to
  device, operation, target, and parameters. Any confirmation grant is single-use, short-lived,
  and invalidated by policy changes or revocation. The phone never submits a desktop password.
- Rate-limit unauthenticated handshakes and pairing by source and globally; limit authenticated
  requests, streams, and bytes per device. Log device ID, action category, target alias and outcome,
  not tokens, proofs, paths, terminal content, raw metrics, or SSH credentials. No phone-side
  persistence of session payloads; cache only static PWA assets, if needed for installation.

## Authorization and safety

Every request passes a closed, typed dispatcher. Validate current device scope, desktop opt-in,
selected resource membership and generation (including on subscription delivery); unshared IDs
must not be enumerable. Resource IDs are opaque aliases resolved within the allowed session,
not filesystem paths, Tauri command names, or user-supplied network destinations.

| Scope | Wire operations | Desktop service and additional constraints |
| --- | --- | --- |
| `sessions.read` | `sessions.list` | Project sanitized aliases and status from connected, explicitly shared sessions; no auth/profile structs or SSH usernames by default. |
| `metrics.read` | `metrics.subscribe`, `metrics.unsubscribe` | Share the monitoring sampler. Publish latest CPU, memory and network summaries; no process command lines, kill, or client-supplied shell commands. |
| `terminal.view` | `terminal.subscribe`, `terminal.unsubscribe` | Access only an explicitly shared PTY or one owned by this device; live bytes only for desktop PTYs, no historical scrollback. |
| `terminal.control` (also needs `.view`) | `terminal.open`, `terminal.acquire`, `terminal.input`, `terminal.resize`, `terminal.close` | Open a dedicated phone PTY on an eligible SSH session. Single expiring writer lease; deny remote write/resize/close on desktop PTYs in Phase 1. Desktop can terminate the phone PTY at any time. |
| `tunnels.read` / `tunnels.control` | `tunnels.list` / `tunnels.start`, `tunnels.stop` | Inspect or toggle only explicitly approved tunnel configurations through the shared lifecycle. Bind approval to the configuration revision. Default control to fixed-target loopback local forwards; no create/remove, host/port changes, SOCKS, or remote forwarding in Phase 1. Confirm both start and disruption-causing stop. |
| `sftp.browse` (optional later) | `sftp.list`, `sftp.stat` | Metadata only under a desktop-selected remote root. Use canonical, session-scoped handles; deny symlink traversal and fail closed if root confinement cannot be guaranteed. No local paths, downloads, or file mutations. |

Keep existing desktop production/paste and destructive-operation dialogs. The desktop paste guard
in `src/features/terminal/TerminalView.tsx` is not backend authorization. Define a locally owned
classification for remote policy; the Rust `ConnectionProfile` does not currently store the
frontend `environment` field. Treat unclassified targets as protected for mutations. Block remote
terminal input, resize and tunnel mutations on production in Phase 1; don't attempt to distinguish
safe commands from arbitrary PTY bytes. On eligible non-production sessions the PWA retains risky
paste confirmation; also apply desktop confirmation where configured for disruptive operations.
Capture confirmation on a named target and revalidate before execution. Do not offer a paste or
command-filter bypass for production. There is no remote `ssh_exec`, vault/password manager,
known-host approval, keygen, Docker/Proxmox action, or desktop filesystem API. Never serialize
vault state or reusable SSH credentials. A writable shell gives the SSH user's privileges; prefer
least-privilege SSH identities and show that warning when granting terminal control.

## Wire protocol (v1 draft)

One same-origin WSS socket (`/remote/v1/ws`) per active client; use a versioned, tagged JSON
schema (`serde`) with explicit size/range limits, unknown-operation rejection and stable error codes.
Authenticate before accepting operation frames. `rid` correlates a request and response; `sid`
is the temporary socket-bound session token, never a desktop SSH session ID. Use dedicated tagged
variants for auth and stream control. Representative frames (each line is a separate frame):

```jsonl
{"v":1,"type":"challenge","nonce":"<base64url>","desktopProof":"<signature>"}
{"v":1,"type":"authenticate","device":"d1","proof":"<signature>"}
{"v":1,"type":"authenticated","sid":"<opaque-token>","expiresInSec":300}
{"v":1,"type":"request","sid":"<opaque-token>","rid":"r1","op":"terminal.subscribe","params":{"session":"s1","terminal":"t2"}}
{"v":1,"type":"response","rid":"r1","ok":true,"result":{"stream":"p7","generation":"g1","nextSeq":1}}
{"v":1,"type":"event","stream":"p7","generation":"g1","seq":1,"event":"terminal.output","data":{"bytesB64":"aGkNCg=="}}
{"v":1,"type":"ack","sid":"<opaque-token>","stream":"p7","generation":"g1","seq":1}
{"v":1,"type":"response","rid":"r2","ok":false,"error":{"code":"CONFIRMATION_REQUIRED"}}
```

- Multiplex terminal, tunnel state, and metric events by stream ID. Order is per stream and
  generation, not global. Invalidate a stream on resource or grant changes. `terminal.input`
  carries Base64 bytes and the writer lease; a success means accepted into the PTY queue, not
  executed by the shell. Bound input/paste size and dimensions. Distinguish closed/error from
  output; send typed errors without internal paths or raw SSH errors.
- Start with a 64 KiB JSON frame limit and a 256 KiB (decoded bytes) terminal ring per owned PTY,
  plus a global memory cap and a bounded per-device send queue. ACK the highest contiguous sequence
  after xterm has consumed it. Keep control messages responsive; coalesce metrics to the latest
  value. Never stall a desktop PTY or sampler on a slow phone. On terminal lag, signal a gap or
  disconnect instead of silently skipping bytes. Expire buffers on lock, revoke, close or timeout.
- Use heartbeat and jittered reconnect while enabled. After a fresh challenge and scope check,
  re-list sessions/tunnels, resubscribe, and resume a phone-owned PTY only within a short grace
  period (e.g. 30s), if the same emulator is alive and all bytes after its ACK are available for the
  same generation. Otherwise show a gap and offer a new PTY, not a raw byte suffix as a snapshot.
  Desktop PTY viewers resubscribe live without history. Drop the writer lease on link loss; do not
  replay keystrokes, resize requests or mutations. On ambiguous tunnel results fetch state; dedupe
  mutation request IDs within the device/enablement epoch. Close abandoned phone PTYs after grace.
- On lock, revocation or global disable, also cancel pending starts and stop tunnels started by a
  remote device using the normal lifecycle service. Do not stop unrelated desktop-owned tunnels;
  report cleanup failures locally. A brief phone disconnect alone does not toggle tunnel state.

## Phone and desktop UI

- **Pairing:** QR deep link, comparison code, approval progress, clear trust failures, and a retry
  that always asks for a new QR after expiry. Never suggest bypassing a certificate warning.
- **Sessions / metrics:** shared session cards, aliases, environment badges, connected/locked/offline
  state, metric freshness, and only tabs permitted for the selected session.
- **Terminal:** xterm.js with FitAddon for a phone-owned PTY, touch scrolling, portrait/landscape
  sizing, debounced resize, explicit input focus, and Ctrl/Alt/Esc/Tab/arrows in a soft-key bar.
  Support IME and risky-paste review. For view-only desktop PTYs keep the desktop dimensions and
  let the user scroll rather than resizing the PTY. Disable terminal-driven clipboard and URL
  handlers. Show read-only, writer-lease, gap and reconnect states; make quit/close easy to find.
- **Tunnels / optional Files:** show state and impact on start/stop, a fresh confirmation, and the
  resulting state. If approved, Files shows only scoped breadcrumbs, names, and metadata.
- **Desktop:** explicit enable/disable, interface and fingerprint, shared sessions and production
  policy, pending approvals, active devices, revocation, and a visible remote-access indicator.

## Ordered implementation units and gates

Aim for about 400 changed lines per reviewable unit, including tests; split a unit if needed.
Land transport and adapters dark. Do not expose capability slices without the TLS, pairing,
authorization, and lock/revoke gates. No runner is needed for this document (test-first exception:
passive design only, no runnable behavior changes). Implement future behavior units test-first.

| Unit | Change | Acceptance tests |
| --- | --- | --- |
| 1 | Prototype per-desktop trusted DNS/TLS, WSS and PWA installation on physical iOS/Android; select trust path before product code. | Secure context, renewal, IP change, DNS misdirection, invalid TLS, and available WebAuthn/IndexedDB flows. No warning bypass. |
| 2 | Extract transport-neutral session projection and metrics/event adapters, using the existing `AppState`. | Desktop parity; single metrics sampler; cancellation and no lock held across SSH waits. |
| 3 | Add disabled-by-default listener and common disable/epoch gate; serve isolated static assets. | Exact address binding, host/origin checks, no wildcard or fallback, CSP, lock/reset/suspend and interface-change races. |
| 4 | Add desktop identity, QR bootstrap, approvals, per-device keys, and revocation registry. | Expiry, concurrent token use, wrong pin/code, signed transcript replay, persistence, and default-deny approval. |
| 5 | Add socket authentication, step-up and per-resource dispatcher; ship read-only sessions and metrics UI. | Scope/ID isolation, rate/size bounds, stale lease/grant rejection, revoke while streaming, and offline state on phone. |
| 6 | Add terminal sink, bounded multiplexing, reconnect, then dedicated PTY and mobile terminal controls. | Byte fidelity, lag/gaps, no input replay, lease races, production denial, desktop IPC parity and mobile IME/orientation. |
| 7 | Extract and expose guarded tunnel toggles and their UI. | Start/stop races, mutation dedupe, fixed configuration, confirmation/cancel and ownership-aware cleanup. |
| 8 | If approved, add metadata-only SFTP and/or Phase 2 connectivity in separate slices. | Root and symlink confinement; for relay/overlay test peer identity, revocation, reconnect, and relay metadata/ciphertext boundaries. |

Candidate crates (select and review in the relevant unit): `axum` (`ws`), `rustls`/`tokio-rustls`
(or `axum-server` with rustls), `tower`/`tower-http` for service middleware and response headers,
`qrcode` for QR rendering, `p256` and `webauthn-rs` for proofs/user verification, and `keyring`
for desktop key storage. `rcgen` only for a self-signed native path and `snow` only if a custom
relay is approved. Reuse existing `tokio`, `tokio-util`, `serde`, `rand`, `sha2` and `base64`.
Keep xterm.js/FitAddon in a PWA build distinct from the desktop bundle. Test against fake service
adapters first and cover transport and lifecycle with deterministic integration tests; exercise
TLS onboarding and mobile input on real devices before shipping. Keep the feature off by default.

## Risks and decisions for approval

1. **TLS and supported devices:** Is a LAN PWA with browser-trusted HTTPS and a QR application-key
   pin acceptable? If self-signed QR TLS pinning is mandatory, approve native first. Who operates
   DNS and renewal, and which iOS/Android and desktop OS versions must work?
2. **Scope:** Approve dedicated phone PTYs (desktop terminals view-only), no production writes,
   and loopback-only preconfigured tunnel control? Is metadata-only SFTP worth a later slice?
3. **Lifecycle:** Approve requiring a configured/unlocked SSH vault, explicit re-enable after lock
   or sleep, and stopping remote-started tunnels on disable/revoke? These favor safety over
   unattended availability and may interrupt phone-created forwards.
4. **Off-LAN:** Is LAN sufficient first? If not, prefer a user-managed overlay or fund and operate
   a NexTerm E2EE relay? Agree on the relay's metadata retention and client distribution first.

Main release risks: local DNS/firewall variability, browser credential and backgrounding differences,
PTY output as sensitive data, and races during cancellation. Block release on failed trust bootstrap
or inability to enforce resource policy at the desktop; never relax those checks for onboarding.

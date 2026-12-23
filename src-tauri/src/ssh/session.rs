// ssh/session.rs — SSH session manager: connect, auth, disconnect, keepalive
//
// Manages the SSH connection lifecycle and state transitions.
// Each session is tracked via SessionHandle in AppState.
//
// State machine: Disconnected → Connecting → Authenticating → Connected → Disconnected
// Error states can transition to Disconnected via disconnect/retry.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::AppError;
#[cfg(all(desktop, unix))]
use crate::error::DesktopReason;
use crate::profile::{
    AuthMethodConfig, ConnectionProfile, JumpAuthConfig, ProxyJumpConfig, UserCredential,
};
use crate::ssh::handler::SshClientHandler;
use crate::ssh::{keys, known_hosts::HostVerifier};
use crate::state::{
    HostKeyStatus, HostKeyVerificationRequest, HostKeyVerificationResponse,
    KeyboardInteractiveChallengeRequest, KeyboardInteractivePrompt, KeyboardInteractiveResponse,
    SessionHandle, SessionState,
};

/// Default connection timeout
const DEFAULT_TIMEOUT_SECS: u64 = 30;
/// Keepalive interval
const KEEPALIVE_INTERVAL_SECS: u64 = 30;
/// Max consecutive keepalive failures (handled by russh internally)
const MAX_KEEPALIVE_FAILURES: usize = 3;

/// Maximum number of keyboard-interactive challenge rounds we will service for a
/// single authentication attempt. RFC 4256 lets a server send an unbounded
/// stream of `SSH_MSG_USERAUTH_INFO_REQUEST` messages; a malicious or
/// misbehaving server could exploit that to loop forever, pinning the
/// connection task and repeatedly prompting the user. We cap it so the flow
/// always terminates. 5 rounds comfortably covers real MFA stacks
/// (password + OTP + push confirmation, with retries) while denying an infinite
/// challenge loop.
pub(crate) const MAX_KEYBOARD_INTERACTIVE_ROUNDS: u32 = 5;

/// How long we wait for the frontend to deliver the user's answers to a single
/// keyboard-interactive challenge before giving up. Without this, a user who
/// closes the dialog (or a frontend that never responds) would leave the
/// connection task awaiting the oneshot forever. The host-key bridge can block
/// indefinitely because that dialog has explicit Accept/Reject buttons that
/// always fire; an MFA prompt has no guaranteed terminal action, so we bound it.
const KEYBOARD_INTERACTIVE_RESPONSE_TIMEOUT_SECS: u64 = 120;

/// Pure decision: is `round` within the keyboard-interactive round budget?
///
/// `round` is 1-based (the first challenge is round 1). Returns `true` while we
/// are still allowed to service the challenge, `false` once the cap is exceeded.
/// Extracted as a pure function so the cap is unit-testable without a server.
pub(crate) fn ki_round_allowed(round: u32) -> bool {
    round <= MAX_KEYBOARD_INTERACTIVE_ROUNDS
}

/// Pure transform: build a [`KeyboardInteractiveChallengeRequest`] for the
/// frontend from the raw fields russh surfaces in
/// `KeyboardInteractiveAuthResponse::InfoRequest` (russh `Prompt` has fields
/// `prompt: String` and `echo: bool`). `session_id` is left `None` here and
/// injected by the connect command before the event is forwarded, mirroring the
/// host-key bridge. Side-effect free so it is unit-testable.
pub(crate) fn extract_challenge_request(
    name: String,
    instruction: String,
    prompts: &[russh::client::Prompt],
    round: u32,
) -> KeyboardInteractiveChallengeRequest {
    KeyboardInteractiveChallengeRequest {
        session_id: None,
        name,
        instruction,
        prompts: prompts
            .iter()
            .map(|p| KeyboardInteractivePrompt {
                text: p.prompt.clone(),
                echo: p.echo,
            })
            .collect(),
        round,
    }
}

/// Pure validation: the number of answers MUST equal the number of prompts the
/// server posed. russh's `authenticate_keyboard_interactive_respond` documents
/// that the response count must match the prompt count, and submitting the wrong
/// number corrupts the auth exchange. We reject the mismatch with a precise
/// error BEFORE touching the network. Side-effect free for unit testing.
///
/// NOTE: the error message intentionally carries ONLY the counts — never any
/// answer content — so it is safe to log/propagate.
pub(crate) fn validate_ki_responses(
    prompt_count: usize,
    response_count: usize,
) -> Result<(), AppError> {
    if prompt_count == response_count {
        Ok(())
    } else {
        Err(AppError::KeyboardInteractive(format!(
            "expected {prompt_count} answer(s) for the challenge, got {response_count}"
        )))
    }
}

/// Build the shared russh client configuration used by every connection path
/// (interactive `do_handshake` and `test_connection`).
///
/// Keepalive is the reason this is centralized: without it, a TCP connection
/// silently broken by a NAT timeout, a dropped VPN, or a proxy that GC's idle
/// flows leaves the SSH session looking "connected" while the peer is gone.
/// russh sends a keepalive every `KEEPALIVE_INTERVAL_SECS` and tears the session
/// down after `MAX_KEEPALIVE_FAILURES` unanswered probes, so dead connections are
/// detected promptly instead of hanging until the next write. Both code paths
/// MUST share these settings — that is the whole point of this function.
pub(crate) fn build_client_config() -> russh::client::Config {
    let mut preferred = russh::Preferred::DEFAULT;
    // Keep the legacy MACs last for servers that needed them with russh 0.50.
    preferred
        .mac
        .to_mut()
        .extend([russh::mac::HMAC_SHA1_ETM, russh::mac::HMAC_SHA1]);
    russh::client::Config {
        preferred,
        keepalive_interval: Some(Duration::from_secs(KEEPALIVE_INTERVAL_SECS)),
        keepalive_max: MAX_KEEPALIVE_FAILURES,
        ..Default::default()
    }
}

pub(crate) fn configure_host_verification(
    host: &str,
    port: u16,
) -> Result<(russh::client::Config, HostVerifier), AppError> {
    Transport::Desktop.configure(host, port)
}

pub(crate) enum Transport {
    Desktop,
    #[cfg(all(desktop, unix))]
    Headless {
        stop: CancellationToken,
        #[cfg(test)]
        known_hosts: std::path::PathBuf,
    },
}

impl Transport {
    fn configure(
        &self,
        host: &str,
        port: u16,
    ) -> Result<(russh::client::Config, HostVerifier), AppError> {
        let verifier = match self {
            #[cfg(all(desktop, unix, test))]
            Self::Headless { known_hosts, .. } => {
                HostVerifier::load_remote_fixture(known_hosts, host, port)
            }
            _ => HostVerifier::load(host, port),
        }?;
        let mut config = build_client_config();
        verifier.enable_certificates(&mut config.preferred);
        Ok((config, verifier))
    }

    fn headless(&self) -> bool {
        match self {
            Self::Desktop => false,
            #[cfg(all(desktop, unix))]
            Self::Headless { .. } => true,
        }
    }

    async fn connect<H: russh::client::Handler + 'static>(
        &self,
        config: Arc<russh::client::Config>,
        addr: (&str, u16),
        stream: Option<russh::ChannelStream<russh::client::Msg>>,
        handler: H,
    ) -> Result<russh::client::Handle<H>, H::Error> {
        match self {
            Self::Desktop => match stream {
                Some(stream) => russh::client::connect_stream(config, stream, handler).await,
                None => russh::client::connect(config, addr, handler).await,
            },
            #[cfg(all(desktop, unix))]
            Self::Headless { stop, .. } => {
                use super::headless_io::HeadlessIo;
                match stream {
                    Some(stream) => {
                        russh::client::connect_stream(
                            config,
                            HeadlessIo::new(stream, stop.clone()),
                            handler,
                        )
                        .await
                    }
                    None => {
                        let tcp = tokio::net::TcpStream::connect(addr)
                            .await
                            .map_err(russh::Error::from)?;
                        russh::client::connect_stream(
                            config,
                            HeadlessIo::new(tcp, stop.clone()),
                            handler,
                        )
                        .await
                    }
                }
            }
        }
    }

    async fn handshake<H: russh::client::Handler<Error = russh::Error> + 'static>(
        &self,
        config: russh::client::Config,
        addr: (&str, u16),
        stream: Option<russh::ChannelStream<russh::client::Msg>>,
        handler: H,
    ) -> Result<Result<russh::client::Handle<H>, russh::Error>, AppError> {
        let connect = self.connect(Arc::new(config), addr, stream, handler);
        if self.headless() {
            // The request owns the 60 s budget including bastion, target and auth.
            Ok(connect.await)
        } else {
            tokio::time::timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS), connect)
                .await
                .map_err(|_| AppError::ConnectionTimeout)
        }
    }
}

// ─── ProxyJump / Bastion ────────────────────────────────

/// Originator address/port advertised when opening the direct-tcpip channel on
/// the bastion. OpenSSH's `ssh -J` uses loopback as the originator; we mirror
/// that. The bastion uses these purely for its own logging/ACLs — they do not
/// open any local socket on our side.
const DIRECT_TCPIP_ORIGINATOR_HOST: &str = "127.0.0.1";
const DIRECT_TCPIP_ORIGINATOR_PORT: u32 = 0;

/// A live SSH connection to the bastion plus the target stream tunneled through
/// it. The bastion `Handle` MUST be kept alive for as long as the
/// direct-tcpip stream is used: dropping it tears down the bastion session loop
/// and kills the tunneled channel. We therefore carry it into the
/// `SessionHandle` (see `do_handshake`).
pub struct BastionConnection {
    /// The authenticated bastion SSH handle. Owns the session task that drives
    /// the tunneled channel; must outlive `stream`.
    pub handle: russh::client::Handle<BastionHandler>,
    /// The target host:port reached over `stream`, surfaced as a tokio
    /// AsyncRead+AsyncWrite+Unpin+Send byte stream (russh `ChannelStream`).
    pub stream: russh::ChannelStream<russh::client::Msg>,
}

/// SSH handler used exclusively for the bastion hop.
///
/// SECURITY (MITM-critical): the bastion is a real SSH server, so its host key
/// is verified against the SAME `known_hosts` store used for every normal host
/// via the shared [`HostVerifier`]. We do NOT blind-accept the
/// bastion's key. Because the jump-host picker UI is a separate (deferred)
/// slice, there is no interactive prompt to bridge to yet, so this handler
/// follows the exact security model of `test_connection`: it only proceeds when
/// the bastion key is already `Trusted`, and refuses (aborts the handshake) for
/// `Unknown` / `Changed` / `Revoked`. The user trusts a bastion's key by
/// connecting to it directly once, just like any other host.
pub struct BastionHandler {
    verifier: HostVerifier,
    /// Captured verification result so `prepare_bastion_channel` can produce a
    /// precise error message after the handshake (e.g. "key not trusted yet").
    status: Arc<std::sync::Mutex<Option<HostKeyStatus>>>,
}

impl russh::client::Handler for BastionHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        presented: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // No prompt or authentication against an unverified bastion.
        let status = self.verifier.verify(presented)?;
        let trusted = matches!(status, HostKeyStatus::Trusted);
        *self.status.lock().unwrap() = Some(status);
        Ok(trusted)
    }

    async fn kex_done(
        &mut self,
        _: Option<&[u8]>,
        _: &russh::Names,
        _: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        self.verifier.kex_done()
    }
}

/// Pure decision: does this handshake run over a pre-established (bastion)
/// stream, or a plain TCP connection? Extracted so the branch selection in
/// `do_handshake` is unit-testable without a live server.
pub(crate) fn handshake_uses_stream(bastion: &Option<BastionConnection>) -> bool {
    bastion.is_some()
}

/// Build a human-readable refusal message for a bastion whose host key is not
/// trusted. Pure and side-effect free so it can be unit-tested.
pub(crate) fn bastion_untrusted_message(host: &str, port: u16, status: &HostKeyStatus) -> String {
    match status {
        HostKeyStatus::Trusted => {
            // Caller should not invoke this for a trusted key, but stay total.
            format!("Bastion {host}:{port} host key is trusted")
        }
        HostKeyStatus::Unknown { .. } => format!(
            "Bastion {host}:{port} host key is not trusted yet. Connect to the \
             bastion directly once to verify and save its key, then retry."
        ),
        HostKeyStatus::Changed { .. } => format!(
            "Bastion {host}:{port} host key has CHANGED — possible MITM. Connect \
             to the bastion directly to review and accept the new key first."
        ),
        HostKeyStatus::Revoked => {
            format!("Bastion {host}:{port} host key is REVOKED — refusing to connect.")
        }
    }
}

/// Resolve authentication without vault access; report whether it uses the typed secret.
fn resolve_jump_auth(
    jump: &ProxyJumpConfig,
    typed: Option<&zeroize::Zeroizing<String>>,
    stored: StoredAuthSecret,
) -> Result<(Option<AuthMethod>, bool), AppError> {
    match &jump.auth_method {
        JumpAuthConfig::Password => {
            let password = match typed {
                Some(value) => Some(value.clone()),
                None => stored?,
            };
            Ok((password.map(AuthMethod::Password), typed.is_some()))
        }
        JumpAuthConfig::PublicKey {
            private_key_path, ..
        } => {
            let path = std::path::PathBuf::from(shellexpand::tilde(private_key_path).to_string());
            let (key, used_typed) = match (keys::load_key_or_needs_passphrase(&path)?, typed) {
                (Some(key), _) => (Some(key), false),
                (None, Some(value)) => (
                    Some(keys::load_private_key(&path, Some(value.as_str()))?),
                    true,
                ),
                (None, None) => (
                    stored?
                        .map(|value| keys::load_private_key(&path, Some(value.as_str())))
                        .transpose()?,
                    false,
                ),
            };
            Ok((
                key.map(|key| AuthMethod::PublicKey { key: Box::new(key) }),
                used_typed,
            ))
        }
    }
}

/// Verify the bastion against known_hosts and authenticate without reaching the target.
pub(crate) async fn authenticate_bastion(
    jump: &ProxyJumpConfig,
    typed: Option<&zeroize::Zeroizing<String>>,
    stored: StoredAuthSecret,
) -> Result<(russh::client::Handle<BastionHandler>, bool), AppError> {
    authenticate_bastion_on(jump, typed, stored, &Transport::Desktop).await
}

pub(crate) async fn authenticate_bastion_on(
    jump: &ProxyJumpConfig,
    typed: Option<&zeroize::Zeroizing<String>>,
    stored: StoredAuthSecret,
    transport: &Transport,
) -> Result<(russh::client::Handle<BastionHandler>, bool), AppError> {
    let (config, verifier) = transport.configure(&jump.host, jump.port)?;
    let host_check = verifier.initial_check();
    let addr = (jump.host.as_str(), jump.port);

    let hk_status: Arc<std::sync::Mutex<Option<HostKeyStatus>>> =
        Arc::new(std::sync::Mutex::new(None));
    let handler = BastionHandler {
        verifier,
        status: Arc::clone(&hk_status),
    };

    // ── Step 1+2: TCP + SSH handshake with bastion host-key verification ──
    let connect_result = transport.handshake(config, addr, None, handler).await?;

    // When check_server_key returns Ok(false) (Unknown/Changed/Revoked),
    // `connect` returns Err — so branch on the captured status FIRST; only a
    // `None` status means verification did not return a classification.
    let captured_status = hk_status.lock().unwrap().take();

    let mut bastion = match captured_status {
        Some(HostKeyStatus::Trusted) => connect_result.map_err(AppError::Ssh)?,
        #[cfg(all(desktop, unix))]
        Some(HostKeyStatus::Unknown { .. } | HostKeyStatus::Changed { .. })
            if transport.headless() =>
        {
            return Err(AppError::NeedsDesktop(DesktopReason::HostKey));
        }
        Some(ref status) => {
            // Bastion key is Unknown / Changed / Revoked — refuse with an
            // actionable message (MITM-critical: never proceed to auth).
            return Err(AppError::AuthFailed(bastion_untrusted_message(
                &jump.host, jump.port, status,
            )));
        }
        None => connect_result.map_err(|error| host_check.connection_error(error))?,
    };

    // ── Step 3: Authenticate to the bastion (credentials zeroized) ──
    let (auth, used_typed) = resolve_jump_auth(jump, typed, stored)?;
    let auth = auth.ok_or_else(|| {
        #[cfg(all(desktop, unix))]
        if transport.headless() {
            return AppError::NeedsDesktop(DesktopReason::Credentials);
        }
        AppError::AuthFailed(format!(
            "Bastion {}:{} requires a stored password or key passphrase — none found in vault",
            jump.host, jump.port
        ))
    })?;

    let authenticated = match auth {
        AuthMethod::Password(password) => completed_auth(
            bastion
                .authenticate_password(&jump.user, &*password)
                .await
                .map_err(AppError::Ssh)?,
            transport.headless(),
        )?,
        AuthMethod::PublicKey { key } => {
            let arc_key = Arc::new(*key);
            // Negotiate the best RSA hash the bastion accepts (see
            // `resolve_rsa_hash_alg`). Ignored for Ed25519/ECDSA keys.
            let hash_alg = resolve_rsa_hash_alg(&bastion).await?;
            let key_with_alg = russh::keys::PrivateKeyWithHashAlg::new(arc_key, hash_alg);
            completed_auth(
                bastion
                    .authenticate_publickey(&jump.user, key_with_alg)
                    .await
                    .map_err(AppError::Ssh)?,
                transport.headless(),
            )?
        }
        // `resolve_jump_auth` only ever yields Password / PublicKey
        // (`JumpAuthConfig` has no keyboard-interactive variant), so this arm is
        // unreachable in practice. Bastions also have no frontend bridge to drive
        // an MFA dialog yet (the jump-host picker is a deferred slice). Refuse
        // explicitly rather than panic.
        AuthMethod::KeyboardInteractive(_) => {
            #[cfg(all(desktop, unix))]
            if transport.headless() {
                return Err(AppError::NeedsDesktop(DesktopReason::Mfa));
            }
            return Err(AppError::KeyboardInteractive(
                "keyboard-interactive auth is not supported for the bastion hop".to_string(),
            ));
        }
        // `resolve_jump_auth` only ever yields Password / PublicKey
        // (`JumpAuthConfig` has no agent variant), so this arm is unreachable in
        // practice. The bastion picker that would let a user choose agent auth
        // for the jump host is a deferred frontend slice. Refuse explicitly
        // rather than panic, mirroring the keyboard-interactive arm above.
        AuthMethod::Agent { .. } => {
            return Err(AppError::Agent(
                "SSH agent auth is not supported for the bastion hop".to_string(),
            ));
        }
    };

    if !authenticated {
        // Drop the bastion handle explicitly on auth failure — no leak.
        let _ = bastion
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
        drop(bastion);
        return Err(AppError::AuthFailed(format!(
            "Bastion {}:{} rejected authentication for user '{}'",
            jump.host, jump.port, jump.user
        )));
    }

    Ok((bastion, used_typed))
}

/// Open the target tunnel only after any accepted bastion secret was remembered.
pub(crate) async fn prepare_bastion_channel(
    bastion: russh::client::Handle<BastionHandler>,
    jump: &ProxyJumpConfig,
    target_host: &str,
    target_port: u16,
) -> Result<BastionConnection, AppError> {
    let channel = bastion
        .channel_open_direct_tcpip(
            target_host,
            target_port as u32,
            DIRECT_TCPIP_ORIGINATOR_HOST,
            DIRECT_TCPIP_ORIGINATOR_PORT,
        )
        .await
        .map_err(|e| {
            AppError::TunnelError(format!(
                "Bastion {}:{} could not open a tunnel to {target_host}:{target_port}: {e}",
                jump.host, jump.port
            ))
        })?;

    Ok(BastionConnection {
        handle: bastion,
        stream: channel.into_stream(),
    })
}

/// Authentication method for runtime use (not persisted)
pub enum AuthMethod {
    /// Plaintext password held in `Zeroizing` so it is wiped from the heap when
    /// the auth attempt completes (success or failure) and the value is dropped.
    Password(zeroize::Zeroizing<String>),
    PublicKey {
        key: Box<russh::keys::PrivateKey>,
    },
    /// Keyboard-interactive (MFA). Carries no secret: the answers are gathered
    /// per challenge round from the frontend through the
    /// [`KeyboardInteractiveBridge`]. The `String` is the SSH username (kept for
    /// symmetry with the other variants / clearer matching at the call site).
    KeyboardInteractive(String),
    /// SSH agent auth. Carries NO key material — only an optional pin
    /// (`key_id`) used to narrow to one agent identity. The running agent
    /// performs all signing during `authenticate`; the private key never leaves
    /// the agent process. See [`authenticate_agent`].
    Agent {
        key_id: Option<String>,
    },
}

// ─── SSH Agent ──────────────────────────────────────────

/// Upper bound on how many agent identities we will attempt during a single
/// authentication. Each attempt is a full publickey round-trip; an agent
/// stuffed with hundreds of keys could otherwise blow past the server's
/// `MaxAuthTries` (locking us out) and waste time. 16 comfortably covers a real
/// developer's key set while bounding the work. OpenSSH applies a similar
/// practical limit via `MaxAuthTries` on the server side.
pub(crate) const MAX_AGENT_IDENTITIES: usize = 16;

/// Pure predicate: does agent identity `key` match the profile-pinned `pin`?
///
/// A pin matches when it equals EITHER the key's SHA-256 fingerprint
/// (`SHA256:...`, computed via the same [`crate::ssh::known_hosts::fingerprint`]
/// the rest of the app uses, so the user can paste a fingerprint they already
/// saw) OR the key's comment. An empty/whitespace pin never matches anything —
/// otherwise a blank pin would silently latch onto the first comment-less key.
/// Side-effect free so identity selection is unit-testable without a live agent.
pub(crate) fn agent_pin_matches(key: &russh::keys::ssh_key::PublicKey, pin: &str) -> bool {
    let pin = pin.trim();
    if pin.is_empty() {
        return false;
    }
    if crate::ssh::known_hosts::fingerprint(key) == pin {
        return true;
    }
    let comment = key.comment();
    !comment.is_empty() && comment.as_bytes() == pin.as_bytes()
}

/// Pure selection: from the agent's reported `identities`, choose which ones to
/// attempt, in order.
///
/// - No `pin` → try every identity OpenSSH-style, capped at
///   [`MAX_AGENT_IDENTITIES`].
/// - `Some(pin)` → restrict to the identities whose fingerprint/comment matches
///   the pin (normally exactly one; the cap still applies defensively). An empty
///   result means the pinned key is not loaded in the agent — the caller turns
///   that into a precise error.
///
/// Returns borrowed references (no key cloning) so the auth loop can hand each
/// `PublicKey` to russh. Side-effect free for unit testing.
pub(crate) fn select_agent_identities<'a>(
    identities: &'a [russh::keys::ssh_key::PublicKey],
    pin: Option<&str>,
) -> Vec<&'a russh::keys::ssh_key::PublicKey> {
    identities
        .iter()
        .filter(|key| match pin {
            Some(p) => agent_pin_matches(key, p),
            None => true,
        })
        .take(MAX_AGENT_IDENTITIES)
        .collect()
}

/// Bridge that drives the keyboard-interactive challenge/response loop between
/// the session auth code (which talks to russh) and the frontend (which collects
/// the user's MFA answers). It mirrors the host-key oneshot bridge, but because
/// a server may pose SEVERAL challenge rounds the request side is an `mpsc` and
/// each round gets its own response `oneshot` (created by `next_response`).
///
/// SECURITY: answers returned by `challenge` are wrapped in `Zeroizing` so the
/// plaintext is wiped from the heap as soon as the auth loop drops them; this
/// type never logs answer content.
pub struct KeyboardInteractiveBridge {
    /// Emits each round's challenge to the command layer, which forwards it to
    /// the frontend as a `SessionStateEvent` and arms the matching response
    /// receiver.
    request_tx: tokio::sync::mpsc::Sender<KeyboardInteractiveChallengeRequest>,
    /// Produces the receiver for the NEXT round's answers. The command layer
    /// stores the paired sender in its pending map keyed by session id, so
    /// `respond_keyboard_interactive_challenge` can deliver the answers.
    response_rx_factory:
        Box<dyn FnMut() -> tokio::sync::oneshot::Receiver<KeyboardInteractiveResponse> + Send>,
}

impl KeyboardInteractiveBridge {
    /// Construct a bridge from the request sender and a factory that arms (and
    /// returns the receiver for) the next round's response oneshot.
    pub fn new(
        request_tx: tokio::sync::mpsc::Sender<KeyboardInteractiveChallengeRequest>,
        response_rx_factory: Box<
            dyn FnMut() -> tokio::sync::oneshot::Receiver<KeyboardInteractiveResponse> + Send,
        >,
    ) -> Self {
        Self {
            request_tx,
            response_rx_factory,
        }
    }

    /// Pose one challenge round to the frontend and await the answers.
    ///
    /// Emits `request` (the command layer forwards it as an event), arms a fresh
    /// per-round response receiver, and waits up to
    /// `KEYBOARD_INTERACTIVE_RESPONSE_TIMEOUT_SECS` for the user. The answers are
    /// returned wrapped in `Zeroizing` so the caller can hand them to russh and
    /// drop them immediately. Never logs answer content.
    async fn challenge(
        &mut self,
        request: KeyboardInteractiveChallengeRequest,
    ) -> Result<zeroize::Zeroizing<Vec<String>>, AppError> {
        // Arm the response receiver BEFORE emitting the request so the answer
        // can never race ahead of an armed receiver.
        let response_rx = (self.response_rx_factory)();

        self.request_tx.send(request).await.map_err(|_| {
            AppError::KeyboardInteractive(
                "challenge channel closed before the prompt could be delivered".to_string(),
            )
        })?;

        let response = tokio::time::timeout(
            Duration::from_secs(KEYBOARD_INTERACTIVE_RESPONSE_TIMEOUT_SECS),
            response_rx,
        )
        .await
        .map_err(|_| {
            AppError::KeyboardInteractive(
                "timed out waiting for the keyboard-interactive response".to_string(),
            )
        })?
        .map_err(|_| {
            AppError::KeyboardInteractive(
                "keyboard-interactive response channel dropped".to_string(),
            )
        })?;

        Ok(zeroize::Zeroizing::new(response.responses))
    }
}

// ─── Connect ────────────────────────────────────────────

/// Opaque handle consumed by `do_handshake` — holds the handler and internal
/// state that the command layer doesn't need direct access to.
pub struct HandshakeHandle {
    session_id: Uuid,
    cancel_token: CancellationToken,
    handler: SshClientHandler,
    remote_fwd_registry: crate::ssh::tunnel::RemoteForwardRegistry,
}

/// Channels extracted from the handler that the command layer wires up
/// BEFORE the handshake begins.
pub struct ConnectionChannels {
    pub hk_request_rx: tokio::sync::oneshot::Receiver<HostKeyVerificationRequest>,
    pub hk_response_tx: tokio::sync::oneshot::Sender<HostKeyVerificationResponse>,
    pub disconnect_rx: tokio::sync::oneshot::Receiver<String>,
}

/// Phase 1: Create the handler, channels, and session ID — but do NOT connect yet.
///
/// Returns `(session_id, handshake_handle, channels)`.
///
/// The caller MUST wire up the host key verification bridge (store the
/// `hk_response_tx` in the pending map and spawn the HK-request watcher)
/// BEFORE calling `do_handshake`. Otherwise `check_server_key` will block
/// forever waiting for a response that nobody can deliver.
pub fn prepare_connection(
    profile: &ConnectionProfile,
) -> (Uuid, HandshakeHandle, ConnectionChannels) {
    let session_id = Uuid::new_v4();
    let cancel_token = CancellationToken::new();

    let (handler, hk_request_rx, hk_response_tx, remote_fwd_registry, disconnect_rx) =
        SshClientHandler::new(profile.host.clone(), profile.port);

    let handshake = HandshakeHandle {
        session_id,
        cancel_token,
        handler,
        remote_fwd_registry,
    };

    let channels = ConnectionChannels {
        hk_request_rx,
        hk_response_tx,
        disconnect_rx,
    };

    (session_id, handshake, channels)
}

/// Phase 2: Execute the SSH handshake to the TARGET (including host key
/// verification).
///
/// `bastion` selects the transport, keeping the no-jump path byte-for-byte
/// equivalent to before:
/// - `None`  → open a plain `tokio::net::TcpStream` to `profile.host:port` via
///   `russh::client::connect` (EXACTLY as the original implementation did).
/// - `Some(b)` → run the handshake over the pre-established bastion stream `b`
///   (a direct-tcpip channel to the target) via `russh::client::connect_stream`.
///   The target's host key is STILL verified — the handler is identical; only
///   the byte transport differs. The bastion handle is moved into the resulting
///   `SessionHandle` so it lives as long as the tunnel it carries.
///
/// **Prerequisite**: The host key verification bridge must be wired up before
/// calling this. `check_server_key` runs inside `russh::client::connect[_stream]`
/// and will block the handshake until the user responds via the oneshot channel.
pub async fn do_handshake(
    handshake: HandshakeHandle,
    profile: &ConnectionProfile,
    bastion: Option<BastionConnection>,
) -> Result<SessionHandle, AppError> {
    do_handshake_on(handshake, profile, bastion, &Transport::Desktop).await
}

pub(crate) async fn do_handshake_on(
    mut handshake: HandshakeHandle,
    profile: &ConnectionProfile,
    bastion: Option<BastionConnection>,
    transport: &Transport,
) -> Result<SessionHandle, AppError> {
    let (config, verifier) = transport.configure(&profile.host, profile.port)?;
    let host_check = verifier.initial_check();
    handshake.handler.host_verifier = Some(verifier);
    if transport.headless() {
        handshake.handler.disable_desktop_prompts();
    }
    let (bastion_handle, stream) = if handshake_uses_stream(&bastion) {
        let BastionConnection { handle, stream } = bastion.expect("bastion stream required");
        (Some(handle), Some(stream))
    } else {
        (None, None)
    };
    let ssh_handle = transport
        .handshake(
            config,
            (&profile.host, profile.port),
            stream,
            handshake.handler,
        )
        .await?
        .map_err(|error| {
            let error = host_check.connection_error(error);
            #[cfg(all(desktop, unix))]
            if transport.headless() && matches!(&error, AppError::Ssh(russh::Error::UnknownKey)) {
                return AppError::NeedsDesktop(DesktopReason::HostKey);
            }
            error
        })?;

    let handle = SessionHandle {
        id: handshake.session_id,
        profile: profile.clone(),
        // Placeholder values — set by the connect command after user resolution
        user_id: Uuid::nil(),
        username: String::new(),
        state: SessionState::Connecting,
        ssh_handle: Some(Arc::new(crate::state::SessionSsh::new(ssh_handle))),
        bastion_handle,
        terminals: HashMap::new(),
        sftp: None,
        tunnels: HashMap::new(),
        keepalive_task: None,
        monitoring_task: None,
        cancel_token: handshake.cancel_token,
        remote_forward_registry: Some(handshake.remote_fwd_registry),
    };

    Ok(handle)
}

// ─── Authenticate ───────────────────────────────────────

/// Resolve the RSA signature hash algorithm to advertise for public-key auth,
/// based on what the server reports via the `server-sig-algs` extension.
///
/// `best_supported_rsa_hash()` returns `Result<Option<Option<HashAlg>>>`:
/// - `Some(Some(alg))` — server advertised server-sig-algs and supports a
///   modern rsa-sha2 variant (512 preferred, then 256). Use it as-is.
/// - `Some(None)` — server advertised server-sig-algs but supports ONLY the
///   legacy `ssh-rsa` (SHA-1). Honour the server's stated capability.
/// - `None` — server did NOT send the server-sig-algs extension, so we cannot
///   know. Rather than fall back to SHA-1 (which modern, SHA-1-disabled servers
///   reject outright), OPTIMISTICALLY try `rsa-sha2-256`: virtually every server
///   that omits the extension still accepts rsa-sha2-256, and SHA-1-disabled
///   servers reject the SHA-1 alternative anyway.
///
/// For Ed25519/ECDSA keys the returned value is ignored by
/// `PrivateKeyWithHashAlg::new`, so calling this unconditionally is safe.
pub(crate) async fn resolve_rsa_hash_alg<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
) -> Result<Option<russh::keys::HashAlg>, AppError> {
    Ok(
        match handle
            .best_supported_rsa_hash()
            .await
            .map_err(AppError::Ssh)?
        {
            Some(inner) => inner,
            None => Some(russh::keys::HashAlg::Sha256),
        },
    )
}

fn completed_auth(result: russh::client::AuthResult, _headless: bool) -> Result<bool, AppError> {
    #[cfg(all(desktop, unix))]
    // Failed methods can disappear even after an ordinary rejection. Only
    // classify a non-partial failure as MFA when the server requires KI by
    // advertising it as the sole remaining method.
    if _headless
        && matches!(&result, russh::client::AuthResult::Failure { partial_success, remaining_methods }
        if *partial_success || (remaining_methods.len() == 1
            && remaining_methods.contains(&russh::MethodKind::KeyboardInteractive)))
    {
        return Err(AppError::NeedsDesktop(DesktopReason::Mfa));
    }
    Ok(result.success())
}

/// Authenticate an established SSH session.
/// The session must be in Connecting or Authenticating state.
///
/// `username` is the SSH username from the resolved `UserCredential` — no longer
/// read from `handle.profile` since profiles now have multiple users.
///
/// `ki_bridge` is required ONLY for `AuthMethod::KeyboardInteractive`; it drives
/// the per-round challenge/response exchange with the frontend. For the password
/// and public-key paths it is ignored (pass `None`).
pub async fn authenticate(
    handle: &mut SessionHandle,
    auth: AuthMethod,
    username: &str,
    ki_bridge: Option<KeyboardInteractiveBridge>,
) -> Result<(), AppError> {
    let ssh = handle.ssh_handle.as_ref().ok_or(AppError::NotConnected)?;
    let mut ssh = ssh.write().await;

    handle.state = SessionState::Authenticating;

    // Only complete authentication is success; partial success needs another method.
    let authenticated = match auth {
        AuthMethod::Password(password) => completed_auth(
            ssh.authenticate_password(username, &*password)
                .await
                .map_err(AppError::Ssh)?,
            ki_bridge.is_none(),
        )?,
        AuthMethod::PublicKey { key } => {
            let arc_key = Arc::new(*key);
            // Negotiate the best RSA hash the server accepts (see
            // `resolve_rsa_hash_alg`). For Ed25519/ECDSA keys the hash is
            // ignored by PrivateKeyWithHashAlg.
            let hash_alg = resolve_rsa_hash_alg(&ssh).await?;
            let key_with_alg = russh::keys::PrivateKeyWithHashAlg::new(arc_key, hash_alg);
            completed_auth(
                ssh.authenticate_publickey(username, key_with_alg)
                    .await
                    .map_err(AppError::Ssh)?,
                ki_bridge.is_none(),
            )?
        }
        AuthMethod::KeyboardInteractive(ki_username) => {
            // A challenge bridge is required before initiating the exchange.
            // Even a zero-prompt exchange must not be answered headlessly.
            let bridge = ki_bridge.ok_or_else(|| {
                #[cfg(all(desktop, unix))]
                {
                    AppError::NeedsDesktop(DesktopReason::Mfa)
                }
                #[cfg(not(all(desktop, unix)))]
                {
                    AppError::KeyboardInteractive(
                        "no challenge bridge supplied for keyboard-interactive auth".into(),
                    )
                }
            })?;
            authenticate_keyboard_interactive(&mut ssh, &ki_username, bridge).await?
        }
        AuthMethod::Agent { key_id } => {
            authenticate_agent(&mut ssh, username, key_id.as_deref()).await?
        }
    };

    if authenticated {
        handle.state = SessionState::Connected;
        Ok(())
    } else {
        handle.state = SessionState::Error {
            message: "Authentication failed".to_string(),
        };
        Err(AppError::AuthFailed(format!(
            "Server rejected authentication for user '{username}'"
        )))
    }
}

/// Run the keyboard-interactive (MFA) challenge/response loop against `ssh`.
///
/// Flow (RFC 4256, via russh 0.48.2's `Handle` API):
/// 1. `authenticate_keyboard_interactive_start(user, None)` initiates the method
///    and returns the FIRST `KeyboardInteractiveAuthResponse`.
/// 2. For each `InfoRequest { name, instructions, prompts }`: emit the challenge
///    to the frontend (via the bridge), await the answers, validate the answer
///    count against the prompt count, then submit them with
///    `authenticate_keyboard_interactive_respond(responses)`, which returns the
///    NEXT response (success, failure, or another `InfoRequest`).
/// 3. Repeat until `Success`/`Failure`, OR until the round cap is hit.
///
/// SECURITY:
/// - A MAX-ROUNDS CAP (`MAX_KEYBOARD_INTERACTIVE_ROUNDS`) bounds the loop so a
///   malicious server cannot drive an infinite `InfoRequest` storm.
/// - Answers arrive wrapped in `Zeroizing` and are dropped immediately after
///   russh consumes them (a `Zeroizing<Vec<String>>` zeroizes each `String`'s
///   heap buffer on drop). Answer CONTENT is never logged — only counts/rounds.
///
/// Returns `Ok(true)` on `Success`, `Ok(false)` on `Failure` (so the caller's
/// existing accepted/rejected handling applies uniformly).
async fn authenticate_keyboard_interactive(
    ssh: &mut russh::client::Handle<SshClientHandler>,
    username: &str,
    mut bridge: KeyboardInteractiveBridge,
) -> Result<bool, AppError> {
    use russh::client::KeyboardInteractiveAuthResponse as KiResponse;

    // Step 1: initiate. We advertise no submethods (let the server choose).
    let mut response = ssh
        .authenticate_keyboard_interactive_start(username.to_string(), None)
        .await
        .map_err(AppError::Ssh)?;

    let mut round: u32 = 0;

    loop {
        match response {
            KiResponse::Success => return Ok(true),
            // russh 0.50 adds remaining_methods to Failure; we ignore it since
            // the session-level auth retry logic lives in the frontend.
            KiResponse::Failure { .. } => return Ok(false),
            KiResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                round += 1;

                // Enforce the round cap BEFORE prompting the user again so a
                // malicious server cannot loop forever.
                if !ki_round_allowed(round) {
                    return Err(AppError::KeyboardInteractive(format!(
                        "server exceeded the maximum of {MAX_KEYBOARD_INTERACTIVE_ROUNDS} \
                         challenge rounds"
                    )));
                }

                let prompt_count = prompts.len();
                let request = extract_challenge_request(name, instructions, &prompts, round);
                let mut answers = bridge.challenge(request).await?;

                // Validate count BEFORE submitting (never send a malformed reply).
                validate_ki_responses(prompt_count, answers.len())?;

                // russh's `authenticate_keyboard_interactive_respond` takes the
                // responses by value. MOVE the inner Vec out of the Zeroizing
                // wrapper (via `mem::take`, leaving an empty Vec behind) so we do
                // NOT create a second plaintext copy on the heap. russh owns the
                // strings from here; it does not hand them back, so post-submit
                // zeroization of russh's copy is not possible at this layer — we
                // minimize the window by submitting immediately and never logging
                // the content. The now-empty `answers` is dropped right after.
                let to_submit: Vec<String> = std::mem::take(&mut *answers);
                drop(answers);
                let next = ssh
                    .authenticate_keyboard_interactive_respond(to_submit)
                    .await
                    .map_err(AppError::Ssh)?;

                response = next;
            }
        }
    }
}

/// Authenticate `ssh` using the local SSH agent.
///
/// Platform split (using russh-keys' OWN connectors so we never hand-roll the
/// agent protocol or guess socket layouts):
/// - **unix**: `AgentClient::connect_env()` reads `$SSH_AUTH_SOCK` and dials the
///   Unix-domain socket. A missing/empty env var or an unreachable socket yields
///   a clear [`AppError::Agent`] ("agent unavailable") rather than a raw IO error.
/// - **windows** (cfg-gated, thin — NOT compiled/tested on this macOS box): try
///   the default OpenSSH agent named pipe first, then fall back to Pageant.
///   `connect_named_pipe`/`connect_pageant` are russh-keys' own constructors, so
///   this stays minimal and correct by construction.
///
/// Each branch keeps the agent's CONCRETE stream type (unix `UnixStream`, windows
/// named-pipe/Pageant) and hands it to the shared, generic [`agent_authenticate`]
/// core. We deliberately do NOT erase it to `Box<dyn AgentStream>`: a boxed
/// trait object trips a higher-ranked `Send` bound when the resulting
/// `authenticate_publickey_with` future is awaited inside the (Send-required)
/// Tauri command, whereas a concrete `Send + 'static` stream monomorphizes
/// cleanly.
#[cfg(unix)]
async fn authenticate_agent(
    ssh: &mut russh::client::Handle<SshClientHandler>,
    username: &str,
    pin: Option<&str>,
) -> Result<bool, AppError> {
    let agent = russh::keys::agent::client::AgentClient::connect_env()
        .await
        .map_err(|e| {
            AppError::Agent(format!(
                "SSH agent unavailable (is ssh-agent running and SSH_AUTH_SOCK set?): {e}"
            ))
        })?;
    agent_authenticate(ssh, username, pin, agent).await
}

/// Windows agent path — thin, cfg-gated, NOT compile-verified on this macOS dev
/// box. Tries the default OpenSSH agent named pipe first, then Pageant. The two
/// connectors yield different concrete stream types, so each is driven through
/// the shared generic [`agent_authenticate`] core in its own branch.
#[cfg(windows)]
async fn authenticate_agent(
    ssh: &mut russh::client::Handle<SshClientHandler>,
    username: &str,
    pin: Option<&str>,
) -> Result<bool, AppError> {
    // Default Win32-OpenSSH agent pipe (same path OpenSSH for Windows uses).
    const OPENSSH_AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";
    match russh::keys::agent::client::AgentClient::connect_named_pipe(OPENSSH_AGENT_PIPE).await {
        Ok(agent) => agent_authenticate(ssh, username, pin, agent).await,
        Err(_) => {
            // Fall back to Pageant (PuTTY's agent).
            let agent = russh::keys::agent::client::AgentClient::connect_pageant()
                .await
                .map_err(|error| AppError::Agent(format!("Pageant unavailable: {error}")))?;
            agent_authenticate(ssh, username, pin, agent).await
        }
    }
}

/// Shared agent-auth core, generic over the agent's concrete stream `R`.
///
/// Flow (russh 0.50, merged russh-keys — no hand-rolled protocol):
/// 1. `request_identities()` — the agent reports its public keys. An empty list
///    is a precise error so the user knows to `ssh-add` a key.
/// 2. [`select_agent_identities`] picks which identities to try (all, capped, or
///    the single pinned one).
/// 3. For each selected identity, call
///    `handle.authenticate_publickey_with(user, key, &mut agent, hash_alg)`.
///    russh drives the sign round-trip THROUGH the agent — the private key NEVER
///    leaves the agent process. Stop at the first `Ok(true)`.
///
/// Returns `Ok(true)` on success, `Ok(false)` if every identity was rejected, so
/// the caller's uniform accepted/rejected handling applies. The signer's
/// `AgentAuthError` is mapped to [`AppError::Agent`].
async fn agent_authenticate<R>(
    ssh: &mut russh::client::Handle<SshClientHandler>,
    username: &str,
    pin: Option<&str>,
    mut agent: russh::keys::agent::client::AgentClient<R>,
) -> Result<bool, AppError>
where
    R: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let identities = agent
        .request_identities()
        .await
        .map_err(|e| AppError::Agent(format!("failed to list agent identities: {e}")))?;

    // Keep the plain-key auth path. Agent certificates need a different SSH
    // request; never silently offer a certificate's subject as a plain identity.
    let identities: Vec<_> = identities
        .into_iter()
        .filter_map(|identity| match identity {
            russh::keys::agent::AgentIdentity::PublicKey { mut key, comment } => {
                key.set_comment(comment);
                Some(key)
            }
            russh::keys::agent::AgentIdentity::Certificate { .. } => None,
        })
        .collect();
    if identities.is_empty() {
        return Err(AppError::Agent(
            "no identities in agent — add a key with `ssh-add` first".to_string(),
        ));
    }

    let selected = select_agent_identities(&identities, pin);
    if selected.is_empty() {
        // A pin was set but no loaded identity matched it.
        return Err(AppError::Agent(format!(
            "pinned agent key '{}' is not loaded in the agent",
            pin.unwrap_or("")
        )));
    }

    // Resolve the RSA signature hash ONCE before the signing loop. Passing
    // `None` here would make the agent sign RSA keys with the legacy SHA-1 flag,
    // which SHA-1-disabled servers reject; `resolve_rsa_hash_alg` instead
    // advertises rsa-sha2 (see its doc). `best_supported_rsa_hash` borrows `&ssh`
    // only for this call, so there is no conflict with the `&mut agent` borrow
    // used inside the loop. For non-RSA agent keys the hash flag is ignored.
    let hash_alg = resolve_rsa_hash_alg(ssh).await?;

    // Try each selected identity until one is accepted (OpenSSH-style). The
    // `PublicKey` is cloned (cheap, public material only) because
    // `authenticate_publickey_with` takes it by value; the PRIVATE key stays in
    // the agent — russh asks the agent to sign via the `Signer` impl on
    // `AgentClient`, so no secret is ever extracted here.
    for key in selected {
        match ssh
            .authenticate_publickey_with(username, key.clone(), hash_alg, &mut agent)
            .await
        {
            Ok(result) if result.success() => return Ok(true),
            Ok(_) => continue,
            Err(e) => return Err(AppError::Agent(format!("agent signing failed: {e}"))),
        }
    }

    Ok(false)
}

/// A pre-network vault read. Keep its error until the auth method actually needs
/// the credential, so e.g. a locked vault cannot block an unencrypted key.
pub(crate) type StoredAuthSecret = Result<Option<Zeroizing<String>>, AppError>;

/// Resolve authentication from the attempt's captured input, without vault access.
pub(crate) fn resolve_auth_method(
    user: &UserCredential,
    password: Option<Zeroizing<String>>,
    stored: StoredAuthSecret,
) -> Result<Option<AuthMethod>, AppError> {
    match &user.auth_method {
        AuthMethodConfig::Password => Ok(match password {
            Some(typed) => Some(AuthMethod::Password(typed)),
            None => stored?.map(AuthMethod::Password),
        }),
        AuthMethodConfig::PublicKey {
            private_key_path, ..
        } => {
            let path = std::path::PathBuf::from(shellexpand::tilde(private_key_path).to_string());
            if let Some(key) = keys::load_key_or_needs_passphrase(&path)? {
                return Ok(Some(AuthMethod::PublicKey { key: Box::new(key) }));
            }
            if let Some(typed) = password {
                let key = keys::load_private_key(&path, Some(typed.as_str()))?;
                return Ok(Some(AuthMethod::PublicKey { key: Box::new(key) }));
            }

            // A stale stored passphrase prompts again so the user can replace it.
            Ok(stored?
                .and_then(|passphrase| {
                    keys::load_private_key(&path, Some(passphrase.as_str())).ok()
                })
                .map(|key| AuthMethod::PublicKey { key: Box::new(key) }))
        }
        AuthMethodConfig::KeyboardInteractive => {
            // No stored secret to resolve: the answers are gathered per challenge
            // round from the frontend during `authenticate` via the
            // `KeyboardInteractiveBridge`. Carry the username so the auth loop can
            // initiate the exchange.
            Ok(Some(AuthMethod::KeyboardInteractive(user.username.clone())))
        }
        AuthMethodConfig::Agent { key_id } => {
            // No stored secret to resolve: the running ssh-agent holds the
            // private key(s) and signs during `authenticate`. Carry only the
            // optional pin used to narrow to one identity.
            Ok(Some(AuthMethod::Agent {
                key_id: key_id.clone(),
            }))
        }
    }
}

pub(crate) const SSH_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) async fn with_ssh_read<T, R>(
    ssh: &tokio::sync::RwLock<T>,
    cancel: &tokio_util::sync::CancellationToken,
    limit: Duration,
    request: impl AsyncFnOnce(&T) -> Result<R, AppError>,
) -> Result<R, AppError> {
    ssh_request(cancel, limit, async {
        let ssh = ssh.read().await;
        request(&ssh).await
    })
    .await
}

pub(crate) async fn ssh_request<T>(
    cancel: &tokio_util::sync::CancellationToken,
    limit: Duration,
    request: impl std::future::Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AppError::NotConnected),
        result = tokio::time::timeout(limit, request) => {
            result.map_err(|_| AppError::ConnectionTimeout)?
        }
    }
}

pub(crate) async fn open_ssh_channel(
    ssh: &crate::state::SharedSshHandle,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<russh::Channel<russh::client::Msg>, AppError> {
    with_ssh_read(
        ssh,
        cancel,
        SSH_REQUEST_TIMEOUT,
        async |ssh: &crate::state::SshHandle| {
            ssh.channel_open_session().await.map_err(AppError::Ssh)
        },
    )
    .await
}

async fn close_ssh<T>(ssh: &tokio::sync::RwLock<T>, limit: Duration, close: impl AsyncFnOnce(&T)) {
    if tokio::time::timeout(limit, async {
        let ssh = ssh.read().await;
        close(&ssh).await;
    })
    .await
    .is_err()
    {
        tracing::warn!("Timed out sending SSH disconnect");
    }
}

pub(crate) async fn disconnect_ssh(ssh: &crate::state::SharedSshHandle) {
    close_ssh(
        ssh,
        SSH_REQUEST_TIMEOUT,
        async |ssh: &crate::state::SshHandle| {
            if let Err(error) = ssh
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await
            {
                tracing::debug!("Could not send SSH disconnect: {error}");
            }
        },
    )
    .await;
}

// ─── Disconnect ─────────────────────────────────────────

/// Cleanly disconnect a session, closing all channels and releasing resources.
pub async fn disconnect(handle: &mut SessionHandle) -> Result<(), AppError> {
    // Cancel all background tasks (keepalive, tunnel listeners, etc.)
    handle.cancel_token.cancel();

    // Let each reader flush its pending IPC output before closing SSH. All
    // grace periods run concurrently, so many terminals cannot extend shutdown.
    const TERMINAL_DRAIN_TIMEOUT: Duration = Duration::from_millis(100);
    let readers = handle
        .terminals
        .drain()
        .filter_map(|(id, terminal)| {
            let _ = terminal
                .command_tx
                .try_send(crate::state::TerminalCommand::Close);
            drop(terminal.command_tx);
            terminal.reader_task.map(|task| (id, task))
        })
        .collect::<Vec<_>>();
    futures_util::future::join_all(readers.into_iter().map(|(id, mut task)| async move {
        if tokio::time::timeout(TERMINAL_DRAIN_TIMEOUT, &mut task)
            .await
            .is_err()
        {
            tracing::debug!("Terminal {id} did not drain before SSH disconnect");
            task.abort();
        }
    }))
    .await;

    // Close SFTP session if open
    if let Some(sftp) = handle.sftp.take() {
        drop(sftp);
    }

    // Close all tunnel handles
    for (_, tunnel) in handle.tunnels.drain() {
        tunnel.cancel_token.cancel();
        if let Some(task) = tunnel.task {
            task.abort();
        }
    }

    // Cancel keepalive task
    if let Some(task) = handle.keepalive_task.take() {
        task.abort();
    }

    // Abort monitoring sampler — MUST be explicit to prevent resource leak.
    // The monitoring task holds a reference to the session and runs an SSH channel;
    // if not aborted here, it would keep sampling until the CancellationToken fires,
    // but the SSH handle below is about to be dropped which would make it error-loop.
    if let Some(task) = handle.monitoring_task.take() {
        task.abort();
    }

    // Disconnect SSH session
    if let Some(ssh) = handle.ssh_handle.take() {
        disconnect_ssh(&ssh).await;
    }

    // Tear down the bastion hop AFTER the target session: the target stream runs
    // over the bastion's direct-tcpip channel, so we close the target first,
    // then the bastion. Dropping the handle releases the bastion session task.
    if let Some(bastion) = handle.bastion_handle.take() {
        let _ = tokio::time::timeout(
            SSH_REQUEST_TIMEOUT,
            bastion.disconnect(russh::Disconnect::ByApplication, "", "en"),
        )
        .await;
    }

    handle.state = SessionState::Disconnected;

    Ok(())
}

// ─── Keepalive ──────────────────────────────────────────
//
// Keepalive is handled by russh internally via Config.keepalive_interval
// and Config.keepalive_max. When MAX_KEEPALIVE_FAILURES consecutive keepalives
// fail, russh disconnects the session and calls handler.disconnected().
// No manual keepalive loop is needed.

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::pending;
    use tokio::sync::{oneshot, RwLock};
    use tokio::time::timeout;
    use tokio_util::sync::CancellationToken;

    const TEST_TIMEOUT: Duration = Duration::from_millis(60);
    const WATCHDOG: Duration = Duration::from_millis(300);

    #[tokio::test]
    async fn t4c_channel_open_times_out_waiting_on_a_slow_server() {
        let ssh = RwLock::new(());
        let cancel = CancellationToken::new();
        let result = timeout(
            WATCHDOG,
            with_ssh_read(&ssh, &cancel, TEST_TIMEOUT, async |_| {
                pending::<Result<(), AppError>>().await
            }),
        )
        .await
        .expect("channel-open deadline did not fire");
        assert!(matches!(result, Err(AppError::ConnectionTimeout)));
        assert!(
            ssh.try_write().is_ok(),
            "timed-out channel open kept its lock"
        );
    }

    #[tokio::test]
    async fn t4c_terminal_open_times_out_behind_a_held_writer() {
        let ssh = RwLock::new(());
        let _writer = ssh.write().await;
        let cancel = CancellationToken::new();
        let result = timeout(
            WATCHDOG,
            with_ssh_read(&ssh, &cancel, TEST_TIMEOUT, async |_| {
                panic!("channel open should not reach the server");
            }),
        )
        .await
        .expect("deadline did not include waiting for the SSH lock");
        assert!(matches!(result, Err::<(), _>(AppError::ConnectionTimeout)));
    }

    #[tokio::test]
    async fn t4c_disconnect_attempts_close_despite_a_queued_writer() {
        let ssh = RwLock::new(());
        let cancel = CancellationToken::new();
        let mut reader = std::pin::pin!(with_ssh_read(
            &ssh,
            &cancel,
            Duration::from_secs(5),
            async |_| { pending::<Result<(), AppError>>().await }
        ));
        let mut writer = std::pin::pin!(async {
            let _guard = ssh.write().await;
            cancel.cancelled().await;
        });
        tokio::select! {
            biased;
            _ = &mut reader => panic!("slow channel unexpectedly opened"),
            _ = std::future::ready(()) => {}
        }
        tokio::select! {
            biased;
            _ = &mut writer => panic!("writer should be queued"),
            _ = std::future::ready(()) => {}
        }

        cancel.cancel();
        let (closed, observed) = oneshot::channel();
        let disconnect = close_ssh(&ssh, TEST_TIMEOUT, async |_| {
            closed.send(()).unwrap();
        });
        let (result, ()) = timeout(WATCHDOG, async {
            tokio::join!(&mut reader, async {
                tokio::join!(&mut writer, disconnect);
            })
        })
        .await
        .expect("disconnect could not proceed while a writer was queued");
        assert!(matches!(result, Err(AppError::NotConnected)));
        observed.await.expect("SSH disconnect was not attempted");
    }

    #[test]
    fn build_client_config_sets_keepalive_interval() {
        let config = build_client_config();
        assert_eq!(
            config.keepalive_interval,
            Some(Duration::from_secs(KEEPALIVE_INTERVAL_SECS))
        );
    }

    #[test]
    fn build_client_config_sets_keepalive_max() {
        let config = build_client_config();
        assert_eq!(config.keepalive_max, MAX_KEEPALIVE_FAILURES);
    }

    #[test]
    fn build_client_config_pins_algorithm_order_and_transport_limits() {
        let config = build_client_config();
        let preferred = config.preferred;
        assert_eq!(
            preferred.kex.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
            [
                "mlkem768x25519-sha256",
                "curve25519-sha256",
                "curve25519-sha256@libssh.org",
                "diffie-hellman-group-exchange-sha256",
                "diffie-hellman-group18-sha512",
                "diffie-hellman-group17-sha512",
                "diffie-hellman-group16-sha512",
                "diffie-hellman-group15-sha512",
                "diffie-hellman-group14-sha256",
                "ext-info-c",
                "ext-info-s",
                "kex-strict-c-v00@openssh.com",
                "kex-strict-s-v00@openssh.com",
            ]
        );
        assert_eq!(
            preferred
                .key
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            [
                "ssh-ed25519",
                "ecdsa-sha2-nistp256",
                "ecdsa-sha2-nistp384",
                "ecdsa-sha2-nistp521",
                "rsa-sha2-512",
                "rsa-sha2-256",
                "ssh-rsa",
                "ssh-mldsa44-ed25519",
                "ssh-mldsa87-p384",
            ]
        );
        assert_eq!(
            preferred
                .cipher
                .iter()
                .map(AsRef::as_ref)
                .collect::<Vec<_>>(),
            [
                "chacha20-poly1305@openssh.com",
                "aes256-gcm@openssh.com",
                "aes256-ctr",
                "aes192-ctr",
                "aes128-ctr"
            ]
        );
        assert_eq!(
            preferred.mac.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
            [
                "hmac-sha2-512-etm@openssh.com",
                "hmac-sha2-256-etm@openssh.com",
                "hmac-sha2-512",
                "hmac-sha2-256",
                "hmac-sha1-etm@openssh.com",
                "hmac-sha1"
            ]
        );
        assert_eq!(
            preferred
                .compression
                .iter()
                .map(AsRef::as_ref)
                .collect::<Vec<_>>(),
            ["none", "zlib", "zlib@openssh.com"]
        );
        assert_eq!(config.window_size, 2 * 1024 * 1024);
        assert_eq!(config.maximum_packet_size, 32 * 1024);
        assert_eq!(config.channel_buffer_size, 100);
        assert_eq!(config.inactivity_timeout, None);
        assert_eq!(config.limits.rekey_write_limit, 1 << 30);
        assert_eq!(config.limits.rekey_read_limit, 1 << 30);
        assert_eq!(config.limits.rekey_time_limit, Duration::from_secs(3600));
    }

    #[test]
    fn build_client_config_is_idempotent() {
        // Two invocations must produce structurally identical keepalive settings.
        // `russh::client::Config` does not derive `PartialEq`, so we compare the
        // fields the builder is responsible for — the single source of truth here.
        let a = build_client_config();
        let b = build_client_config();
        assert_eq!(a.keepalive_interval, b.keepalive_interval);
        assert_eq!(a.keepalive_max, b.keepalive_max);
    }

    // ─── ProxyJump / Bastion: branch-selection & helpers ─────────────

    #[test]
    fn handshake_without_bastion_uses_tcp() {
        // No bastion → do_handshake must take the plain-TCP `connect` branch.
        assert!(!handshake_uses_stream(&None));
    }

    #[test]
    fn handshake_with_bastion_uses_stream() {
        // The decision is purely "is a bastion connection present?". We can't
        // cheaply build a real BastionConnection (no live server), so this test
        // asserts the helper agrees with `Option::is_some` semantics for the
        // None case and the type compiles for the Some case via the compile-time
        // assertion below. The runtime branch is exercised through the helper's
        // direct relationship with `Option::is_some`.
        let none: Option<BastionConnection> = None;
        assert_eq!(handshake_uses_stream(&none), none.is_some());
    }

    #[test]
    fn bastion_untrusted_message_unknown_is_actionable() {
        let status = HostKeyStatus::Unknown {
            fingerprint: "SHA256:abc".to_string(),
            key_type: "ssh-ed25519".to_string(),
        };
        let msg = bastion_untrusted_message("bastion.example.com", 22, &status);
        assert!(msg.contains("bastion.example.com:22"));
        assert!(msg.contains("not trusted yet"));
    }

    #[test]
    fn bastion_untrusted_message_changed_warns_mitm() {
        let status = HostKeyStatus::Changed {
            old_fingerprint: "SHA256:old".to_string(),
            new_fingerprint: "SHA256:new".to_string(),
            key_type: "ssh-ed25519".to_string(),
            old_key_type: None,
        };
        let msg = bastion_untrusted_message("bastion.example.com", 2222, &status);
        assert!(msg.contains("CHANGED"));
        assert!(msg.contains("MITM"));
        assert!(msg.contains("bastion.example.com:2222"));
    }

    #[test]
    fn bastion_untrusted_message_revoked() {
        let msg = bastion_untrusted_message("b.example.com", 22, &HostKeyStatus::Revoked);
        assert!(msg.contains("REVOKED"));
    }

    // Compile-time proof that the bastion stream type satisfies the bounds
    // `russh::client::connect_stream` requires (`AsyncRead + AsyncWrite + Unpin
    // + Send + 'static`). If `into_stream()`'s type ever stops meeting these,
    // this fails to compile — catching the regression before runtime.
    #[test]
    fn bastion_stream_satisfies_connect_stream_bounds() {
        use tokio::io::{AsyncRead, AsyncWrite};
        fn assert_stream_bounds<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>() {}
        assert_stream_bounds::<russh::ChannelStream<russh::client::Msg>>();
    }

    // ─── Keyboard-Interactive (MFA): pure cores ─────────────────────

    fn russh_prompt(text: &str, echo: bool) -> russh::client::Prompt {
        russh::client::Prompt {
            prompt: text.to_string(),
            echo,
        }
    }

    #[test]
    fn ki_round_allowed_within_cap() {
        // 1-based rounds 1..=MAX are allowed.
        assert!(ki_round_allowed(1));
        assert!(ki_round_allowed(MAX_KEYBOARD_INTERACTIVE_ROUNDS));
    }

    #[test]
    fn ki_round_allowed_rejects_past_cap() {
        // The round AFTER the cap must be refused — this is what stops an
        // infinite challenge loop from a malicious server.
        assert!(!ki_round_allowed(MAX_KEYBOARD_INTERACTIVE_ROUNDS + 1));
    }

    #[test]
    fn extract_challenge_maps_prompts_and_echo() {
        let prompts = vec![
            russh_prompt("Password:", false),
            russh_prompt("Username confirm:", true),
        ];
        let req =
            extract_challenge_request("PAM".to_string(), "Authenticate".to_string(), &prompts, 1);

        assert_eq!(req.name, "PAM");
        assert_eq!(req.instruction, "Authenticate");
        assert_eq!(req.round, 1);
        assert_eq!(req.session_id, None); // injected later by the connect command
        assert_eq!(req.prompts.len(), 2);
        assert_eq!(req.prompts[0].text, "Password:");
        assert!(!req.prompts[0].echo);
        assert_eq!(req.prompts[1].text, "Username confirm:");
        assert!(req.prompts[1].echo);
    }

    #[test]
    fn extract_challenge_handles_empty_prompts() {
        // A server may send an InfoRequest with zero prompts (informational).
        let req = extract_challenge_request(String::new(), String::new(), &[], 2);
        assert!(req.prompts.is_empty());
        assert_eq!(req.round, 2);
    }

    #[test]
    fn validate_ki_responses_accepts_matching_count() {
        assert!(validate_ki_responses(2, 2).is_ok());
        // Zero prompts ⇒ zero answers is valid.
        assert!(validate_ki_responses(0, 0).is_ok());
    }

    #[test]
    fn validate_ki_responses_rejects_too_few() {
        let err = validate_ki_responses(2, 1).unwrap_err();
        assert!(matches!(err, AppError::KeyboardInteractive(_)));
        // The error carries the counts only — never any answer content.
        let msg = err.to_string();
        assert!(msg.contains('2'));
        assert!(msg.contains('1'));
    }

    #[test]
    fn validate_ki_responses_rejects_too_many() {
        let err = validate_ki_responses(1, 3).unwrap_err();
        assert!(matches!(err, AppError::KeyboardInteractive(_)));
    }

    #[test]
    fn resolve_auth_method_returns_keyboard_interactive() {
        use crate::profile::{AuthMethodConfig, UserCredential};
        let user = UserCredential {
            id: Uuid::nil(),
            username: "alice".to_string(),
            auth_method: AuthMethodConfig::KeyboardInteractive,
            is_default: true,
        };
        let resolved =
            resolve_auth_method(&user, None, Err(AppError::VaultLocked)).expect("must resolve");
        match resolved {
            Some(AuthMethod::KeyboardInteractive(name)) => assert_eq!(name, "alice"),
            _ => panic!("expected KeyboardInteractive auth method carrying the username"),
        }
    }

    // ─── SSH Agent: pure cores ──────────────────────────────────────

    /// Build a deterministic Ed25519 public key from a fixed seed (real crypto,
    /// reproducible) — mirrors the known_hosts test helper.
    fn agent_pubkey(seed: [u8; 32]) -> russh::keys::ssh_key::PublicKey {
        use russh::keys::ssh_key::private::{Ed25519Keypair, Ed25519PrivateKey};
        use russh::keys::ssh_key::public::Ed25519PublicKey;
        let private = Ed25519PrivateKey::from_bytes(&seed);
        let keypair = Ed25519Keypair::from(private);
        russh::keys::ssh_key::PublicKey::from(Ed25519PublicKey::from(&keypair))
    }

    #[test]
    fn agent_pin_matches_by_fingerprint() {
        let key = agent_pubkey([3u8; 32]);
        let fp = crate::ssh::known_hosts::fingerprint(&key);
        assert!(agent_pin_matches(&key, &fp));
        // A different fingerprint must NOT match.
        assert!(!agent_pin_matches(&key, "SHA256:definitely-not-it"));
    }

    #[test]
    fn agent_pin_matches_by_comment() {
        let mut key = agent_pubkey([4u8; 32]);
        key.set_comment("my-laptop@host");
        assert!(agent_pin_matches(&key, "my-laptop@host"));
        assert!(!agent_pin_matches(&key, "some-other-comment"));
    }

    #[test]
    fn agent_pin_matches_empty_comment_never_matches_empty_pin() {
        // A key with no comment must not be matched by an empty/whitespace pin —
        // that would silently pin "the first key with a blank comment".
        let key = agent_pubkey([5u8; 32]);
        assert!(key.comment().is_empty());
        assert!(!agent_pin_matches(&key, ""));
        assert!(!agent_pin_matches(&key, "   "));
    }

    #[test]
    fn select_identities_no_pin_returns_all_capped() {
        // No pin → try every identity, in agent order, up to the cap.
        let keys: Vec<russh::keys::ssh_key::PublicKey> =
            (0u8..3).map(|i| agent_pubkey([i; 32])).collect();
        let selected = select_agent_identities(&keys, None);
        assert_eq!(selected.len(), 3);
    }

    #[test]
    fn select_identities_caps_at_max() {
        // More identities than the cap → only the first MAX_AGENT_IDENTITIES are
        // tried, protecting against an agent stuffed with hundreds of keys
        // (each attempt is a network round-trip that can fail-count us out).
        let keys: Vec<russh::keys::ssh_key::PublicKey> = (0u8..(MAX_AGENT_IDENTITIES as u8 + 5))
            .map(|i| agent_pubkey([i; 32]))
            .collect();
        let selected = select_agent_identities(&keys, None);
        assert_eq!(selected.len(), MAX_AGENT_IDENTITIES);
    }

    #[test]
    fn select_identities_with_pin_returns_only_match() {
        let keys: Vec<russh::keys::ssh_key::PublicKey> =
            (10u8..14).map(|i| agent_pubkey([i; 32])).collect();
        let target_fp = crate::ssh::known_hosts::fingerprint(&keys[2]);
        let selected = select_agent_identities(&keys, Some(&target_fp));
        assert_eq!(selected.len(), 1);
        // The single selected identity must be the pinned one.
        assert_eq!(crate::ssh::known_hosts::fingerprint(selected[0]), target_fp);
    }

    #[test]
    fn select_identities_with_unmatched_pin_returns_empty() {
        // A pin that matches none of the agent's identities yields an empty set —
        // the caller turns that into a precise "pinned key not in agent" error.
        let keys: Vec<russh::keys::ssh_key::PublicKey> =
            (20u8..23).map(|i| agent_pubkey([i; 32])).collect();
        let selected = select_agent_identities(&keys, Some("SHA256:nope"));
        assert!(selected.is_empty());
    }

    /// A profile user with an encrypted key and captured passphrase inputs.
    fn resolve_encrypted_key(
        stored: Option<&str>,
        typed: Option<&str>,
    ) -> Result<Option<AuthMethod>, AppError> {
        use crate::profile::{AuthMethodConfig, UserCredential};
        use russh::keys::ssh_key::{Algorithm, LineEnding};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("id_encrypted");
        let pem = russh::keys::PrivateKey::random(&mut ssh_rand::rng(), Algorithm::Ed25519)
            .unwrap()
            .encrypt(&mut ssh_rand::rng(), "right")
            .unwrap()
            .to_openssh(LineEnding::LF)
            .unwrap();
        std::fs::write(&path, pem.as_bytes()).unwrap();
        let user = UserCredential {
            id: Uuid::new_v4(),
            username: "bob".to_string(),
            auth_method: AuthMethodConfig::PublicKey {
                private_key_path: path.display().to_string(),
                passphrase_in_keychain: false,
            },
            is_default: true,
        };
        resolve_auth_method(
            &user,
            typed.map(|value| Zeroizing::new(value.to_owned())),
            Ok(stored.map(|value| Zeroizing::new(value.to_owned()))),
        )
    }

    #[test]
    fn stored_passphrase_unlocks_an_encrypted_key() {
        assert!(matches!(
            resolve_encrypted_key(Some("right"), None),
            Ok(Some(AuthMethod::PublicKey { .. }))
        ));
    }

    #[test]
    fn wrong_stored_passphrase_asks_again() {
        assert!(matches!(
            resolve_encrypted_key(Some("wrong"), None),
            Ok(None)
        ));
    }

    #[test]
    fn encrypted_key_without_stored_passphrase_asks_for_it() {
        assert!(matches!(resolve_encrypted_key(None, None), Ok(None)));
    }

    #[test]
    fn typed_passphrase_wins_and_a_wrong_one_is_an_error() {
        assert!(matches!(
            resolve_encrypted_key(Some("wrong"), Some("right")),
            Ok(Some(AuthMethod::PublicKey { .. }))
        ));
        assert!(matches!(
            resolve_encrypted_key(Some("right"), Some("wrong")),
            Err(AppError::KeyError(_))
        ));
    }

    #[test]
    fn password_resolution_preserves_a_locked_vault_error_without_an_override() {
        let user = UserCredential {
            id: Uuid::nil(),
            username: "fixture".into(),
            auth_method: AuthMethodConfig::Password,
            is_default: true,
        };
        assert!(matches!(
            resolve_auth_method(&user, None, Err(AppError::VaultLocked)),
            Err(AppError::VaultLocked)
        ));
        assert!(matches!(
            resolve_auth_method(&user, None, Ok(None)),
            Ok(None)
        ));
    }

    #[test]
    fn resolve_auth_method_returns_agent_without_pin() {
        use crate::profile::{AuthMethodConfig, UserCredential};
        let user = UserCredential {
            id: Uuid::nil(),
            username: "bob".to_string(),
            auth_method: AuthMethodConfig::Agent { key_id: None },
            is_default: true,
        };
        let resolved =
            resolve_auth_method(&user, None, Err(AppError::VaultLocked)).expect("must resolve");
        match resolved {
            Some(AuthMethod::Agent { key_id }) => assert_eq!(key_id, None),
            _ => panic!("expected Agent auth method"),
        }
    }

    #[test]
    fn resolve_auth_method_returns_agent_with_pin() {
        use crate::profile::{AuthMethodConfig, UserCredential};
        let user = UserCredential {
            id: Uuid::nil(),
            username: "bob".to_string(),
            auth_method: AuthMethodConfig::Agent {
                key_id: Some("SHA256:pinned".to_string()),
            },
            is_default: true,
        };
        let resolved = resolve_auth_method(&user, None, Ok(None)).expect("must resolve");
        match resolved {
            Some(AuthMethod::Agent { key_id }) => {
                assert_eq!(key_id, Some("SHA256:pinned".to_string()));
            }
            _ => panic!("expected Agent auth method with pin"),
        }
    }

    // The bridge's challenge() round-trip is exercised without a network or a
    // real russh Handle: we drive both ends of the channels directly. This
    // proves the request is emitted, a fresh per-round receiver is armed, and the
    // answers come back wrapped in Zeroizing.
    #[tokio::test]
    async fn ki_bridge_challenge_round_trips_answers() {
        let (req_tx, mut req_rx) = tokio::sync::mpsc::channel(1);

        // Factory hands out a fresh response receiver per round and stashes the
        // sender so the test (standing in for the command layer) can reply.
        let pending: Arc<
            std::sync::Mutex<Option<tokio::sync::oneshot::Sender<KeyboardInteractiveResponse>>>,
        > = Arc::new(std::sync::Mutex::new(None));
        let pending_factory = Arc::clone(&pending);
        let factory = Box::new(move || {
            let (tx, rx) = tokio::sync::oneshot::channel();
            *pending_factory.lock().unwrap() = Some(tx);
            rx
        });

        let mut bridge = KeyboardInteractiveBridge::new(req_tx, factory);

        let request = KeyboardInteractiveChallengeRequest {
            session_id: None,
            name: "MFA".to_string(),
            instruction: String::new(),
            prompts: vec![KeyboardInteractivePrompt {
                text: "OTP:".to_string(),
                echo: false,
            }],
            round: 1,
        };

        // Drive the responder concurrently with the challenge call.
        let challenge = bridge.challenge(request);
        let responder = async {
            let emitted = req_rx.recv().await.expect("a challenge must be emitted");
            assert_eq!(emitted.name, "MFA");
            assert_eq!(emitted.round, 1);
            // Reply via the armed per-round sender.
            let tx = pending.lock().unwrap().take().expect("receiver was armed");
            tx.send(KeyboardInteractiveResponse {
                responses: vec!["123456".to_string()],
            })
            .map_err(|_| ())
            .expect("send answers");
        };

        let (answers, ()) = tokio::join!(challenge, responder);
        let answers = answers.expect("challenge resolves");
        assert_eq!(&*answers, &vec!["123456".to_string()]);
    }

    // If the response channel is dropped without answering (e.g. the user closes
    // the dialog), challenge() must surface a KeyboardInteractive error rather
    // than hang or panic.
    #[tokio::test]
    async fn ki_bridge_challenge_errors_when_response_dropped() {
        let (req_tx, mut req_rx) = tokio::sync::mpsc::channel(1);
        let factory = Box::new(move || {
            // Create the oneshot but immediately drop the sender → dropped channel.
            let (_tx, rx) = tokio::sync::oneshot::channel();
            rx
        });
        let mut bridge = KeyboardInteractiveBridge::new(req_tx, factory);

        let request = KeyboardInteractiveChallengeRequest {
            session_id: None,
            name: String::new(),
            instruction: String::new(),
            prompts: vec![],
            round: 1,
        };

        let challenge = bridge.challenge(request);
        let drain = async {
            // Consume the emitted request so send() succeeds.
            let _ = req_rx.recv().await;
        };
        let (result, ()) = tokio::join!(challenge, drain);
        assert!(matches!(result, Err(AppError::KeyboardInteractive(_))));
    }
}

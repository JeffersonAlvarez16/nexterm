// commands/connection.rs — SSH connection Tauri commands
//
// Handles: connect, disconnect, list_sessions, get_session_state,
// respond_host_key_verification, test_connection

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::ipc::Channel;
use tauri::State;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::AppError;
use crate::profile::{
    AuthMethodConfig, ConnectionProfile, JumpAuthConfig, ProxyJumpConfig, UserCredential,
};
use crate::ssh::session;
use crate::state::{
    AppState, HostKeyVerificationRequest, HostKeyVerificationResponse,
    KeyboardInteractiveChallengeRequest, KeyboardInteractiveResponse, SessionId, SessionInfo,
    SessionState,
};

// ─── Session State Event (streamed via Channel) ─────────

#[derive(Clone, serde::Serialize)]
#[serde(tag = "event", content = "data", rename_all = "camelCase")]
pub enum SessionStateEvent {
    StateChanged {
        session_id: SessionId,
        state: SessionState,
    },
    HostKeyVerification(HostKeyVerificationRequest),
    KeyboardInteractiveChallenge(KeyboardInteractiveChallengeRequest),
}

// ─── Pending host key verifications ─────────────────────

/// We store the response_tx for pending host key verifications
/// keyed by session_id so the `respond_host_key_verification` command can find it.
type PendingVerifications = tokio::sync::Mutex<
    std::collections::HashMap<SessionId, oneshot::Sender<HostKeyVerificationResponse>>,
>;

/// Lazy-initialized global storage for pending host key verification channels.
/// This is necessary because the handler's oneshot bridge needs to be accessible
/// from the `respond_host_key_verification` command.
static PENDING_HK_VERIFICATIONS: std::sync::OnceLock<PendingVerifications> =
    std::sync::OnceLock::new();

fn pending_hk() -> &'static PendingVerifications {
    PENDING_HK_VERIFICATIONS
        .get_or_init(|| tokio::sync::Mutex::new(std::collections::HashMap::new()))
}

// ─── Pending keyboard-interactive challenges ────────────

/// Per-session response sender for the CURRENT keyboard-interactive challenge
/// round. Mirrors `PendingVerifications`, but the value is re-armed for EACH
/// challenge round (the bridge's factory replaces the entry before emitting the
/// next challenge), since one MFA flow can pose several rounds.
///
/// Guarded by a *synchronous* `std::sync::Mutex` (not the tokio one used for
/// host keys): every critical section is a single HashMap insert/remove with no
/// `.await`, and — crucially — the bridge's response-receiver factory is a
/// synchronous `FnMut` that must arm a sender without being able to `.await` a
/// tokio lock. A std mutex is both correct and the only thing callable here.
type PendingKeyboardInteractiveResponses = std::sync::Mutex<
    std::collections::HashMap<SessionId, oneshot::Sender<KeyboardInteractiveResponse>>,
>;

/// Lazy-initialized global storage for the in-flight keyboard-interactive
/// response channel, keyed by session id. The auth loop arms a fresh sender per
/// round; `respond_keyboard_interactive_challenge` removes and fires it.
static PENDING_KI_RESPONSES: std::sync::OnceLock<PendingKeyboardInteractiveResponses> =
    std::sync::OnceLock::new();

fn pending_ki() -> &'static PendingKeyboardInteractiveResponses {
    PENDING_KI_RESPONSES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

// ─── Commands ───────────────────────────────────────────

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectedConnectionTarget {
    host: String,
    port: u16,
    username: String,
    auth_method: AuthMethodConfig,
    jump_host: Option<ProxyJumpConfig>,
}

impl ExpectedConnectionTarget {
    pub(super) fn matches(&self, profile: &ConnectionProfile, user: &UserCredential) -> bool {
        self.host == profile.host
            && self.port == profile.port
            && self.username == user.username
            && self.auth_method == user.auth_method
            && self.jump_host == profile.jump_host
    }
}

/// Connect-only input. The credential command takes the destination without any override.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDestination {
    #[serde(flatten)]
    target: ExpectedConnectionTarget,
    bastion_override: Option<BastionOverride>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct BastionOverride {
    #[serde(deserialize_with = "deserialize_secret")]
    value: Zeroizing<String>,
    attempt_id: Uuid,
    remember: Option<bool>,
}

fn deserialize_secret<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Zeroizing<String>, D::Error> {
    serde::Deserialize::deserialize(input).map(Zeroizing::new)
}

struct PendingBastion {
    cancel: CancellationToken,
    credential: Option<(Uuid, &'static str)>,
    /// Position among attempts; a later one wins the stored credential.
    order: u64,
    newer_credential: bool,
}

enum BastionEntry {
    Pending(PendingBastion),
    Cancelled(Instant),
}

fn pending_bastions() -> &'static Mutex<HashMap<Uuid, BastionEntry>> {
    static ATTEMPTS: OnceLock<Mutex<HashMap<Uuid, BastionEntry>>> = OnceLock::new();
    ATTEMPTS.get_or_init(Mutex::default)
}

fn prune_cancelled_attempts(entries: &mut HashMap<Uuid, BastionEntry>) {
    // A cancel IPC can arrive before its connect IPC begins. Retain that cancel
    // for the lifetime of a queued attempt, not indefinitely.
    entries.retain(|_, entry| {
        !matches!(entry, BastionEntry::Cancelled(at) if at.elapsed() >= Duration::from_secs(180))
    });
}

fn bastion_cancelled() -> AppError {
    AppError::AuthFailed("Connection attempt cancelled".into())
}

struct BastionAttempt {
    id: Uuid,
    cancel: CancellationToken,
}

impl BastionAttempt {
    fn begin(id: Uuid) -> Result<Self, AppError> {
        let mut entries = pending_bastions().lock().unwrap();
        prune_cancelled_attempts(&mut entries);
        let std::collections::hash_map::Entry::Vacant(slot) = entries.entry(id) else {
            return Err(bastion_cancelled());
        };
        let cancel = CancellationToken::new();
        slot.insert(BastionEntry::Pending(PendingBastion {
            cancel: cancel.clone(),
            credential: None,
            order: 0,
            newer_credential: false,
        }));
        Ok(Self { id, cancel })
    }

    fn watch_credential(&self, id: Uuid, kind: &'static str) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if let Some(BastionEntry::Pending(entry)) =
            pending_bastions().lock().unwrap().get_mut(&self.id)
        {
            entry.credential = Some((id, kind));
            entry.order = NEXT.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for BastionAttempt {
    fn drop(&mut self) {
        pending_bastions().lock().unwrap().remove(&self.id);
    }
}

fn cancel_bastion_attempt(id: Uuid) {
    let mut entries = pending_bastions().lock().unwrap();
    prune_cancelled_attempts(&mut entries);
    match entries
        .entry(id)
        .or_insert_with(|| BastionEntry::Cancelled(Instant::now()))
    {
        BastionEntry::Pending(entry) => entry.cancel.cancel(),
        BastionEntry::Cancelled(_) => {}
    }
}

/// Called while holding the vault mutex, after an explicit bastion credential write.
pub(super) fn bastion_credential_changed(id: Uuid, kind: &str) {
    for entry in pending_bastions().lock().unwrap().values_mut() {
        if let BastionEntry::Pending(entry) = entry {
            entry.newer_credential |= entry.credential == Some((id, kind));
        }
    }
}

fn bastion_secret_kind(jump: &ProxyJumpConfig) -> &'static str {
    match jump.auth_method {
        JumpAuthConfig::Password => "password",
        JumpAuthConfig::PublicKey { .. } => "passphrase",
    }
}

async fn remember_bastion(
    state: &AppState,
    profile_id: Uuid,
    user_id: Uuid,
    expected: &ExpectedConnectionTarget,
    attempt: &BastionAttempt,
    secret: &Zeroizing<String>,
) -> Result<(), AppError> {
    // The same target check as connect and target-user remember, performed again
    // while holding profiles through the write. Never resolve SSH auth here.
    let profiles = state.profiles.lock().await;
    let current_matches = profiles
        .iter()
        .find(|p| p.id == profile_id)
        .is_some_and(|p| {
            p.users
                .iter()
                .find(|u| u.id == user_id)
                .is_some_and(|u| expected.matches(p, u))
        });
    if !current_matches {
        return Ok(());
    }
    let mut vault = state.vault.lock().await;
    let mut pending = pending_bastions().lock().unwrap();
    let Some(BastionEntry::Pending(entry)) = pending.get(&attempt.id) else {
        return Err(bastion_cancelled());
    };
    if entry.cancel.is_cancelled() {
        return Err(bastion_cancelled());
    }
    let Some((id, kind)) = entry.credential.filter(|_| !entry.newer_credential) else {
        return Ok(());
    };
    let order = entry.order;
    let vault = vault.as_mut().ok_or(AppError::VaultLocked)?;
    super::vault::write_credential(vault, &state.auto_lock, &id, None, kind, secret)?;
    // Older attempts for the same credential must not replace this value later.
    for other in pending.values_mut() {
        if let BastionEntry::Pending(other) = other {
            other.newer_credential |= other.credential == Some((id, kind)) && other.order < order;
        }
    }
    Ok(())
}

// Desktop IPC only. The phone and agent protocols do not dispatch Tauri commands.
#[cfg(desktop)]
#[tauri::command]
pub(crate) fn use_nexterm_known_hosts(window: tauri::WebviewWindow) -> Result<(), AppError> {
    if window.label() != "main" {
        return Err(AppError::Other(
            "NexTerm's known hosts list can only be enabled from the main window".into(),
        ));
    }
    crate::ssh::known_hosts::use_own_known_hosts()
}

#[cfg(all(desktop, unix))]
#[path = "remote_connection.rs"]
mod remote_connection;
#[cfg(all(desktop, unix))]
pub(crate) use remote_connection::{DesktopAttempts, RemoteConnector};

type CredentialKinds<'a> = (Option<&'static str>, Option<(&'a Uuid, &'static str)>);

fn credential_kinds<'a>(
    profile: &'a ConnectionProfile,
    resolved_user: &UserCredential,
    typed: bool,
    typed_bastion: bool,
) -> CredentialKinds<'a> {
    let user_credential_type = match (&resolved_user.auth_method, typed) {
        (AuthMethodConfig::Password, false) => Some("password"),
        (AuthMethodConfig::PublicKey { .. }, false) => Some("passphrase"),
        _ => None,
    };
    let jump_credential = profile
        .jump_host
        .as_ref()
        .filter(|_| !typed_bastion)
        .and_then(|jump| {
            let credential_type = match jump.auth_method {
                JumpAuthConfig::Password => "password",
                JumpAuthConfig::PublicKey {
                    passphrase_in_keychain: true,
                    ..
                } => "passphrase",
                JumpAuthConfig::PublicKey { .. } => return None,
            };
            Some((&jump.id, credential_type))
        });
    (user_credential_type, jump_credential)
}

fn capture_credentials(
    kinds: CredentialKinds<'_>,
    profile: Uuid,
    user: Uuid,
    capture: impl Fn(&Uuid, Option<&Uuid>, &str) -> session::StoredAuthSecret,
) -> (session::StoredAuthSecret, session::StoredAuthSecret) {
    let (user_kind, jump_kind) = kinds;
    (
        user_kind.map_or(Ok(None), |kind| capture(&profile, Some(&user), kind)),
        jump_kind.map_or(Ok(None), |(id, kind)| capture(id, None, kind)),
    )
}

#[tauri::command]
pub async fn connect(
    state: State<'_, AppState>,
    profile_id: Uuid,
    user_id: Option<Uuid>,
    password: Option<String>,
    expected_target: Option<ConnectDestination>,
    on_event: Channel<SessionStateEvent>,
) -> Result<SessionId, AppError> {
    connect_profile(
        &state,
        profile_id,
        user_id,
        password,
        expected_target,
        on_event,
    )
    .await
}

async fn connect_profile(
    state: &AppState,
    profile_id: Uuid,
    user_id: Option<Uuid>,
    password: Option<String>,
    destination: Option<ConnectDestination>,
    on_event: Channel<SessionStateEvent>,
) -> Result<SessionId, AppError> {
    // Zeroize even rejected overrides. Empty means no override; whitespace is a value.
    let password = password
        .map(Zeroizing::new)
        .filter(|secret| !secret.is_empty());
    let (expected_target, bastion_override) = destination.map_or((None, None), |input| {
        (
            Some(input.target),
            input
                .bastion_override
                .filter(|secret| !secret.value.is_empty()),
        )
    });
    let expected_target = if password.is_some() || bastion_override.is_some() {
        Some(expected_target.ok_or(AppError::ConnectionTargetChanged)?)
    } else {
        None
    };
    let bastion_attempt = bastion_override
        .as_ref()
        .map(|secret| BastionAttempt::begin(secret.attempt_id))
        .transpose()?;
    let target_error = |err| {
        if expected_target.is_some() {
            AppError::ConnectionTargetChanged
        } else {
            err
        }
    };
    // Capture credentials against the same profile that passes the target
    // check. Writers also acquire profiles before the vault.
    let profiles = state.profiles.lock().await;
    let profile = profiles
        .iter()
        .find(|p| p.id == profile_id)
        .cloned()
        .ok_or_else(|| {
            target_error(AppError::ProfileError(format!(
                "Profile not found: {profile_id}"
            )))
        })?;

    // Resolve which user to connect as
    let resolved_user: UserCredential = match user_id {
        Some(uid) => profile
            .users
            .iter()
            .find(|u| u.id == uid)
            .cloned()
            .ok_or_else(|| target_error(AppError::UserNotFound(uid)))?,
        None => {
            if profile.users.len() == 1 {
                profile.users[0].clone()
            } else {
                return Err(target_error(AppError::UserSelectionRequired));
            }
        }
    };

    // Check the owned snapshot this entire attempt will use, before opening
    // either SSH connection. A later profile save cannot retarget this attempt.
    if expected_target
        .as_ref()
        .is_some_and(|expected| !expected.matches(&profile, &resolved_user))
    {
        return Err(AppError::ConnectionTargetChanged);
    }
    if let (Some(attempt), Some(secret)) = (&bastion_attempt, &bastion_override) {
        let jump = profile
            .jump_host
            .as_ref()
            .ok_or(AppError::ConnectionTargetChanged)?;
        if secret.remember.unwrap_or(true) {
            // Explicit writers also hold profiles until their vault write completes.
            attempt.watch_credential(jump.id, bastion_secret_kind(jump));
        }
    }

    #[cfg(all(desktop, unix))]
    let _desktop_attempt = state.desktop_attempts.begin((profile.id, resolved_user.id));
    let kinds = credential_kinds(
        &profile,
        &resolved_user,
        password.is_some(),
        bastion_override.is_some(),
    );
    let (user_secret, jump_secret) = if kinds.0.is_some() || kinds.1.is_some() {
        let vault = state.vault.lock().await;
        capture_credentials(
            kinds,
            profile.id,
            resolved_user.id,
            |id, user, kind| match vault.as_ref() {
                Some(vault) => {
                    super::vault::get_credential_for_auth(vault, &state.auto_lock, id, user, kind)
                }
                None => Ok(None),
            },
        )
    } else {
        (Ok(None), Ok(None))
    };
    drop(profiles);

    // ── Phase 0: verify and authenticate the bastion, then open the target tunnel ──
    let bastion = if let Some(jump) = profile.jump_host.as_ref() {
        let phase_error = |err| {
            tracing::warn!(
                "Bastion phase failed for {}:{} (target {}:{}) — {err}",
                jump.host,
                jump.port,
                profile.host,
                profile.port
            );
            match err {
                AppError::KnownHostsPermissionDenied(_) => err,
                _ => AppError::AuthFailed(format!("Bastion connection failed: {err}")),
            }
        };
        let phase = async {
            let (handle, used_typed) = session::authenticate_bastion(
                jump,
                bastion_override.as_ref().map(|secret| &secret.value),
                jump_secret,
            )
            .await
            .map_err(phase_error)?;
            if let (true, Some(attempt), Some(secret), Some(expected)) = (
                used_typed,
                &bastion_attempt,
                &bastion_override,
                &expected_target,
            ) {
                if secret.remember.unwrap_or(true) {
                    remember_bastion(
                        state,
                        profile.id,
                        resolved_user.id,
                        expected,
                        attempt,
                        &secret.value,
                    )
                    .await?;
                }
            }
            session::prepare_bastion_channel(handle, jump, &profile.host, profile.port)
                .await
                .map_err(phase_error)
        };
        Some(if let Some(attempt) = &bastion_attempt {
            tokio::select! {
                biased;
                _ = attempt.cancel.cancelled() => return Err(bastion_cancelled()),
                result = phase => result?,
            }
        } else {
            phase.await?
        })
    } else {
        None
    };
    drop(bastion_attempt);
    drop(bastion_override);

    // ── Phase 1: Prepare connection — extract channels BEFORE handshake ──
    // This is critical: `check_server_key` runs inside `russh::client::connect`
    // and blocks the handshake until the user responds. If we don't wire up the
    // HK bridge first, the response channel is never reachable → deadlock.
    let (session_id, handshake_handle, channels) = session::prepare_connection(&profile);

    // Notify: Connecting (with real session ID — available before handshake now)
    let _ = on_event.send(SessionStateEvent::StateChanged {
        session_id,
        state: SessionState::Connecting,
    });

    // Store the response sender BEFORE the handshake so `respond_host_key_verification`
    // can find it when `check_server_key` fires during `russh::client::connect`.
    {
        let mut pending = pending_hk().lock().await;
        pending.insert(session_id, channels.hk_response_tx);
    }

    // Spawn the HK request watcher BEFORE the handshake — it must be ready to
    // receive the request that `check_server_key` sends during the handshake.
    let on_event_clone = on_event.clone();
    let hk_session_id = session_id;
    let hk_task = tokio::spawn(async move {
        match channels.hk_request_rx.await {
            Ok(mut request) => {
                request.session_id = Some(hk_session_id);
                let _ = on_event_clone.send(SessionStateEvent::HostKeyVerification(request));
            }
            Err(_) => {
                // Channel was dropped — key was already trusted (no dialog needed)
            }
        }
    });

    // ── Phase 2: SSH handshake to the TARGET (triggers check_server_key) ──
    // When `bastion` is Some, the handshake runs over the bastion's
    // direct-tcpip stream and the bastion handle is moved into the resulting
    // SessionHandle. If the target handshake fails, the consumed
    // BastionConnection is dropped here (inside do_handshake), tearing down the
    // bastion hop — no leak.
    let handshake_result = session::do_handshake(handshake_handle, &profile, bastion).await;

    // If handshake failed, clean up HK state and propagate error
    let mut handle = match handshake_result {
        Ok(h) => h,
        Err(err) => {
            // Clean up pending HK entry + watcher task
            {
                let mut pending = pending_hk().lock().await;
                pending.remove(&session_id);
            }
            hk_task.abort();

            let _ = on_event.send(SessionStateEvent::StateChanged {
                session_id,
                state: SessionState::Error {
                    message: err.to_string(),
                },
            });

            tracing::warn!(
                "Session {session_id} handshake failed for {}:{} — {err}",
                profile.host,
                profile.port
            );

            return Err(err);
        }
    };

    // ── Phase 3: Authentication ─────────────────────────────
    // Handshake succeeded (host key verified). Clean up HK state — it's no
    // longer needed and must not linger if auth fails and we retry.
    {
        let mut pending = pending_hk().lock().await;
        pending.remove(&session_id);
    }
    hk_task.abort();

    // Store resolved user info in the session handle
    handle.user_id = resolved_user.id;
    handle.username = resolved_user.username.clone();

    // ── Keyboard-interactive (MFA) bridge ──────────────────────────
    // Built up front so it can be handed to `authenticate`. It only does work if
    // the resolved method is keyboard-interactive; otherwise the request channel
    // is simply never used. The bridge mirrors the host-key oneshot pattern but
    // for MULTIPLE challenge rounds: an mpsc carries each round's challenge to
    // this command, which forwards it to the frontend as a
    // `KeyboardInteractiveChallenge` event, and a per-round oneshot (armed by the
    // factory below, stored in `pending_ki`) carries the answers back.
    let (ki_request_tx, mut ki_request_rx) =
        tokio::sync::mpsc::channel::<KeyboardInteractiveChallengeRequest>(1);

    // Factory: arm a fresh response oneshot for the NEXT round, store its sender
    // in the pending map keyed by session id, return the receiver to the bridge.
    let ki_session_id = session_id;
    let ki_response_factory = Box::new(move || {
        let (tx, rx) = oneshot::channel::<KeyboardInteractiveResponse>();
        // Synchronous std-mutex insert — no `.await`, safe inside this FnMut.
        pending_ki().lock().unwrap().insert(ki_session_id, tx);
        rx
    });

    let ki_bridge = session::KeyboardInteractiveBridge::new(ki_request_tx, ki_response_factory);

    // Forward each emitted challenge to the frontend (injecting the session id
    // so the dialog can respond without awaiting the connect promise — mirrors
    // the host-key request watcher). Lives until the bridge's request sender is
    // dropped (end of the auth block).
    let on_event_ki = on_event.clone();
    let ki_forward_task = tokio::spawn(async move {
        while let Some(mut request) = ki_request_rx.recv().await {
            request.session_id = Some(ki_session_id);
            let _ = on_event_ki.send(SessionStateEvent::KeyboardInteractiveChallenge(request));
        }
    });

    let auth_result: Result<(), AppError> = async {
        match session::resolve_auth_method(&resolved_user, password, user_secret)? {
            Some(auth) => {
                // Notify: Authenticating
                let _ = on_event.send(SessionStateEvent::StateChanged {
                    session_id,
                    state: SessionState::Authenticating,
                });

                // Authenticate with the resolved user's username. The KI bridge
                // is consumed here; the password/public-key paths ignore it.
                session::authenticate(&mut handle, auth, &resolved_user.username, Some(ki_bridge))
                    .await?;
            }
            None => {
                // Need user input for password/passphrase — return error
                // (frontend should prompt and retry)
                return Err(AppError::AuthFailed(
                    "Password or passphrase required — please provide credentials".to_string(),
                ));
            }
        }

        Ok(())
    }
    .await;

    // ── Tear down the keyboard-interactive bridge ───────────────────
    // The bridge (and its request sender) was moved into `authenticate`, so by
    // here the auth attempt has finished and the sender is dropped: the forward
    // task's `recv()` loop will end on its own. Abort it as a safety net and drop
    // any still-armed per-round response sender so no entry lingers between
    // connection attempts (the answers themselves were already zeroized inside
    // the auth loop).
    ki_forward_task.abort();
    pending_ki().lock().unwrap().remove(&session_id);

    // ── Handle auth failure: disconnect and propagate error ──────
    if let Err(err) = auth_result {
        // Notify frontend about the error state
        let _ = on_event.send(SessionStateEvent::StateChanged {
            session_id,
            state: SessionState::Error {
                message: err.to_string(),
            },
        });

        // Disconnect the SSH handle to release resources
        session::disconnect(&mut handle).await.ok();

        tracing::warn!(
            "Session {session_id} auth failed for {}:{} — cleaned up: {err}",
            profile.host,
            profile.port
        );

        return Err(err);
    }

    // ── Success path ─────────────────────────────────────────────

    // Notify: Connected
    let _ = on_event.send(SessionStateEvent::StateChanged {
        session_id,
        state: SessionState::Connected,
    });

    {
        let mut sessions = state.sessions.lock().await;
        publish_session(
            &mut sessions,
            state.sessions.clone(),
            state.archives.clone(),
            handle,
            channels.disconnect_rx,
            move |session_id| {
                let _ = on_event.send(SessionStateEvent::StateChanged {
                    session_id,
                    state: SessionState::Disconnected,
                });
            },
            true,
        );
    }

    tracing::info!(
        "Session {session_id} connected to {}:{}",
        profile.host,
        profile.port
    );

    Ok(session_id)
}

fn publish_session(
    sessions: &mut HashMap<SessionId, crate::state::SessionHandle>,
    sessions_arc: crate::state::SharedSessions,
    archives: crate::archive::store::Store,
    handle: crate::state::SessionHandle,
    disconnect_rx: oneshot::Receiver<String>,
    disconnected: impl FnOnce(SessionId) + Send + 'static,
    log_detail: bool,
) {
    let session_id = handle.id;
    sessions.insert(session_id, handle);
    tokio::spawn(async move {
        if let Ok(reason) = disconnect_rx.await {
            if log_detail {
                tracing::warn!(
                    "Session {session_id}: server-initiated disconnect detected: {reason}"
                );
            } else {
                tracing::info!("Phone-opened session disconnected");
            }

            let mut sessions = sessions_arc.lock().await;
            if let Some(session) = sessions.get_mut(&session_id) {
                session.cancel_token.cancel();
                session.state = SessionState::Disconnected;
                session.ssh_handle.take();
                if !log_detail {
                    // A phone-opened target can disconnect independently of its bastion.
                    session.bastion_handle.take();
                }
            }
            drop(sessions);
            archives.close_session(session_id).await;
            disconnected(session_id);
        }
    });
}

#[tauri::command]
pub async fn disconnect(
    state: State<'_, AppState>,
    session_id: SessionId,
    pending_bastion: Option<bool>,
) -> Result<(), AppError> {
    if pending_bastion == Some(true) {
        cancel_bastion_attempt(session_id);
        return Ok(());
    }
    let mut handle = state
        .sessions
        .lock()
        .await
        .remove(&session_id)
        .ok_or(AppError::SessionNotFound(session_id))?;

    state.archives.close_session(session_id).await;
    session::disconnect(&mut handle).await?;

    tracing::info!("Session {session_id} disconnected");

    Ok(())
}

#[tauri::command]
pub async fn list_sessions(state: State<'_, AppState>) -> Result<Vec<SessionInfo>, AppError> {
    let sessions = state.sessions.lock().await;

    let infos: Vec<SessionInfo> = sessions
        .values()
        .map(|h| SessionInfo {
            id: h.id,
            profile_id: h.profile.id,
            profile_name: h.profile.name.clone(),
            host: format!("{}:{}", h.profile.host, h.profile.port),
            port: h.profile.port,
            user_id: h.user_id,
            username: h.username.clone(),
            state: h.state.clone(),
            terminal_count: h.terminals.len(),
            has_sftp: h.sftp.is_some(),
            tunnel_count: h.tunnels.len(),
        })
        .collect();

    Ok(infos)
}

#[tauri::command]
pub async fn get_session_state(
    state: State<'_, AppState>,
    session_id: SessionId,
) -> Result<SessionState, AppError> {
    let sessions = state.sessions.lock().await;
    let handle = sessions
        .get(&session_id)
        .ok_or(AppError::SessionNotFound(session_id))?;
    Ok(handle.state.clone())
}

#[tauri::command]
pub async fn respond_host_key_verification(
    session_id: SessionId,
    response: HostKeyVerificationResponse,
) -> Result<(), AppError> {
    let tx = {
        let mut pending = pending_hk().lock().await;
        pending.remove(&session_id)
    };

    if let Some(tx) = tx {
        tx.send(response).map_err(|_| {
            AppError::Other("Host key verification channel already closed".to_string())
        })?;
        Ok(())
    } else {
        Err(AppError::Other(format!(
            "No pending host key verification for session {session_id}"
        )))
    }
}

/// Deliver the user's answers for the in-flight keyboard-interactive challenge
/// round back to the awaiting auth loop. Mirrors `respond_host_key_verification`,
/// but the response carrier holds the per-prompt answers.
///
/// SECURITY: the answers are NOT logged here (nor anywhere). They flow straight
/// into the oneshot the auth loop awaits, which wraps them in `Zeroizing`.
#[tauri::command]
pub async fn respond_keyboard_interactive_challenge(
    session_id: SessionId,
    responses: KeyboardInteractiveResponse,
) -> Result<(), AppError> {
    // Remove the armed sender for THIS round (std-mutex; no `.await` held).
    let tx = pending_ki().lock().unwrap().remove(&session_id);

    if let Some(tx) = tx {
        tx.send(responses).map_err(|_| {
            AppError::KeyboardInteractive(
                "keyboard-interactive challenge channel already closed".to_string(),
            )
        })?;
        Ok(())
    } else {
        Err(AppError::KeyboardInteractive(format!(
            "no pending keyboard-interactive challenge for session {session_id}"
        )))
    }
}

// ─── SSH Key Discovery ──────────────────────────────────────

#[tauri::command]
pub fn list_ssh_keys() -> Result<Vec<crate::ssh::keys::KeyInfo>, AppError> {
    crate::ssh::keys::list_available_keys()
}

// ─── Test Connection ────────────────────────────────────

use crate::state::HostKeyStatus;
use serde::Serialize;

/// Serializable result returned by `test_connection`.
/// The frontend uses `authenticated` to decide whether to save credentials.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestConnectionResult {
    /// True only if the credential was actually validated against the server.
    pub authenticated: bool,
    /// Host-key verification outcome: "trusted" | "unknown" | "changed" | "revoked".
    pub host_key: String,
    /// Human-readable summary.
    pub message: String,
}

/// Map a HostKeyStatus to its wire-format label string.
/// Pure and side-effect free — tested in unit tests below.
fn host_key_label(status: &HostKeyStatus) -> &'static str {
    match status {
        HostKeyStatus::Trusted => "trusted",
        HostKeyStatus::Unknown { .. } => "unknown",
        HostKeyStatus::Changed { .. } => "changed",
        HostKeyStatus::Revoked => "revoked",
    }
}

/// `test_connection` may send credentials ONLY to an already-trusted host.
/// Pure, side-effect-free decision gate so it can be unit-tested in isolation.
fn may_authenticate(status: &HostKeyStatus) -> bool {
    matches!(status, HostKeyStatus::Trusted)
}

/// SSH handler used exclusively by `test_connection`.
///
/// Unlike the interactive flow, it never prompts the user. Instead it verifies
/// the server's key against known_hosts and captures the result so the command
/// can refuse to authenticate against any host that is not already `Trusted`.
struct TestConnectionHandler {
    verifier: crate::ssh::known_hosts::HostVerifier,
    /// Captured verification result (shared so `test_connection` can read it
    /// after the handshake completes). `None` means verification could not run
    /// (e.g. the handshake failed before/at key check).
    status: std::sync::Arc<std::sync::Mutex<Option<HostKeyStatus>>>,
}

impl russh::client::Handler for TestConnectionHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        presented: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Do not prompt, save keys, or authenticate against an unverified host.
        let status = self.verifier.verify(presented)?;
        let allow = may_authenticate(&status);
        *self.status.lock().unwrap() = Some(status);
        Ok(allow)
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

/// Test connection timeout (seconds)
const TEST_CONNECTION_TIMEOUT_SECS: u64 = 10;

#[tauri::command]
pub async fn test_connection(
    host: String,
    port: u16,
    username: String,
    auth_method_type: String,
    password: Option<String>,
    private_key_path: Option<String>,
) -> Result<TestConnectionResult, AppError> {
    use crate::profile::{AuthMethodConfig, UserCredential};

    let password: Option<Zeroizing<String>> = password.map(Zeroizing::new);

    // Build auth config from the raw form values
    let auth_method = match auth_method_type.as_str() {
        "publicKey" => AuthMethodConfig::PublicKey {
            private_key_path: private_key_path.unwrap_or_default(),
            passphrase_in_keychain: false,
        },
        _ => AuthMethodConfig::Password,
    };

    // Build a temporary UserCredential for auth resolution
    let temp_user = UserCredential {
        id: Uuid::nil(),
        username: username.clone(),
        auth_method,
        is_default: true,
    };

    // ── TCP + SSH handshake with a known_hosts-verifying handler ──
    // The handler captures the verification result; we inspect it AFTER the
    // handshake to decide whether sending credentials is safe.
    // Share the exact same client config (incl. keepalive) as the interactive
    // path — see `session::build_client_config` for why keepalive matters.
    let (config, verifier) = session::configure_host_verification(&host, port)?;
    let host_check = verifier.initial_check();
    let addr = (host.as_str(), port);

    let hk_status: Arc<std::sync::Mutex<Option<HostKeyStatus>>> =
        Arc::new(std::sync::Mutex::new(None));
    let handler = TestConnectionHandler {
        verifier,
        status: Arc::clone(&hk_status),
    };

    let connect_result = tokio::time::timeout(
        Duration::from_secs(TEST_CONNECTION_TIMEOUT_SECS),
        russh::client::connect(Arc::new(config), addr, handler),
    )
    .await
    .map_err(|_| AppError::ConnectionTimeout)?;

    // Take the captured verification status BEFORE interpreting connect_result.
    // When check_server_key returns Ok(false) (Unknown/Changed), `connect`
    // returns Err — so we must branch on the captured status first; only a
    // `None` status means verification did not return a classification.
    let captured_status = hk_status.lock().unwrap().take();

    let mut ssh_handle = match captured_status {
        // Host key verified and trusted → handshake succeeded, proceed to auth.
        Some(HostKeyStatus::Trusted) => connect_result.map_err(AppError::Ssh)?,
        // Reachable but not yet trusted → never send credentials.
        Some(ref status @ HostKeyStatus::Unknown { .. }) => {
            return Ok(TestConnectionResult {
                authenticated: false,
                host_key: host_key_label(status).to_string(),
                message: "Host reachable, but its host key is not trusted yet. \
                    Connect once to verify and save the key, then test credentials."
                    .to_string(),
            });
        }
        // Key changed → possible MITM → refuse, surface as structured result.
        Some(ref status @ HostKeyStatus::Changed { .. }) => {
            return Ok(TestConnectionResult {
                authenticated: false,
                host_key: host_key_label(status).to_string(),
                message: "Host key has CHANGED — possible MITM. \
                    Connect to review and explicitly accept the new key first."
                    .to_string(),
            });
        }
        // Revoked key → refuse outright.
        Some(ref status @ HostKeyStatus::Revoked) => {
            return Ok(TestConnectionResult {
                authenticated: false,
                host_key: host_key_label(status).to_string(),
                message: "Host key is REVOKED.".to_string(),
            });
        }
        // The certificate may have been refused before check_server_key ran.
        None => connect_result.map_err(|error| host_check.connection_error(error))?,
    };

    // ── Resolve auth method and authenticate ──
    // This temporary user has only the explicit form input, never vault data.
    let auth = session::resolve_auth_method(&temp_user, password, Ok(None))?;

    let result: Result<TestConnectionResult, AppError> = match auth {
        Some(session::AuthMethod::Password(pw)) => {
            let auth_result = ssh_handle
                .authenticate_password(&username, &*pw)
                .await
                .map_err(AppError::Ssh)?;
            if auth_result.success() {
                Ok(TestConnectionResult {
                    authenticated: true,
                    host_key: "trusted".to_string(),
                    message: "Connection successful".to_string(),
                })
            } else {
                Ok(TestConnectionResult {
                    authenticated: false,
                    host_key: "trusted".to_string(),
                    message: format!("Server rejected authentication for user '{username}'"),
                })
            }
        }
        Some(session::AuthMethod::PublicKey { key }) => {
            let arc_key = Arc::new(*key);
            let hash_alg = session::resolve_rsa_hash_alg(&ssh_handle).await?;
            let key_with_alg = russh::keys::PrivateKeyWithHashAlg::new(arc_key, hash_alg);
            let result = ssh_handle
                .authenticate_publickey(&username, key_with_alg)
                .await
                .map_err(AppError::Ssh)?;
            if result.success() {
                Ok(TestConnectionResult {
                    authenticated: true,
                    host_key: "trusted".to_string(),
                    message: "Connection successful".to_string(),
                })
            } else {
                Ok(TestConnectionResult {
                    authenticated: false,
                    host_key: "trusted".to_string(),
                    message: format!("Server rejected public key for user '{username}'"),
                })
            }
        }
        // `test_connection` builds its auth config from raw form values that map
        // only to Password / PublicKey, so resolve_auth_method never returns
        // KeyboardInteractive here. There is also no challenge dialog to drive in
        // a one-shot test. Surface that clearly instead of leaving the match
        // non-total.
        Some(session::AuthMethod::KeyboardInteractive(_)) => Err(AppError::KeyboardInteractive(
            "keyboard-interactive auth cannot be tested non-interactively".to_string(),
        )),
        // `test_connection` builds its auth config from raw form values that map
        // only to Password / PublicKey, so resolve_auth_method never returns
        // Agent here. Refuse explicitly (mirrors the KeyboardInteractive arm)
        // rather than leaving the match non-total — agent auth is exercised
        // through the live connect path, not the one-shot tester.
        Some(session::AuthMethod::Agent { .. }) => Err(AppError::Agent(
            "SSH agent auth cannot be tested non-interactively".to_string(),
        )),
        None => Err(AppError::AuthFailed(
            "Password or passphrase required".to_string(),
        )),
    };

    // ── Always disconnect cleanly ──
    let _ = ssh_handle
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await;

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::HostKeyStatus;
    use serde_json::{json, Value};
    use std::{future::Future, task::Poll};

    async fn poll_connection_preflight(
        password: Option<&str>,
        expected_target: Option<Value>,
    ) -> Poll<Result<SessionId, AppError>> {
        let state = AppState::default();
        let user = UserCredential {
            id: Uuid::new_v4(),
            username: "admin".into(),
            auth_method: AuthMethodConfig::PublicKey {
                private_key_path: "/fixture-key".into(),
                passphrase_in_keychain: false,
            },
            is_default: true,
        };
        let (user_id, profile_id) = (user.id, Uuid::new_v4());
        state.profiles.lock().await.push(ConnectionProfile {
            id: profile_id,
            host: "saved.example".into(),
            port: 2200,
            users: vec![user],
            jump_host: Some(ProxyJumpConfig {
                id: Uuid::nil(),
                host: "bastion.example".into(),
                port: 2222,
                user: "relay".into(),
                auth_method: JumpAuthConfig::Password,
            }),
            ..Default::default()
        });
        // Block Phase 0 on the in-memory vault mutex. No socket or real vault
        // is used: a pending future reached Phase 0; a rejection must precede it.
        let _vault = state.vault.lock().await;
        let mut connection = std::pin::pin!(connect_profile(
            &state,
            profile_id,
            Some(user_id),
            password.map(str::to_owned),
            expected_target.map(|target| serde_json::from_value(target).unwrap()),
            Channel::new(|_| panic!("preflight must not emit a connection event")),
        ));
        let result = std::future::poll_fn(|cx| Poll::Ready(connection.as_mut().poll(cx))).await;
        assert!(state.sessions.lock().await.is_empty());
        result
    }

    #[test]
    #[cfg_attr(windows, ignore = "HOME cannot redirect known_hosts on Windows")]
    fn stored_auth_uses_the_vault_snapshot_taken_before_network_io() {
        run_isolated_loopback("snapshot");
    }

    #[test]
    #[cfg_attr(windows, ignore = "HOME cannot redirect known_hosts on Windows")]
    fn typed_bastion_secret_is_stored_before_the_target_tunnel() {
        run_isolated_loopback("accepted");
        run_isolated_loopback("accepted-passphrase");
    }

    #[test]
    #[cfg_attr(windows, ignore = "HOME cannot redirect known_hosts on Windows")]
    fn rejected_or_unreachable_bastion_preserves_the_stored_secret() {
        run_isolated_loopback("rejected");
        run_isolated_loopback("unreachable");
    }

    #[test]
    #[cfg_attr(windows, ignore = "HOME cannot redirect known_hosts on Windows")]
    fn accepted_bastion_cannot_overwrite_a_newer_secret_or_changed_profile() {
        run_isolated_loopback("newer");
        run_isolated_loopback("changed");
    }

    #[test]
    #[cfg_attr(windows, ignore = "HOME cannot redirect known_hosts on Windows")]
    fn cancellation_during_bastion_auth_keeps_the_stored_secret() {
        run_isolated_loopback("cancelled");
    }

    fn run_isolated_loopback(case: &str) {
        // Isolate known_hosts without modifying HOME in the parallel test process.
        let home = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "commands::connection::tests::vault_snapshot_loopback_peer",
                "--ignored",
                "--nocapture",
            ])
            .env("HOME", home.path())
            .env("NEXTERM_VAULT_SNAPSHOT_TEST_HOME", home.path())
            .env("NEXTERM_VAULT_SNAPSHOT_TEST_CASE", case)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "isolated SSH test failed: {stdout}\n{}",
            String::from_utf8_lossy(&child.stderr),
        );
    }

    #[tokio::test]
    #[ignore = "spawned by stored_auth_uses_the_vault_snapshot_taken_before_network_io"]
    async fn vault_snapshot_loopback_peer() {
        const ORIGINAL: &str = "original synthetic password";
        const REPLACEMENT: &str = "replacement synthetic password";

        struct Peer(Option<oneshot::Sender<bool>>);
        impl russh::server::Handler for Peer {
            type Error = russh::Error;

            async fn auth_password(
                &mut self,
                user: &str,
                password: &str,
            ) -> Result<russh::server::Auth, Self::Error> {
                let matched = user == "fixture" && password == ORIGINAL;
                self.0.take().unwrap().send(matched).unwrap();
                Ok(if matched {
                    russh::server::Auth::Accept
                } else {
                    russh::server::Auth::reject()
                })
            }
        }

        let home = std::path::PathBuf::from(
            std::env::var_os("NEXTERM_VAULT_SNAPSHOT_TEST_HOME").expect("isolated child only"),
        );
        assert_eq!(
            crate::ssh::known_hosts::known_hosts_path(),
            home.join(".ssh/known_hosts")
        );
        let case = std::env::var("NEXTERM_VAULT_SNAPSHOT_TEST_CASE").unwrap();
        if case != "snapshot" {
            bastion_remember_peer(&home, &case).await;
            return;
        }
        for bastion in [false, true] {
            let state = AppState::default();
            let vault_dir = tempfile::tempdir_in(&home).unwrap();
            let mut vault =
                crate::vault::Vault::create(vault_dir.path(), "synthetic vault key").unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let host = address.ip().to_string();
            let key = russh::keys::PrivateKey::random(
                &mut ssh_rand::rng(),
                russh::keys::Algorithm::Ed25519,
            )
            .unwrap();
            crate::ssh::known_hosts::add_host_key(&host, address.port(), key.public_key()).unwrap();
            let profile_id = Uuid::new_v4();
            let jump_id = Uuid::new_v4();
            let user_id = Uuid::new_v4();
            let vault_key = if bastion {
                super::super::vault::vault_key(&jump_id, None, "password")
            } else {
                super::super::vault::vault_key(&profile_id, Some(&user_id), "password")
            };
            vault.store(&vault_key, ORIGINAL).unwrap();
            *state.vault.lock().await = Some(vault);
            state.profiles.lock().await.push(ConnectionProfile {
                id: profile_id,
                host: if bastion {
                    "target.example".into()
                } else {
                    host.clone()
                },
                port: address.port(),
                users: vec![UserCredential {
                    id: user_id,
                    username: "fixture".into(),
                    auth_method: AuthMethodConfig::Password,
                    is_default: true,
                }],
                jump_host: bastion.then(|| ProxyJumpConfig {
                    id: jump_id,
                    host,
                    port: address.port(),
                    user: "fixture".into(),
                    auth_method: JumpAuthConfig::Password,
                }),
                ..Default::default()
            });

            let (auth_tx, auth_rx) = oneshot::channel();
            let connect = connect_profile(
                &state,
                profile_id,
                Some(user_id),
                None,
                None,
                Channel::new(|_| Ok(())),
            );
            let server = async {
                let (socket, _) = listener.accept().await.unwrap();
                // TCP has started, but the peer hasn't started its SSH handshake.
                // Neither application mutex may be held while waiting for it.
                let profiles = state
                    .profiles
                    .try_lock()
                    .expect("profiles locked during TCP");
                state
                    .vault
                    .try_lock()
                    .expect("vault locked during TCP")
                    .as_mut()
                    .unwrap()
                    .store(&vault_key, REPLACEMENT)
                    .unwrap();
                drop(profiles);
                let config = russh::server::Config {
                    keys: vec![key],
                    ..Default::default()
                };
                let _peer =
                    russh::server::run_stream(Arc::new(config), socket, Peer(Some(auth_tx)))
                        .await
                        .unwrap();
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(connect, server)
            })
            .await
            .unwrap();
            assert!(
                auth_rx.await.unwrap(),
                "SSH peer received the later vault value (bastion={bastion})"
            );
            if bastion {
                // The fixture does not open a forwarding channel. It must get
                // that far rather than fail password authentication.
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("Bastion connection failed"));
            } else {
                assert!(result.is_ok(), "{result:?}");
            }
        }
    }

    async fn bastion_remember_peer(home: &std::path::Path, case: &str) {
        const ORIGINAL: &str = "previous fixture";
        const TYPED: &str = "  new fixture  ";

        struct Peer {
            state: Arc<AppState>,
            id: Uuid,
            reject: bool,
            accepted_now: bool,
            cancel_id: Option<Uuid>,
            client_key: Option<russh::keys::PublicKey>,
            kind: &'static str,
            received: Option<oneshot::Sender<(bool, bool)>>,
            tunnel: Option<oneshot::Sender<bool>>,
        }

        impl russh::server::Handler for Peer {
            type Error = russh::Error;

            async fn auth_password(
                &mut self,
                user: &str,
                password: &str,
            ) -> Result<russh::server::Auth, Self::Error> {
                let matched = user == "relay" && password == TYPED;
                let untouched = has_bastion_secret(&self.state, self.id, self.kind, ORIGINAL).await;
                self.received
                    .take()
                    .unwrap()
                    .send((matched, untouched))
                    .unwrap();
                if let Some(id) = self.cancel_id {
                    cancel_bastion_attempt(id);
                }
                Ok(if matched && !self.reject {
                    russh::server::Auth::Accept
                } else {
                    russh::server::Auth::reject()
                })
            }

            async fn auth_publickey(
                &mut self,
                user: &str,
                key: russh::server::VerifiedPublicKey<'_>,
            ) -> Result<russh::server::Auth, Self::Error> {
                let matched = user == "relay"
                    && self
                        .client_key
                        .as_ref()
                        .is_some_and(|expected| expected.key_data() == key.public_key.key_data());
                let untouched = has_bastion_secret(&self.state, self.id, self.kind, ORIGINAL).await;
                self.received
                    .take()
                    .unwrap()
                    .send((matched, untouched))
                    .unwrap();
                Ok(if matched {
                    russh::server::Auth::Accept
                } else {
                    russh::server::Auth::reject()
                })
            }

            async fn channel_open_direct_tcpip(
                &mut self,
                _channel: russh::Channel<russh::server::Msg>,
                _host_to_connect: &str,
                _port_to_connect: u32,
                _originator_address: &str,
                _originator_port: u32,
                reply: russh::server::ChannelOpenHandle,
                _session: &mut russh::server::Session,
            ) -> Result<(), Self::Error> {
                let expected = if self.accepted_now { TYPED } else { ORIGINAL };
                let stored = has_bastion_secret(&self.state, self.id, self.kind, expected).await;
                self.tunnel.take().unwrap().send(stored).unwrap();
                // Simulate an unreachable target without contacting any target server.
                reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
                Ok(())
            }
        }

        async fn has_bastion_secret(
            state: &AppState,
            id: Uuid,
            kind: &str,
            expected: &str,
        ) -> bool {
            let vault = state.vault.lock().await;
            super::super::vault::get_credential_from_vault(vault.as_ref().unwrap(), &id, None, kind)
                .unwrap()
                .is_some_and(|value| value.as_str() == expected)
        }

        let state = Arc::new(AppState::default());
        let vault_dir = tempfile::tempdir_in(home).unwrap();
        let vault = crate::vault::Vault::create(vault_dir.path(), "synthetic vault key").unwrap();
        *state.vault.lock().await = Some(vault);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let host = address.ip().to_string();
        let key =
            russh::keys::PrivateKey::random(&mut ssh_rand::rng(), russh::keys::Algorithm::Ed25519)
                .unwrap();
        crate::ssh::known_hosts::add_host_key(&host, address.port(), key.public_key()).unwrap();
        let profile_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let jump_id = Uuid::new_v4();
        let attempt_id = Uuid::new_v4();
        let (auth_method, client_key, kind) = if case == "accepted-passphrase" {
            let path = vault_dir.path().join("fixture-key");
            let key = russh::keys::PrivateKey::random(
                &mut ssh_rand::rng(),
                russh::keys::Algorithm::Ed25519,
            )
            .unwrap();
            let pem = key
                .encrypt(&mut ssh_rand::rng(), TYPED)
                .unwrap()
                .to_openssh(russh::keys::ssh_key::LineEnding::LF)
                .unwrap();
            std::fs::write(&path, pem.as_bytes()).unwrap();
            (
                json!({ "type": "publicKey", "privateKeyPath": path, "passphraseInKeychain": false }),
                Some(key.public_key().clone()),
                "passphrase",
            )
        } else {
            (json!({ "type": "password" }), None, "password")
        };
        let mut target = matching_target();
        let jump_json = json!({
            "id": jump_id, "host": host, "port": address.port(), "user": "relay", "authMethod": auth_method
        });
        target["jumpHost"] = jump_json.clone();
        target["bastionOverride"] = json!({ "value": TYPED, "attemptId": attempt_id });
        state.profiles.lock().await.push(ConnectionProfile {
            id: profile_id,
            host: "saved.example".into(),
            port: 2200,
            users: vec![UserCredential {
                id: user_id,
                username: "admin".into(),
                auth_method: serde_json::from_value(target["authMethod"].clone()).unwrap(),
                is_default: true,
            }],
            jump_host: Some(serde_json::from_value(jump_json).unwrap()),
            ..Default::default()
        });
        super::super::vault::store_credential_for(&state, jump_id, None, kind, ORIGINAL, None)
            .await
            .unwrap();
        let (received_tx, received_rx) = oneshot::channel();
        let (tunnel_tx, tunnel_rx) = oneshot::channel();
        let connect = connect_profile(
            &state,
            profile_id,
            Some(user_id),
            None,
            Some(serde_json::from_value(target).unwrap()),
            Channel::new(|_| panic!("target phase must not emit events without a tunnel")),
        );
        let accepts_and_remembers = matches!(case, "accepted" | "accepted-passphrase");
        let server = async {
            if case == "unreachable" {
                drop(listener);
                return;
            }
            let (socket, _) = listener.accept().await.unwrap();
            if case == "newer" {
                // Even saving the same value again is a newer write.
                super::super::vault::store_credential_for(
                    &state, jump_id, None, "password", ORIGINAL, None,
                )
                .await
                .unwrap();
            } else if case == "changed" {
                state.profiles.lock().await[0].users[0].username = "edited".into();
            }
            let config = russh::server::Config {
                keys: vec![key],
                ..Default::default()
            };
            let _peer = russh::server::run_stream(
                Arc::new(config),
                socket,
                Peer {
                    state: Arc::clone(&state),
                    id: jump_id,
                    reject: case == "rejected",
                    accepted_now: accepts_and_remembers,
                    cancel_id: (case == "cancelled").then_some(attempt_id),
                    client_key,
                    kind,
                    received: Some(received_tx),
                    tunnel: Some(tunnel_tx),
                },
            )
            .await
            .unwrap();
        };
        // Only a guard against a hang: the vault key derivation is slow in debug
        // builds when the whole suite runs in parallel.
        let (result, ()) = tokio::time::timeout(Duration::from_secs(60), async {
            tokio::join!(connect, server)
        })
        .await
        .unwrap();
        let message = result.unwrap_err().to_string();
        if case != "unreachable" {
            let (typed, untouched) = received_rx.await.unwrap();
            assert!(
                typed,
                "peer must receive the typed override, not the stored credential"
            );
            assert!(
                untouched,
                "bastion vault entry changed before SSH authentication"
            );
        }
        if accepts_and_remembers || matches!(case, "newer" | "changed") {
            assert!(
                tunnel_rx.await.unwrap(),
                "unexpected vault entry when opening the target tunnel"
            );
            assert!(message.contains("could not open a tunnel"));
        } else if case == "rejected" {
            assert!(message.contains("rejected authentication"));
        } else if case == "cancelled" {
            assert!(message.contains("Connection attempt cancelled"));
        } else {
            assert!(message.contains("Bastion connection failed"));
        }
        assert!(
            has_bastion_secret(
                &state,
                jump_id,
                kind,
                if accepts_and_remembers {
                    TYPED
                } else {
                    ORIGINAL
                }
            )
            .await
        );
        assert!(state.sessions.lock().await.is_empty());
    }

    #[tokio::test]
    async fn an_older_attempt_cannot_overwrite_a_newer_accepted_secret() {
        for older_first in [false, true] {
            let state = AppState::default();
            let dir = tempfile::tempdir().unwrap();
            *state.vault.lock().await =
                Some(crate::vault::Vault::create(dir.path(), "synthetic vault key").unwrap());
            let (profile_id, user_id, jump_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
            let mut target = matching_target();
            target["jumpHost"]["id"] = json!(jump_id);
            state.profiles.lock().await.push(ConnectionProfile {
                id: profile_id,
                host: "saved.example".into(),
                port: 2200,
                users: vec![UserCredential {
                    id: user_id,
                    username: "admin".into(),
                    auth_method: serde_json::from_value(target["authMethod"].clone()).unwrap(),
                    is_default: true,
                }],
                jump_host: Some(serde_json::from_value(target["jumpHost"].clone()).unwrap()),
                ..Default::default()
            });
            let expected: ExpectedConnectionTarget = serde_json::from_value(target).unwrap();
            let attempts = ["older", "newer"].map(|value| {
                let attempt = BastionAttempt::begin(Uuid::new_v4()).unwrap();
                attempt.watch_credential(jump_id, "password");
                (attempt, Zeroizing::new(value.to_owned()))
            });
            for index in if older_first { [0, 1] } else { [1, 0] } {
                let (attempt, value) = &attempts[index];
                remember_bastion(&state, profile_id, user_id, &expected, attempt, value)
                    .await
                    .unwrap();
            }
            let vault = state.vault.lock().await;
            let stored = super::super::vault::get_credential_from_vault(
                vault.as_ref().unwrap(),
                &jump_id,
                None,
                "password",
            )
            .unwrap()
            .unwrap();
            assert_eq!(stored.as_str(), "newer", "older_first: {older_first}");
        }
    }

    #[tokio::test]
    async fn typed_bastion_secret_checks_the_destination_before_network_io() {
        let mut target = matching_target();
        target["jumpHost"]["host"] = json!("previous-relay.example");
        target["bastionOverride"] = json!({"value": " ", "attemptId": Uuid::new_v4()});
        assert!(matches!(
            poll_connection_preflight(None, Some(target)).await,
            Poll::Ready(Err(AppError::ConnectionTargetChanged)),
        ));
    }

    fn matching_target() -> Value {
        json!({
            "host": "saved.example",
            "port": 2200,
            "username": "admin",
            "authMethod": { "type": "publicKey", "privateKeyPath": "/fixture-key", "passphraseInKeychain": false },
            "jumpHost": { "id": Uuid::nil(), "host": "bastion.example", "port": 2222, "user": "relay", "authMethod": { "type": "password" } },
        })
    }

    #[tokio::test]
    async fn typed_secret_rejects_mismatched_target_before_bastion() {
        for (field, value) in [
            ("/host", json!("previous.example")),
            ("/port", json!(22)),
            ("/username", json!("other")),
            ("/authMethod", json!({"type": "password"})),
            ("/authMethod/privateKeyPath", json!("/other-fixture-key")),
            ("/authMethod/passphraseInKeychain", json!(true)),
            ("/jumpHost", Value::Null),
            ("/jumpHost/id", json!(Uuid::from_u128(1))),
            ("/jumpHost/host", json!("other-bastion.example")),
            ("/jumpHost/port", json!(22)),
            ("/jumpHost/user", json!("other")),
            (
                "/jumpHost/authMethod",
                json!({"type": "publicKey", "privateKeyPath": "/fixture-key"}),
            ),
        ] {
            let mut expected = matching_target();
            *expected.pointer_mut(field).unwrap() = value;
            let result = poll_connection_preflight(Some("  fixture  "), Some(expected)).await;
            assert!(
                matches!(result, Poll::Ready(Err(ref err)) if err.to_string() == "Connection target changed or could not be confirmed. Start the connection again."),
                "changed field reached the network phase or returned an unexpected error: {field} ({result:?})"
            );
        }
    }

    #[tokio::test]
    async fn typed_secret_requires_an_expected_target() {
        let result = poll_connection_preflight(Some("  "), None).await;
        assert!(
            matches!(result, Poll::Ready(Err(err)) if err.to_string() == "Connection target changed or could not be confirmed. Start the connection again.")
        );
    }

    #[tokio::test]
    async fn matching_target_and_no_override_connections_can_proceed() {
        assert!(
            poll_connection_preflight(Some("  "), Some(matching_target()))
                .await
                .is_pending()
        );
        assert!(poll_connection_preflight(None, None).await.is_pending());
        let mut stale = matching_target();
        stale["host"] = json!("previous.example");
        assert!(poll_connection_preflight(None, Some(stale.clone()))
            .await
            .is_pending());
        assert!(poll_connection_preflight(Some(""), Some(stale))
            .await
            .is_pending());
    }

    #[test]
    fn may_authenticate_allows_trusted() {
        assert!(may_authenticate(&HostKeyStatus::Trusted));
    }

    #[test]
    fn may_authenticate_refuses_unknown() {
        let status = HostKeyStatus::Unknown {
            fingerprint: "SHA256:abc".to_string(),
            key_type: "ssh-ed25519".to_string(),
        };
        assert!(!may_authenticate(&status));
    }

    #[test]
    fn may_authenticate_refuses_changed_same_key_type() {
        // old_key_type: None → genuine fingerprint change on the same algorithm
        let status = HostKeyStatus::Changed {
            old_fingerprint: "SHA256:old".to_string(),
            new_fingerprint: "SHA256:new".to_string(),
            key_type: "ssh-ed25519".to_string(),
            old_key_type: None,
        };
        assert!(!may_authenticate(&status));
    }

    #[test]
    fn may_authenticate_refuses_changed_different_key_type() {
        // old_key_type: Some(..) → algorithm changed; still treated as a key change
        let status = HostKeyStatus::Changed {
            old_fingerprint: "SHA256:old".to_string(),
            new_fingerprint: "SHA256:new".to_string(),
            key_type: "ssh-ed25519".to_string(),
            old_key_type: Some("ssh-rsa".to_string()),
        };
        assert!(!may_authenticate(&status));
    }

    // ── host_key_label tests (RED until helper is added) ──────────────────

    #[test]
    fn host_key_label_trusted() {
        assert_eq!(host_key_label(&HostKeyStatus::Trusted), "trusted");
    }

    #[test]
    fn host_key_label_unknown() {
        let status = HostKeyStatus::Unknown {
            fingerprint: "SHA256:abc".to_string(),
            key_type: "ssh-ed25519".to_string(),
        };
        assert_eq!(host_key_label(&status), "unknown");
    }

    #[test]
    fn host_key_label_changed() {
        let status = HostKeyStatus::Changed {
            old_fingerprint: "SHA256:old".to_string(),
            new_fingerprint: "SHA256:new".to_string(),
            key_type: "ssh-ed25519".to_string(),
            old_key_type: None,
        };
        assert_eq!(host_key_label(&status), "changed");
    }

    #[test]
    fn host_key_label_revoked() {
        assert_eq!(host_key_label(&HostKeyStatus::Revoked), "revoked");
    }
}

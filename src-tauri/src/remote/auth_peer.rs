//! Single-use handshake state owned by one v1 connection.
use std::{
    future::pending,
    sync::{atomic::Ordering, Arc, Weak},
    time::Duration,
};

use serde_json::{json, Value};
use tokio::{
    sync::oneshot,
    time::{sleep_until, timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    audit::{Event, LocalResult},
    pair_crypto::{decode, encode, Transcript},
    pairing::{valid_name, Gate, Link, Registry},
    wire::{Code, Control},
};

const PROOF_TTL: Duration = Duration::from_secs(5);

pub(super) struct Peer {
    gate: Arc<Gate>,
    link: Arc<Link>,
    phase: Phase,
}

enum Phase {
    Idle,
    Pair {
        id: Uuid,
        name: String,
        transcript: Transcript,
        expires: Instant,
    },
    Approval {
        expires: Instant,
        reply: oneshot::Receiver<Result<String, Code>>,
    },
    Auth {
        transcript: Transcript,
        expires: Instant,
    },
    Authenticated(Uuid),
    Done,
}

impl Peer {
    pub(super) fn new(gate: Arc<Gate>) -> Self {
        let link = Arc::new(Link {
            stop: gate.stop.child_token(),
            authenticated: false.into(),
            work_slots: Arc::new(tokio::sync::Semaphore::new(super::flow::MAX_CHANNELS)),
        });
        Self {
            gate,
            link,
            phase: Phase::Idle,
        }
    }

    pub(super) fn stop(&self) -> CancellationToken {
        self.link.stop.clone()
    }

    pub(super) fn guard(&self) -> (Arc<Gate>, CancellationToken) {
        (self.gate.clone(), self.stop())
    }

    pub(super) fn lease(&self) -> Arc<Link> {
        self.link.clone()
    }

    fn live(&self) -> bool {
        self.gate.live() && !self.link.stop.is_cancelled()
    }

    pub(super) fn device(&self) -> Option<Uuid> {
        match self.phase {
            Phase::Authenticated(id) if self.live() => Some(id),
            _ => None,
        }
    }

    pub(super) async fn notification(&mut self) -> Result<Value, Code> {
        match &mut self.phase {
            Phase::Pair { expires, .. } => {
                sleep_until(*expires).await;
                Err(Code::PairingExpired)
            }
            Phase::Auth {
                transcript,
                expires,
            } => {
                sleep_until(*expires).await;
                self.gate.audit.record(
                    Event::Authenticate,
                    Some(transcript.device),
                    None,
                    Code::Timeout,
                );
                self.phase = Phase::Done;
                Err(Code::Timeout)
            }
            Phase::Approval { expires, reply } => {
                let proof = timeout_at(*expires, reply)
                    .await
                    .map_err(|_| Code::PairingExpired)?
                    .map_err(|_| Code::PairingExpired)??;
                self.phase = Phase::Done;
                Ok(json!({"type":"pair.ok", "proof":proof}))
            }
            _ => pending().await,
        }
    }

    pub(super) async fn control(&mut self, control: Control) -> Result<Value, Code> {
        let attempt = match &control {
            Control::AuthStart { device_id, .. } => Some((Some(*device_id), false)),
            Control::AuthProof { .. } => Some((
                match &self.phase {
                    Phase::Auth { transcript, .. } => Some(transcript.device),
                    _ => None,
                },
                true,
            )),
            _ => None,
        };
        let result = self.control_inner(control).await;
        if let Some((device, proof)) = attempt {
            match result {
                Err(code) => {
                    self.gate
                        .audit
                        .record(Event::Authenticate, device, None, code);
                    self.phase = Phase::Done;
                }
                Ok(_) if proof => {
                    self.gate
                        .audit
                        .record(Event::Authenticate, device, None, LocalResult::Ok)
                }
                Ok(_) => {}
            }
        }
        result
    }

    async fn control_inner(&mut self, control: Control) -> Result<Value, Code> {
        let gate = &self.gate;
        // Only enrollment needs the SSH vault unlocked. Authentication and
        // subsequent operations never access the vault or its activity clock.
        let _pairing_vault = if matches!(
            control,
            Control::PairStart { .. } | Control::PairProof { .. }
        ) {
            let vault = gate.vault.lock().await;
            super::unlocked(vault.as_ref()).map_err(|_| Code::Unauthenticated)?;
            Some(vault)
        } else {
            None
        };
        let mut state = gate.state()?;
        let registry = Registry::load(gate.store.as_ref()).map_err(|_| {
            gate.stop.cancel();
            Code::Unauthenticated
        })?;
        if self.link.stop.is_cancelled() {
            return Err(Code::Unauthenticated);
        }
        let now = gate.now();
        match (std::mem::replace(&mut self.phase, Phase::Done), control) {
            (
                Phase::Idle,
                Control::PairStart {
                    desktop_id,
                    invite_id,
                    device_id,
                    client_nonce,
                    name,
                },
            ) => {
                if !valid_name(&name) {
                    return Err(Code::ProtocolError);
                }
                let desktop = registry.as_ref().map_or(gate.desktop, |r| r.desktop);
                if desktop_id != desktop || !Registry::can_enroll(registry.as_ref(), device_id) {
                    return Err(Code::Unauthenticated);
                }
                if state.pending.is_some() {
                    return Err(Code::PairingBusy);
                }
                let invite = state
                    .invite
                    .as_ref()
                    .filter(|i| i.id == invite_id)
                    .ok_or(Code::PairingExpired)?;
                let transcript = Transcript::new(
                    desktop_id,
                    invite_id,
                    device_id,
                    decode(&client_nonce)?,
                    Some(&name),
                );
                let reply = json!({"type":"pair.challenge", "serverNonce":encode(transcript.server_nonce),
                    "proof":transcript.tag(&invite.seed, b"nexterm-v1/pair/server\0")});
                self.phase = Phase::Pair {
                    id: invite_id,
                    name,
                    transcript,
                    expires: invite.expires.min(now + PROOF_TTL),
                };
                Ok(reply)
            }
            (
                Phase::Pair {
                    id,
                    name,
                    transcript,
                    expires,
                },
                Control::PairProof { proof },
            ) => {
                if now >= expires {
                    return Err(Code::PairingExpired);
                }
                if !Registry::can_enroll(registry.as_ref(), transcript.device) {
                    return Err(Code::Unauthenticated);
                }
                let (expires, reply) =
                    state.reserve(id, name, transcript, &decode(&proof)?, self.link.clone())?;
                self.phase = Phase::Approval { expires, reply };
                gate.terminal_ui.pairing_changed();
                Ok(json!({"type":"pair.pending"}))
            }
            (
                Phase::Idle,
                Control::AuthStart {
                    desktop_id,
                    device_id,
                    client_nonce,
                },
            ) => {
                let client_nonce = decode(&client_nonce)?;
                if desktop_id != registry.as_ref().map_or(gate.desktop, |r| r.desktop) {
                    return Err(Code::Unauthenticated);
                }
                let registry = registry.as_ref().ok_or(Code::DeviceUnknown)?;
                if registry.desktop != desktop_id {
                    return Err(Code::Unauthenticated);
                }
                let key = registry.auth_key(device_id)?;
                if state
                    .peers
                    .get(&device_id)
                    .and_then(Weak::upgrade)
                    .is_some()
                {
                    return Err(Code::DeviceBusy);
                }
                let transcript =
                    Transcript::new(desktop_id, gate.epoch, device_id, client_nonce, None);
                let reply = json!({"type":"auth.challenge", "epoch":gate.epoch, "serverNonce":encode(transcript.server_nonce),
                    "proof":transcript.tag(key, b"nexterm-v1/auth/server\0")});
                state.peers.insert(device_id, Arc::downgrade(&self.link));
                self.phase = Phase::Auth {
                    transcript,
                    expires: now + PROOF_TTL,
                };
                Ok(reply)
            }
            (
                Phase::Auth {
                    transcript,
                    expires,
                },
                Control::AuthProof { proof },
            ) => {
                if now >= expires {
                    return Err(Code::Timeout);
                }
                let key = registry
                    .as_ref()
                    .and_then(|r| r.key(transcript.device))
                    .ok_or(Code::Unauthenticated)?;
                transcript.verify(key, b"nexterm-v1/auth/client\0", &decode(&proof)?)?;
                if !self.live() {
                    return Err(Code::Unauthenticated);
                }
                self.phase = Phase::Authenticated(transcript.device);
                self.link.authenticated.store(true, Ordering::Relaxed);
                Ok(json!({"type":"auth.ok"}))
            }
            _ => Err(Code::Unauthenticated),
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        if let Phase::Auth { transcript, .. } = &self.phase {
            self.gate.audit.record(
                Event::Authenticate,
                Some(transcript.device),
                None,
                Code::Canceled,
            );
        }
        self.link.stop.cancel();
    }
}

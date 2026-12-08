//! Desktop-owned invitation and device registry for a single enablement epoch.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};

use qrcode::{render::svg, QrCode};
use serde::{Deserialize, Serialize};
use tokio::{sync::oneshot, time::Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    desktop::{ApprovalView, Desktop, TerminalView},
    pair_crypto::{encode, random, Key, Transcript},
    policy::{LocalShare, Policy},
    suspend::SuspendFence,
    wire::{Code, VERSION},
};
use crate::{error::AppError, state::SharedSessions, vault::Vault};

pub(super) type VaultHandle = Arc<tokio::sync::Mutex<Option<Vault>>>;
const INVITE_TTL: Duration = Duration::from_secs(90);
const MAX_DEVICES: usize = 32;
const REGISTRY_KEY: &str = "nexterm.remote.devices.v1";

pub(super) struct Gate {
    data: Mutex<State>,
    pub(super) vault: VaultHandle,
    pub(super) epoch: Uuid,
    pub(super) desktop: Uuid,
    pub(super) stop: CancellationToken,
    pub(super) suspend: SuspendFence,
    pub(super) policy: Policy,
    pub(super) terminal_ui: Arc<Desktop>,
    #[cfg(test)]
    pub(super) elapsed_for_test: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    pub(super) approval_ttl_ms: std::sync::atomic::AtomicU64,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) invite: Option<Invite>,
    pub(super) pending: Option<Pending>,
    pub(super) peers: HashMap<Uuid, Weak<Link>>,
}

pub(super) struct Link {
    pub(super) stop: CancellationToken,
    pub(super) authenticated: std::sync::atomic::AtomicBool,
    pub(super) terminal_slots: Arc<tokio::sync::Semaphore>,
}

pub(super) struct Invite {
    pub(super) id: Uuid,
    pub(super) expires: Instant,
    pub(super) seed: Key,
}

pub(super) struct Pending {
    pub(super) view: PairingView,
    pub(super) expires: Instant,
    pub(super) transcript: Transcript,
    pub(super) key: Key,
    pub(super) reply: oneshot::Sender<Result<String, Code>>,
    pub(super) link: Arc<Link>,
}

#[derive(Serialize, Clone)]
pub(crate) struct PairingView {
    id: Uuid,
    pub(super) name: String,
    code: String,
}

#[derive(Serialize)]
pub(crate) struct InvitationView {
    pub(super) id: Uuid,
    pub(super) svg: String,
    #[cfg(test)]
    #[serde(skip)]
    pub(super) payload: Zeroizing<String>,
}

#[derive(Serialize)]
pub(crate) struct RemoteStatus {
    enabled: bool,
    unlocked: bool,
    invite: Option<Uuid>,
    pending: Option<PairingView>,
    devices: Vec<DeviceView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    shares: Vec<LocalShare>,
    #[serde(rename = "terminalApprovals")]
    terminal_approvals: Vec<ApprovalView>,
    terminals: Vec<TerminalView>,
}

#[derive(Serialize)]
struct DeviceView {
    id: Uuid,
    name: String,
    connected: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Registry {
    pub(super) desktop: Uuid,
    devices: BTreeMap<Uuid, Device>,
    revoked: BTreeSet<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct Device {
    name: String,
    key: Key,
}

impl Registry {
    pub(super) fn load(vault: &Vault) -> Result<Option<Self>, AppError> {
        vault
            .get(REGISTRY_KEY)?
            .map(|text| {
                serde_json::from_str(&text)
                    .map_err(|_| AppError::VaultError("Invalid remote device registry".into()))
            })
            .transpose()
    }

    fn save(&self, vault: &mut Vault) -> Result<(), AppError> {
        let text = Zeroizing::new(serde_json::to_string(self)?);
        vault.store(REGISTRY_KEY, &text)
    }

    pub(super) fn auth_key(&self, id: Uuid) -> Result<&Key, Code> {
        if self.revoked.contains(&id) {
            return Err(Code::DeviceRevoked);
        }
        self.key(id).ok_or(Code::DeviceUnknown)
    }

    pub(super) fn key(&self, id: Uuid) -> Option<&Key> {
        if self.revoked.contains(&id) {
            return None;
        }
        self.devices.get(&id).map(|d| &d.key)
    }

    pub(super) fn can_enroll(registry: Option<&Self>, id: Uuid) -> bool {
        !id.is_nil()
            && registry.is_none_or(|r| {
                r.devices.len() < MAX_DEVICES
                    && !r.devices.contains_key(&id)
                    && !r.revoked.contains(&id)
            })
    }
}

impl Gate {
    pub(super) fn new(
        vault: VaultHandle,
        desktop: Uuid,
        sessions: SharedSessions,
        terminal_ui: Desktop,
    ) -> io::Result<Self> {
        Ok(Self {
            data: Mutex::default(),
            vault,
            epoch: Uuid::new_v4(),
            desktop,
            stop: CancellationToken::new(),
            suspend: SuspendFence::new()?,
            policy: Policy::new(sessions),
            terminal_ui: Arc::new(terminal_ui),
            #[cfg(test)]
            elapsed_for_test: 0.into(),
            #[cfg(test)]
            approval_ttl_ms: 60_000.into(),
        })
    }

    pub(super) fn approval_ttl(&self) -> Duration {
        #[cfg(test)]
        return Duration::from_millis(
            self.approval_ttl_ms
                .load(std::sync::atomic::Ordering::Relaxed),
        );
        #[cfg(not(test))]
        Duration::from_secs(60)
    }

    pub(super) fn now(&self) -> Instant {
        let now = Instant::now();
        #[cfg(test)]
        let now = now
            + Duration::from_secs(
                self.elapsed_for_test
                    .load(std::sync::atomic::Ordering::Relaxed),
            );
        now
    }

    pub(super) fn live(&self) -> bool {
        if !self.stop.is_cancelled() && !self.suspend.unchanged() {
            self.stop.cancel();
        }
        !self.stop.is_cancelled()
    }

    pub(super) fn invalidate(&self) {
        let mut state = self.data.lock().unwrap();
        self.stop.cancel();
        *state = State::default();
    }

    pub(super) fn state(&self) -> Result<MutexGuard<'_, State>, Code> {
        let mut data = self.data.lock().unwrap();
        if !self.live() {
            return Err(Code::Unauthenticated);
        }
        data.expire(self.now());
        Ok(data)
    }

    pub(super) fn invite(&self) -> Result<InvitationView, AppError> {
        let mut state = self.state().map_err(local_error)?;
        if state.pending.is_some() {
            return Err(local_error(Code::PairingBusy));
        }
        let invite = Invite {
            id: Uuid::new_v4(),
            expires: self.now() + INVITE_TTL,
            seed: Key(random()),
        };
        let payload = Zeroizing::new(format!(
            "nexterm-pair:{VERSION}:{}:{}:{}",
            self.desktop,
            invite.id,
            encode(invite.seed.0.as_slice())
        ));
        let svg = QrCode::new(payload.as_bytes())
            .map_err(|_| AppError::Other("Cannot render pairing invitation".into()))?
            .render::<svg::Color<'_>>()
            .min_dimensions(240, 240)
            .build();
        let id = invite.id;
        state.invite = Some(invite);
        Ok(InvitationView {
            id,
            svg,
            #[cfg(test)]
            payload,
        })
    }

    pub(super) fn decide(
        &self,
        vault: &mut Vault,
        id: Uuid,
        code: Option<&str>,
        name: Option<&str>,
    ) -> Result<(), AppError> {
        let mut state = self.state().map_err(local_error)?;
        if code.is_none() && state.invite.as_ref().is_some_and(|i| i.id == id) {
            state.invite = None;
            return Ok(());
        }
        let pending = state
            .pending
            .as_ref()
            .filter(|p| p.view.id == id)
            .ok_or_else(|| local_error(Code::PairingExpired))?;
        let Some(code) = code else {
            let pending = state.pending.take().unwrap();
            tracing::info!(device_id = %pending.transcript.device, "Remote pairing denied");
            let _ = pending.reply.send(Err(Code::PairingDenied));
            return Ok(());
        };
        if code != pending.view.code {
            return Err(AppError::Other("Comparison code does not match".into()));
        }
        let name = name
            .filter(|n| valid_name(n))
            .ok_or_else(|| AppError::Other("Invalid device name".into()))?;
        let mut registry = Registry::load(vault)?.unwrap_or_else(|| Registry {
            desktop: self.desktop,
            devices: BTreeMap::new(),
            revoked: BTreeSet::new(),
        });
        let device = pending.transcript.device;
        if !Registry::can_enroll(Some(&registry), device) {
            return Err(local_error(Code::Unauthenticated));
        }
        // Recheck after vault reads, just before the one-use approval is committed.
        if !self.live() || self.now() >= pending.expires || pending.reply.is_closed() {
            return Err(local_error(Code::PairingExpired));
        }
        let pending = state.pending.take().unwrap();
        let proof = pending
            .transcript
            .tag(&pending.key, b"nexterm-v1/pair/accept\0");
        registry.devices.insert(
            device,
            Device {
                name: name.into(),
                key: pending.key,
            },
        );
        // The vault only returns an error before publication. If the replacement
        // is visible but not confirmed durable, it adopts it and logs a warning.
        if let Err(error) = registry.save(vault) {
            let _ = pending.reply.send(Err(Code::PairingDenied));
            return Err(error);
        }
        state.peers.insert(device, Arc::downgrade(&pending.link));
        tracing::info!(device_id = %device, "Remote pairing approved");
        let _ = pending.reply.send(Ok(proof));
        Ok(())
    }
}

impl State {
    fn expire(&mut self, now: Instant) {
        if self
            .invite
            .as_ref()
            .is_some_and(|invite| now >= invite.expires)
        {
            self.invite = None;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|p| now >= p.expires || p.reply.is_closed())
        {
            self.pending = None;
        }
        self.peers.retain(|_, link| link.strong_count() > 0);
    }

    pub(super) fn reserve(
        &mut self,
        id: Uuid,
        name: String,
        transcript: Transcript,
        proof: &[u8; 32],
        link: Arc<Link>,
    ) -> Result<(Instant, oneshot::Receiver<Result<String, Code>>), Code> {
        let invite = self
            .invite
            .as_ref()
            .filter(|i| i.id == id)
            .ok_or(Code::PairingExpired)?;
        transcript.verify(&invite.seed, b"nexterm-v1/pair/client\0", proof)?;
        let invite = self.invite.take().unwrap();
        let (reply, receiver) = oneshot::channel();
        let view = PairingView {
            id,
            name,
            code: transcript.comparison_code(&invite.seed),
        };
        self.pending = Some(Pending {
            view,
            expires: invite.expires,
            key: transcript.device_key(&invite.seed),
            transcript,
            reply,
            link,
        });
        Ok((invite.expires, receiver))
    }
}

pub(super) fn status(
    gate: Option<Arc<Gate>>,
    vault: Option<&Vault>,
) -> Result<RemoteStatus, AppError> {
    let state = gate.as_ref().and_then(|g| g.state().ok());
    let devices = vault
        .map(Registry::load)
        .transpose()?
        .flatten()
        .map(|registry| {
            registry
                .devices
                .into_iter()
                .map(|(id, device)| DeviceView {
                    id,
                    name: device.name,
                    connected: state
                        .as_ref()
                        .and_then(|s| s.peers.get(&id))
                        .and_then(Weak::upgrade)
                        .is_some_and(|link| {
                            !link.stop.is_cancelled()
                                && link
                                    .authenticated
                                    .load(std::sync::atomic::Ordering::Relaxed)
                        }),
                })
                .collect()
        })
        .unwrap_or_default();
    let live = gate.as_ref().filter(|g| g.live());
    Ok(RemoteStatus {
        shares: live.map_or_else(Vec::new, |g| g.policy.local()),
        terminal_approvals: live.map_or_else(Vec::new, |g| g.terminal_ui.approvals()),
        terminals: live.map_or_else(Vec::new, |g| g.terminal_ui.terminals()),
        enabled: state.is_some(),
        unlocked: vault.is_some(),
        invite: state.as_ref().and_then(|s| s.invite.as_ref().map(|i| i.id)),
        pending: state.and_then(|s| s.pending.as_ref().map(|p| p.view.clone())),
        devices,
    })
}

pub(super) fn revoke(gate: Option<Arc<Gate>>, vault: &mut Vault, id: Uuid) -> Result<(), AppError> {
    let mut registry =
        Registry::load(vault)?.ok_or_else(|| AppError::Other("Unknown remote device".into()))?;
    if registry.devices.remove(&id).is_none() {
        return Err(AppError::Other("Unknown remote device".into()));
    }
    registry.revoked.insert(id);
    registry.save(vault)?;
    if let Some(gate) = gate {
        if let Some(link) = gate
            .data
            .lock()
            .unwrap()
            .peers
            .remove(&id)
            .and_then(|link| link.upgrade())
        {
            link.stop.cancel();
        }
        gate.policy.revoke_device(id);
    }
    tracing::info!(device_id = %id, "Remote device revoked");
    Ok(())
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

fn local_error(code: Code) -> AppError {
    let message = match code {
        Code::PairingExpired => "The pairing invitation expired or is no longer pending",
        Code::PairingBusy => "A pairing request is already pending",
        _ => "Remote access is unavailable",
    };
    AppError::Other(message.into())
}

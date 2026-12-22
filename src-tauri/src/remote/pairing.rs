//! Desktop-owned invitation and device registry for a single enablement epoch.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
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
    audit::{Audit, Event, LocalResult},
    desktop::{Desktop, TerminalView},
    device_store::DeviceStore,
    pair_crypto::{encode, random, Key, Transcript},
    policy::Policy,
    wire::{Code, VERSION},
};
use crate::{error::AppError, vault::Vault};

pub(super) type VaultHandle = Arc<tokio::sync::Mutex<Option<Vault>>>;
const INVITE_TTL: Duration = Duration::from_secs(90);
const MAX_DEVICES: usize = 32;
const REGISTRY_KEY: &str = "nexterm.remote.devices.v1";

pub(super) struct Gate {
    data: Mutex<State>,
    pub(super) vault: VaultHandle,
    pub(super) store: Arc<dyn DeviceStore>,
    pub(super) epoch: Uuid,
    pub(super) desktop: Uuid,
    pub(super) stop: CancellationToken,
    pub(super) policy: Policy,
    pub(super) terminal_ui: Arc<Desktop>,
    pub(super) audit: Arc<Audit>,
    #[cfg(test)]
    pub(super) elapsed_for_test: std::sync::atomic::AtomicU64,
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
    pub(super) work_slots: Arc<tokio::sync::Semaphore>,
}

pub(super) struct Invite {
    pub(super) id: Uuid,
    desktop: Uuid,
    pub(super) expires: Instant,
    pub(super) seed: Key,
}

pub(super) struct Pending {
    pub(super) view: PairingView,
    desktop: Uuid,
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
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    revoked: BTreeSet<Uuid>,
    #[serde(
        rename = "settingsUnavailable",
        skip_serializing_if = "std::ops::Not::not"
    )]
    settings_unavailable: bool,
    #[serde(rename = "disablePending", skip_serializing_if = "std::ops::Not::not")]
    disable_pending: bool,
    #[serde(
        rename = "devicesUnavailable",
        skip_serializing_if = "std::ops::Not::not"
    )]
    devices_unavailable: bool,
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
    pub(super) fn decode(data: &[u8]) -> Result<Self, AppError> {
        serde_json::from_slice(data)
            .map_err(|_| AppError::Other("Invalid remote device registry".into()))
    }

    pub(super) fn load(store: &dyn DeviceStore) -> Result<Option<Self>, AppError> {
        store.read()?.map(|data| Self::decode(&data)).transpose()
    }

    fn save(&self, store: &dyn DeviceStore) -> Result<(), AppError> {
        let data = Zeroizing::new(serde_json::to_vec(self)?);
        store.write(&data)
    }

    pub(super) fn migrate(store: &dyn DeviceStore, vault: &mut Vault) -> Result<(), AppError> {
        let Some(data) = vault.get(REGISTRY_KEY)? else {
            return Ok(());
        };
        let legacy = Self::decode(data.as_bytes())?;
        match Self::load(store)? {
            None => legacy.save(store)?,
            Some(existing) if existing.desktop == legacy.desktop => {
                // An earlier attempt committed the destination. It may now
                // contain newer revocations, so never overwrite it with legacy data.
            }
            Some(_) => {
                return Err(AppError::Other(
                    "Conflicting remote device registries".into(),
                ))
            }
        }
        // Keep the vault source until the destination directory entry is durable.
        store.confirm_durable()?;
        vault.delete(REGISTRY_KEY)
    }

    pub(super) fn require_migrated(vault: &Vault) -> Result<(), AppError> {
        if vault.has(REGISTRY_KEY) {
            return Err(AppError::Other("Remote device migration is pending".into()));
        }
        Ok(())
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
        store: Arc<dyn DeviceStore>,
        policy: Policy,
        terminal_ui: Desktop,
        audit: Arc<Audit>,
    ) -> Self {
        Self {
            data: Mutex::default(),
            vault,
            store,
            epoch: Uuid::new_v4(),
            desktop: Uuid::new_v4(),
            stop: CancellationToken::new(),
            policy,
            terminal_ui: Arc::new(terminal_ui),
            audit,
            #[cfg(test)]
            elapsed_for_test: 0.into(),
        }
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
        !self.stop.is_cancelled()
    }

    pub(super) fn invalidate(&self) {
        let mut state = self.data.lock().unwrap();
        self.stop.cancel();
        let pending = state.pending.take();
        *state = State::default();
        if let Some(pending) = pending {
            self.audit.record(
                Event::Pairing,
                Some(pending.transcript.device),
                None,
                Code::Canceled,
            );
            self.terminal_ui.pairing_changed();
        }
    }

    pub(super) fn state(&self) -> Result<MutexGuard<'_, State>, Code> {
        let mut data = self.data.lock().unwrap();
        if !self.live() {
            return Err(Code::Unauthenticated);
        }
        if let Some(device) = data.expire(self.now()) {
            self.audit
                .record(Event::Pairing, Some(device), None, Code::PairingExpired);
            self.terminal_ui.pairing_changed();
        }
        Ok(data)
    }

    pub(super) fn invite(&self) -> Result<InvitationView, AppError> {
        let mut state = self.state().map_err(local_error)?;
        if state.pending.is_some() {
            return Err(local_error(Code::PairingBusy));
        }
        let desktop = Registry::load(self.store.as_ref())?.map_or(self.desktop, |r| r.desktop);
        let invite = Invite {
            id: Uuid::new_v4(),
            desktop,
            expires: self.now() + INVITE_TTL,
            seed: Key(random()),
        };
        let payload = Zeroizing::new(format!(
            "nexterm-pair:{VERSION}:{}:{}:{}",
            desktop,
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

    pub(super) fn decide(&self, id: Uuid, approve: bool) -> Result<(), AppError> {
        let mut state = self.state().map_err(local_error)?;
        if !approve && state.invite.as_ref().is_some_and(|i| i.id == id) {
            state.invite = None;
            self.audit
                .record(Event::Pairing, None, None, Code::Canceled);
            return Ok(());
        }
        let pending = state
            .pending
            .as_ref()
            .filter(|p| p.view.id == id)
            .ok_or_else(|| local_error(Code::PairingExpired))?;
        if !approve {
            let pending = state.pending.take().unwrap();
            self.audit.record(
                Event::Pairing,
                Some(pending.transcript.device),
                None,
                LocalResult::Denied,
            );
            let _ = pending.reply.send(Err(Code::PairingDenied));
            self.terminal_ui.pairing_changed();
            return Ok(());
        }
        let device = pending.transcript.device;
        let mut registry = Registry::load(self.store.as_ref())
            .inspect_err(|_| {
                self.audit
                    .record(Event::Pairing, Some(device), None, LocalResult::Failed);
            })?
            .unwrap_or_else(|| Registry {
                desktop: pending.desktop,
                devices: BTreeMap::new(),
                revoked: BTreeSet::new(),
            });
        if registry.desktop != pending.desktop || !Registry::can_enroll(Some(&registry), device) {
            self.audit
                .record(Event::Pairing, Some(device), None, Code::Unauthenticated);
            return Err(local_error(Code::Unauthenticated));
        }
        // Recheck after storage reads, just before committing one-use approval.
        if !self.live() || self.now() >= pending.expires || pending.reply.is_closed() {
            self.audit
                .record(Event::Pairing, Some(device), None, Code::PairingExpired);
            return Err(local_error(Code::PairingExpired));
        }
        let proof = pending
            .transcript
            .tag(&pending.key, b"nexterm-v1/pair/accept\0");
        registry.devices.insert(
            device,
            Device {
                name: pending.view.name.clone(),
                key: Key(pending.key.0),
            },
        );
        let saved = registry.save(self.store.as_ref());
        // Only resolve the one-use decision once persistence has reported its
        // result. A write failure still denies this attempt on the wire.
        let pending = state.pending.take().unwrap();
        self.terminal_ui.pairing_changed();
        if let Err(error) = saved {
            self.audit
                .record(Event::Pairing, Some(device), None, LocalResult::Failed);
            let _ = pending.reply.send(Err(Code::PairingDenied));
            return Err(error);
        }
        state.peers.insert(device, Arc::downgrade(&pending.link));
        self.audit
            .record(Event::Pairing, Some(device), None, LocalResult::Allowed);
        let _ = pending.reply.send(Ok(proof));
        Ok(())
    }
}

impl State {
    fn expire(&mut self, now: Instant) -> Option<Uuid> {
        if self
            .invite
            .as_ref()
            .is_some_and(|invite| now >= invite.expires)
        {
            self.invite = None;
        }
        let pending_expired = self
            .pending
            .as_ref()
            .is_some_and(|p| now >= p.expires || p.reply.is_closed());
        self.peers.retain(|_, link| link.strong_count() > 0);
        if pending_expired {
            self.pending.take().map(|p| p.transcript.device)
        } else {
            None
        }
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
            desktop: invite.desktop,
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
    registry: Result<Option<Registry>, AppError>,
    settings_unavailable: bool,
    disable_pending: bool,
    unlocked: bool,
) -> RemoteStatus {
    let state = gate.as_ref().and_then(|g| g.state().ok());
    let devices_unavailable = registry.is_err();
    let (devices, revoked) = registry
        .ok()
        .flatten()
        .map(|registry| {
            let devices = registry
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
                .collect();
            (devices, registry.revoked)
        })
        .unwrap_or_default();
    let live = gate.as_ref().filter(|g| g.live());
    RemoteStatus {
        devices_unavailable,
        settings_unavailable,
        disable_pending,
        revoked,
        terminals: live.map_or_else(Vec::new, |g| g.terminal_ui.terminals()),
        enabled: state.is_some(),
        unlocked,
        invite: state.as_ref().and_then(|s| s.invite.as_ref().map(|i| i.id)),
        pending: state.and_then(|s| s.pending.as_ref().map(|p| p.view.clone())),
        devices,
    }
}

pub(super) fn revoke(
    gate: Option<&Arc<Gate>>,
    store: &dyn DeviceStore,
    id: Uuid,
) -> Result<(), AppError> {
    // Serialize the registry update and cancellation with new challenges and proofs.
    let mut state = gate.map(|g| g.data.lock().unwrap());
    let mut registry =
        Registry::load(store)?.ok_or_else(|| AppError::Other("Unknown remote device".into()))?;
    if registry.devices.remove(&id).is_none() {
        return Err(AppError::Other("Unknown remote device".into()));
    }
    registry.revoked.insert(id);
    registry.save(store)?;
    if let (Some(gate), Some(state)) = (gate, state.as_mut()) {
        if let Some(link) = state.peers.remove(&id).and_then(|link| link.upgrade()) {
            link.stop.cancel();
        }
        gate.policy.revoke_device(id);
    }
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

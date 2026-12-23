//! Epoch-local aliases for authenticated devices. No local session IDs cross the socket.
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
};

use serde::Serialize;
use tokio::sync::MutexGuard;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    commands::connection::RemoteConnector,
    error::{AppError, DesktopReason},
    profile::{ConnectionProfile, Environment, UserCredential},
    state::{SessionHandle, SessionState, SharedSessions},
    vault::Vault,
};

use super::{pairing::Gate, profile_catalog::Catalog, terminal::Target, wire::Code};

pub(super) fn protected(environment: Option<Environment>) -> bool {
    !matches!(
        environment,
        Some(Environment::Development | Environment::Staging)
    )
}

pub(super) struct OpenError(pub(super) Code, pub(super) Option<DesktopReason>);

impl From<Code> for OpenError {
    fn from(code: Code) -> Self {
        Self(code, None)
    }
}

impl From<AppError> for OpenError {
    fn from(error: AppError) -> Self {
        match error {
            AppError::NeedsDesktop(reason) => Self(Code::NeedsDesktop, Some(reason)),
            AppError::KnownHostsPermissionDenied(_) => {
                Self(Code::NeedsDesktop, Some(DesktopReason::KnownHosts))
            }
            AppError::VaultLocked => Code::VaultLocked.into(),
            _ => Code::ConnectFailed.into(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionView {
    id: Uuid,
    profile_label: String,
    host: String,
    production: bool,
    protected: bool,
    sftp_read: bool,
    sftp_write: bool,
}

#[derive(Clone)]
pub(super) struct Share {
    pub(super) stop: CancellationToken,
    pub(super) session_stop: CancellationToken,
    pub(super) local: Uuid,
    id: Uuid,
    profile: Uuid,
    environment: Option<Environment>,
}

impl Share {
    pub(super) fn protected(&self) -> bool {
        protected(self.environment)
    }

    pub(super) fn live(&self) -> bool {
        !self.stop.is_cancelled() && !self.session_stop.is_cancelled()
    }
}

#[derive(Default)]
struct State {
    environments: BTreeMap<Uuid, Environment>,
    catalog: Catalog,
    shares: BTreeMap<(Uuid, Uuid), Share>, // (device, local session)
}

#[cfg(test)]
pub(super) struct SessionWaitProbe {
    pub(super) queued: tokio::sync::oneshot::Sender<()>,
    // The receiver closes when the observed lock future finishes or is dropped.
    pub(super) lifetime: tokio::sync::oneshot::Sender<()>,
}

pub(super) struct Policy {
    pub(super) sessions: SharedSessions,
    pub(super) work: crate::lifecycle::work::Work,
    pub(super) connector: Option<RemoteConnector>,
    state: Mutex<State>,
    #[cfg(test)]
    pub(super) open_session_wait: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    #[cfg(test)]
    pub(super) session_wait_probes: Mutex<BTreeMap<&'static str, SessionWaitProbe>>,
    #[cfg(test)]
    pub(super) fixture: Mutex<BTreeMap<Uuid, super::n3_tests::TestSsh>>,
    #[cfg(test)]
    pub(super) upload_fixture: Mutex<
        Option<(
            Uuid,
            tokio::sync::mpsc::UnboundedSender<tokio::io::DuplexStream>,
        )>,
    >,
}

impl Policy {
    pub(super) fn new(sessions: SharedSessions, profiles: &[ConnectionProfile]) -> Self {
        let policy = Self {
            sessions,
            work: Default::default(),
            connector: None,
            state: Mutex::default(),
            #[cfg(test)]
            open_session_wait: Mutex::default(),
            #[cfg(test)]
            session_wait_probes: Mutex::default(),
            #[cfg(test)]
            fixture: Mutex::default(),
            #[cfg(test)]
            upload_fixture: Mutex::default(),
        };
        policy.sync_profiles(profiles);
        policy
    }

    fn target(&self, session: &SessionHandle) -> Option<Target> {
        if session.state != SessionState::Connected || session.cancel_token.is_cancelled() {
            return None;
        }
        #[cfg(test)]
        if let Some(ssh) = self.fixture.lock().unwrap().get(&session.id) {
            return Some(Target::Fixture(ssh.clone()));
        }
        session.ssh_handle.clone().map(Target::Ssh)
    }

    pub(super) fn sync_profiles(&self, profiles: &[ConnectionProfile]) {
        let mut state = self.state.lock().unwrap();
        let environments = profiles
            .iter()
            .filter_map(|p| Some((p.id, p.environment?)))
            .collect::<BTreeMap<_, _>>();
        // Publish classifications and cancel stale requests in the same critical
        // section that issues aliases; a fresh alias never uses an old environment.
        Self::retain(&mut state.shares, |_, share| {
            environments.get(&share.profile).copied() == share.environment
        });
        state.environments = environments;
        state.catalog.sync(profiles);
    }

    pub(super) fn revoke_device(&self, device: Uuid) {
        let mut state = self.state.lock().unwrap();
        Self::retain(&mut state.shares, |(id, _), _| id != device);
        state.catalog.revoke(device);
    }

    fn retain(
        shares: &mut BTreeMap<(Uuid, Uuid), Share>,
        keep: impl Fn((Uuid, Uuid), &Share) -> bool,
    ) {
        shares.retain(|&key, share| {
            if share.live() && keep(key, share) {
                true
            } else {
                share.stop.cancel();
                false
            }
        });
    }

    pub(super) async fn list(
        &self,
        device: Uuid,
        stop: &CancellationToken,
    ) -> (Vec<SessionView>, Vec<Share>) {
        let sessions = self.sessions.lock();
        #[cfg(test)]
        let sessions = self.probe_session_wait("list", sessions);
        let sessions = sessions.await;
        let mut state = self.state.lock().unwrap();
        // A revoke that wins this lock must not be followed by new aliases from
        // an already-canceled link.
        if stop.is_cancelled() {
            return (Vec::new(), Vec::new());
        }
        Self::retain(&mut state.shares, |(_, id), _| {
            sessions.get(&id).is_some_and(|s| self.target(s).is_some())
        });
        sessions
            .values()
            .filter(|s| self.target(s).is_some())
            .map(|session| Self::project(&mut state, device, session))
            .unzip()
    }

    fn share(
        shares: &mut BTreeMap<(Uuid, Uuid), Share>,
        device: Uuid,
        session: &SessionHandle,
        environment: Option<Environment>,
    ) -> Share {
        shares
            .entry((device, session.id))
            .or_insert_with(|| Share {
                stop: CancellationToken::new(),
                session_stop: session.cancel_token.clone(),
                local: session.id,
                id: Uuid::new_v4(),
                profile: session.profile.id,
                environment,
            })
            .clone()
    }

    fn project(state: &mut State, device: Uuid, session: &SessionHandle) -> (SessionView, Share) {
        let environment = state.environments.get(&session.profile.id).copied();
        let share = Self::share(&mut state.shares, device, session, environment);
        (
            SessionView {
                id: share.id,
                profile_label: session_label(session),
                host: session.profile.host.chars().take(128).collect(),
                production: share.environment == Some(Environment::Production),
                protected: share.protected(),
                sftp_read: true,
                sftp_write: true,
            },
            share,
        )
    }

    fn matching<'a>(
        &'a self,
        sessions: &'a HashMap<Uuid, SessionHandle>,
        profile: &'a ConnectionProfile,
        user: &'a UserCredential,
    ) -> impl Iterator<Item = &'a SessionHandle> {
        sessions.values().filter(move |session| {
            session.profile.id == profile.id
                && session.user_id == user.id
                && session.profile.host == profile.host
                && session.profile.port == profile.port
                && session.username == user.username
                && self.target(session).is_some()
        })
    }

    pub(super) async fn profiles(
        &self,
        gate: &Gate,
        device: Uuid,
        stop: &CancellationToken,
        rid: &str,
        cursor: Option<Uuid>,
    ) -> Result<(Vec<u8>, Vec<Share>), Code> {
        // Read the vault flag without retaining the vault while the live
        // sessions snapshot waits for its lock.
        let locked = !gate
            .vault
            .lock()
            .await
            .as_ref()
            .is_some_and(Vault::is_unlocked);
        let sessions = self.sessions.lock();
        #[cfg(test)]
        let sessions = self.probe_session_wait("profiles", sessions);
        let sessions = sessions.await;
        let _authorized = gate.state()?;
        if stop.is_cancelled() {
            return Err(Code::Canceled);
        }
        let mut state = self.state.lock().unwrap();
        let State {
            catalog,
            shares,
            environments,
        } = &mut *state;
        Self::retain(shares, |(_, id), _| {
            sessions.get(&id).is_some_and(|s| self.target(s).is_some())
        });
        let mut fences = Vec::new();
        let bytes = catalog.page(device, rid, cursor, locked, |p, u| {
            let mut matching: Vec<_> = self.matching(&sessions, p, u).collect();
            matching.sort_unstable_by_key(|s| s.id);
            matching
                .into_iter()
                .take(8)
                .map(|s| {
                    let share = Self::share(shares, device, s, environments.get(&p.id).copied());
                    let id = share.id;
                    fences.push(share);
                    id
                })
                .collect()
        })?;
        Ok((bytes, fences))
    }

    pub(super) async fn open(
        gate: &Gate,
        device: Uuid,
        stop: &CancellationToken,
        alias: Uuid,
        deadline: tokio::time::Instant,
    ) -> Result<(SessionView, Share), OpenError> {
        let policy = &gate.policy;
        let conn_stop = CancellationToken::new();
        let cleanup = conn_stop.clone().drop_guard();
        let exit_stop = CancellationToken::new();
        let work = policy
            .work
            .write(Some(exit_stop.clone()))
            .map_err(|_| Code::Canceled)?;
        let (saved, user, epoch, secrets, connector) = {
            // Keep the saved profile fixed until capture, without making
            // contention on one inventory strand the other.
            let locks = async {
                let profiles = match &policy.connector {
                    Some(connector) => Some(connector.profiles.lock().await),
                    None => None,
                };
                let (sessions, vault) = policy.open_inventory(gate).await;
                (profiles, sessions, vault)
            };
            let (_profiles, sessions, vault) = tokio::select! {
                biased;
                _ = exit_stop.cancelled() => return Err(Code::Canceled.into()),
                locks = locks => locks,
            };
            let vault = vault
                .as_ref()
                .filter(|v| v.is_unlocked())
                .ok_or(Code::VaultLocked)?;
            let _authorized = gate.state()?;
            if stop.is_cancelled() {
                return Err(Code::Canceled.into());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Code::Timeout.into());
            }
            let mut state = policy.state.lock().unwrap();
            let (saved, user) = state.catalog.resolve(device, alias)?;
            if let Some(existing) = policy
                .matching(&sessions, &saved.profile, &user)
                .min_by_key(|s| s.id)
            {
                return Ok(Self::project(&mut state, device, existing));
            }
            let connector = policy.connector.as_ref().ok_or(Code::ConnectFailed)?;
            let epoch = connector.auto_lock.connection_epoch();
            let secrets = RemoteConnector::capture(vault, &saved.profile, &user);
            (saved, user, epoch, secrets, connector)
        };
        let key = (saved.profile.id, user.id);
        let mut desktop = connector.desktop_attempts.subscribe();
        let establish = async {
            let mut prepared = Some(
                connector
                    .prepare(&saved.profile, &user, secrets, conn_stop.clone())
                    .await?,
            );
            loop {
                {
                    // These locks serialize publication with vault lock, profile
                    // sync, link revocation, desktop registration and native exit.
                    let profiles = connector.profiles.lock().await;
                    let (mut sessions, vault) = policy.open_inventory(gate).await;
                    let _authorized = gate.state()?;
                    if stop.is_cancelled() {
                        return Err(Code::Canceled.into());
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(Code::Timeout.into());
                    }
                    if epoch.is_cancelled() || !vault.as_ref().is_some_and(Vault::is_unlocked) {
                        return Err(Code::VaultLocked.into());
                    }
                    let mut state = policy.state.lock().unwrap();
                    if saved.stop.is_cancelled() {
                        return Err(Code::ProfileGone.into());
                    }
                    if let Some(existing) = policy
                        .matching(&sessions, &saved.profile, &user)
                        .min_by_key(|s| s.id)
                    {
                        return Ok(Self::project(&mut state, device, existing));
                    }
                    let desktop_active = desktop.borrow_and_update();
                    if !desktop_active.contains_key(&key) {
                        let _publication = work.publish().map_err(|_| Code::Canceled)?;
                        let mut ready = prepared.take().expect("authenticated attempt");
                        if !ready.live() {
                            return Err(Code::ConnectFailed.into());
                        }
                        let id = ready.handle.id;
                        let reply = Self::project(&mut state, device, &ready.handle);
                        connector.publish(&mut sessions, ready);
                        cleanup.disarm();
                        drop(desktop_active);
                        drop(state);
                        drop(_authorized);
                        drop(sessions);
                        drop(vault);
                        drop(profiles);
                        (connector.notify)(id, true);
                        return Ok(reply);
                    }
                }
                // A desktop attempt can prompt; don't take over its SSH handle,
                // delay the desktop, or register a duplicate while it is running.
                let _ = desktop.changed().await;
            }
        };
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err(Code::Canceled.into()),
            _ = exit_stop.cancelled() => Err(Code::Canceled.into()),
            _ = epoch.cancelled() => Err(Code::VaultLocked.into()),
            _ = saved.stop.cancelled() => Err(Code::ProfileGone.into()),
            result = establish => result,
        }
    }

    async fn open_inventory<'a>(
        &'a self,
        gate: &'a Gate,
    ) -> (
        MutexGuard<'a, HashMap<Uuid, SessionHandle>>,
        MutexGuard<'a, Option<Vault>>,
    ) {
        loop {
            let sessions = self.sessions.lock();
            #[cfg(test)]
            let sessions = self.observe_open_session_wait(sessions);
            let sessions = sessions.await;
            if let Ok(vault) = gate.vault.try_lock() {
                return (sessions, vault);
            }
            // Capture and publication need both guards, but never park on one
            // while holding the other. Join the vault's wait queue before retrying.
            drop(sessions);
            drop(gate.vault.lock().await);
        }
    }

    #[cfg(test)]
    async fn observe_open_session_wait<F: std::future::Future>(&self, lock: F) -> F::Output {
        tokio::pin!(lock);
        std::future::poll_fn(|cx| {
            let result = lock.as_mut().poll(cx);
            if result.is_pending() {
                if let Some(notify) = self.open_session_wait.lock().unwrap().take() {
                    let _ = notify.send(());
                }
            }
            result
        })
        .await
    }

    #[cfg(test)]
    async fn probe_session_wait<F: std::future::Future>(
        &self,
        caller: &'static str,
        lock: F,
    ) -> F::Output {
        tokio::pin!(lock);
        let mut lifetime = None;
        std::future::poll_fn(|cx| {
            let result = lock.as_mut().poll(cx);
            if result.is_pending() && lifetime.is_none() {
                if let Some(probe) = self.session_wait_probes.lock().unwrap().remove(caller) {
                    lifetime = Some(probe.lifetime);
                    let _ = probe.queued.send(());
                }
            }
            result
        })
        .await
    }

    pub(super) async fn resolve(
        &self,
        device: Uuid,
        alias: Uuid,
    ) -> Result<(Share, Target, String), Code> {
        let sessions = self.sessions.lock();
        #[cfg(test)]
        let sessions = self.probe_session_wait("resolve", sessions);
        let sessions = sessions.await;
        let share = self
            .state
            .lock()
            .unwrap()
            .shares
            .range((device, Uuid::nil())..=(device, Uuid::max()))
            .find_map(|(_, share)| (share.id == alias).then(|| share.clone()))
            .ok_or(Code::Forbidden)?;
        let session = sessions
            .get(&share.local)
            .filter(|_| share.live())
            .ok_or(Code::SessionGone)?;
        let target = self.target(session).ok_or(Code::SessionGone)?;
        Ok((share, target, session_label(session)))
    }
}

fn session_label(session: &SessionHandle) -> String {
    session.profile.name.chars().take(128).collect()
}

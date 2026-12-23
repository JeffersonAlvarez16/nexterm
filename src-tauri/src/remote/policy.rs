//! Epoch-local aliases for authenticated devices. No local session IDs cross the socket.
use std::{collections::BTreeMap, sync::Mutex};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    profile::{ConnectionProfile, Environment},
    state::{SessionHandle, SessionState, SharedSessions},
};

use super::{terminal::Target, wire::Code};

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
        !matches!(
            self.environment,
            Some(Environment::Development | Environment::Staging)
        )
    }

    pub(super) fn live(&self) -> bool {
        !self.stop.is_cancelled() && !self.session_stop.is_cancelled()
    }
}

#[derive(Default)]
struct State {
    environments: BTreeMap<Uuid, Environment>,
    shares: BTreeMap<(Uuid, Uuid), Share>, // (device, local session)
}

pub(super) struct Policy {
    pub(super) sessions: SharedSessions,
    pub(super) work: crate::lifecycle::work::Work,
    state: Mutex<State>,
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
            state: Mutex::default(),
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
    }

    pub(super) fn revoke_device(&self, device: Uuid) {
        Self::retain(&mut self.state.lock().unwrap().shares, |(id, _), _| {
            id != device
        });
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
        let sessions = self.sessions.lock().await;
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
            .map(|session| {
                let local = session.id;
                let profile = session.profile.id;
                let environment = state.environments.get(&profile).copied();
                let share = state
                    .shares
                    .entry((device, local))
                    .or_insert_with(|| Share {
                        stop: CancellationToken::new(),
                        session_stop: session.cancel_token.clone(),
                        local,
                        id: Uuid::new_v4(),
                        profile,
                        environment,
                    });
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
                    share.clone(),
                )
            })
            .unzip()
    }

    pub(super) async fn resolve(
        &self,
        device: Uuid,
        alias: Uuid,
    ) -> Result<(Share, Target, String), Code> {
        let sessions = self.sessions.lock().await;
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

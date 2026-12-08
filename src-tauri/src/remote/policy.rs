//! Epoch-local, explicitly approved device/session grants. Only aliases cross the socket.
use std::{collections::BTreeMap, sync::Mutex};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    profile::{ConnectionProfile, Environment},
    state::{SessionHandle, SessionState, SharedSessions},
};

use super::{terminal::Target, wire::Code};

const MAX_SHARES_PER_DEVICE: usize = 32;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionView {
    id: Uuid,
    profile_label: String,
    host: String,
    production: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sftp_read: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sftp_write: bool,
}

#[derive(Serialize)]
pub(super) struct LocalShare {
    device: Uuid,
    session: Uuid,
    terminal: bool,
    sftp: bool,
    #[serde(rename = "sftpWrite", skip_serializing_if = "std::ops::Not::not")]
    sftp_write: bool,
}

#[derive(Clone)]
pub(super) struct Share {
    pub(super) stop: CancellationToken,
    pub(super) session_stop: CancellationToken,
    profile: Uuid,
    environment: Option<Environment>,
    pub(super) local: Uuid,
    device: Uuid,
    pub(super) terminal: bool,
    pub(super) sftp: bool,
    pub(super) sftp_write: bool,
}

impl Share {
    pub(super) fn requires_approval(&self) -> bool {
        !matches!(
            self.environment,
            Some(Environment::Development | Environment::Staging)
        )
    }

    pub(super) fn live(&self) -> bool {
        !self.stop.is_cancelled() && !self.session_stop.is_cancelled()
    }
}

pub(super) struct Policy {
    pub(super) sessions: SharedSessions,
    shares: Mutex<BTreeMap<Uuid, Share>>,
    #[cfg(test)]
    pub(super) fixture: Mutex<Option<(Uuid, super::n3_tests::TestSsh)>>,
    #[cfg(test)]
    pub(super) upload_fixture: Mutex<
        Option<(
            Uuid,
            tokio::sync::mpsc::UnboundedSender<tokio::io::DuplexStream>,
        )>,
    >,
}

impl Policy {
    pub(super) fn new(sessions: SharedSessions) -> Self {
        Self {
            sessions,
            shares: Mutex::default(),
            #[cfg(test)]
            fixture: Mutex::default(),
            #[cfg(test)]
            upload_fixture: Mutex::default(),
        }
    }

    fn target(&self, session: &SessionHandle) -> Option<Target> {
        if session.state != SessionState::Connected || session.cancel_token.is_cancelled() {
            return None;
        }
        #[cfg(test)]
        if let Some((_, ssh)) = self
            .fixture
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(id, _)| *id == session.id)
        {
            return Some(Target::Fixture(ssh.clone()));
        }
        session.ssh_handle.clone().map(Target::Ssh)
    }

    pub(super) async fn set(
        &self,
        profiles: &[ConnectionProfile],
        device: Uuid,
        local: Uuid,
        grant: Option<(bool, bool, bool)>,
    ) -> Result<(), Code> {
        let sessions = self.sessions.lock().await;
        let mut shares = self.shares.lock().unwrap();
        shares.retain(|_, s| s.live());
        let old = shares
            .iter()
            .find_map(|(&alias, s)| (s.device == device && s.local == local).then_some(alias));
        if let Some((terminal, sftp, sftp_write)) = grant {
            let session = sessions
                .get(&local)
                .filter(|s| self.target(s).is_some())
                .ok_or(Code::SessionGone)?;
            let profile = profiles.iter().find(|p| p.id == session.profile.id);
            if old.is_none()
                && shares.values().filter(|s| s.device == device).count() >= MAX_SHARES_PER_DEVICE
            {
                return Err(Code::Backpressure);
            }
            if let Some(old) = old {
                shares.remove(&old).unwrap().stop.cancel();
            }
            shares.insert(
                Uuid::new_v4(),
                Share {
                    stop: CancellationToken::new(),
                    session_stop: session.cancel_token.clone(),
                    profile: session.profile.id,
                    environment: profile.and_then(|p| p.environment),
                    local,
                    device,
                    terminal,
                    sftp,
                    sftp_write,
                },
            );
        } else if let Some(old) = old {
            shares.remove(&old).unwrap().stop.cancel();
        }
        Ok(())
    }

    pub(super) fn sync_profiles(&self, profiles: &[ConnectionProfile]) {
        self.retain(|share| {
            profiles
                .iter()
                .find(|p| p.id == share.profile)
                .is_some_and(|p| p.environment == share.environment)
        });
    }

    pub(super) fn revoke_device(&self, device: Uuid) {
        self.retain(|share| share.device != device);
    }

    fn retain(&self, retain: impl Fn(&Share) -> bool) {
        self.shares.lock().unwrap().retain(|_, share| {
            if share.live() && retain(share) {
                true
            } else {
                share.stop.cancel();
                false
            }
        });
    }

    pub(super) fn local(&self) -> Vec<LocalShare> {
        self.shares
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.live())
            .map(|s| LocalShare {
                device: s.device,
                session: s.local,
                terminal: s.terminal,
                sftp: s.sftp,
                sftp_write: s.sftp_write,
            })
            .collect()
    }

    pub(super) async fn list(&self, device: Uuid) -> (Vec<SessionView>, Vec<Share>) {
        let sessions = self.sessions.lock().await;
        let shares = self.shares.lock().unwrap();
        shares
            .iter()
            .filter_map(|(&id, share)| {
                let session = sessions
                    .get(&share.local)
                    .filter(|s| self.target(s).is_some())?;
                (share.device == device && share.live()).then(|| {
                    (
                        SessionView {
                            id,
                            profile_label: session_label(session),
                            host: session.profile.host.chars().take(128).collect(),
                            production: share.environment == Some(Environment::Production),
                            sftp_read: share.sftp,
                            sftp_write: share.sftp_write,
                        },
                        share.clone(),
                    )
                })
            })
            .unzip()
    }

    pub(super) async fn resolve(
        &self,
        device: Uuid,
        alias: Uuid,
        can_use: impl Fn(&Share) -> bool,
    ) -> Result<(Share, Target, String), Code> {
        let sessions = self.sessions.lock().await;
        let share = self
            .shares
            .lock()
            .unwrap()
            .get(&alias)
            .filter(|s| s.device == device && can_use(s))
            .cloned()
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

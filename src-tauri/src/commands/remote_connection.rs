//! Non-interactive entry to the same credential, SSH and session lifecycle code
//! as the desktop connect command. A phone cannot supply connection inputs.
use super::{capture_credentials, credential_kinds, publish_session};
use crate::{
    archive::store::Store,
    error::{AppError, DesktopReason},
    profile::{AuthMethodConfig, ConnectionProfile, UserCredential},
    ssh::session::{self, StoredAuthSecret, Transport},
    state::{AppState, AutoLockState, SessionHandle, SessionId, SharedSessions},
    vault::Vault,
};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) type Target = (Uuid, Uuid);

#[derive(Clone, Default)]
pub(crate) struct DesktopAttempts(watch::Sender<HashMap<Target, usize>>);

impl DesktopAttempts {
    pub(crate) fn begin(&self, key: Target) -> DesktopAttempt {
        self.0
            .send_modify(|attempts| *attempts.entry(key).or_default() += 1);
        DesktopAttempt(self.clone(), key)
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<HashMap<Target, usize>> {
        self.0.subscribe()
    }
}

pub(crate) struct DesktopAttempt(DesktopAttempts, Target);

impl Drop for DesktopAttempt {
    fn drop(&mut self) {
        self.0 .0.send_modify(|attempts| {
            let count = attempts
                .get_mut(&self.1)
                .expect("active desktop connection");
            *count -= 1;
            if *count == 0 {
                attempts.remove(&self.1);
            }
        });
    }
}

#[derive(Clone)]
pub(crate) struct RemoteConnector {
    sessions: SharedSessions,
    archives: Store,
    pub(crate) desktop_attempts: DesktopAttempts,
    pub(crate) auto_lock: Arc<AutoLockState>,
    pub(crate) profiles: Arc<tokio::sync::Mutex<Vec<ConnectionProfile>>>,
    pub(crate) notify: Arc<dyn Fn(SessionId, bool) + Send + Sync>,
    #[cfg(test)]
    pub(crate) known_hosts: std::path::PathBuf,
}

pub(crate) struct Prepared {
    pub(crate) handle: SessionHandle,
    disconnect_rx: oneshot::Receiver<String>,
}

impl Prepared {
    pub(crate) fn live(&mut self) -> bool {
        matches!(
            self.disconnect_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        )
    }
}

impl RemoteConnector {
    pub(crate) fn new(
        state: &AppState,
        notify: impl Fn(SessionId, bool) + Send + Sync + 'static,
    ) -> Self {
        Self {
            sessions: state.sessions.clone(),
            archives: state.archives.clone(),
            desktop_attempts: state.desktop_attempts.clone(),
            auto_lock: state.auto_lock.clone(),
            profiles: state.profiles.clone(),
            notify: Arc::new(notify),
            #[cfg(test)]
            known_hosts: Default::default(),
        }
    }

    pub(crate) fn capture(
        vault: &Vault,
        profile: &ConnectionProfile,
        user: &UserCredential,
    ) -> (StoredAuthSecret, StoredAuthSecret) {
        capture_credentials(
            credential_kinds(profile, user, false, false),
            profile.id,
            user.id,
            |id, user, kind| {
                crate::commands::vault::get_credential_from_vault(vault, id, user, kind)
            },
        )
    }

    pub(crate) async fn prepare(
        &self,
        profile: &ConnectionProfile,
        user: &UserCredential,
        secrets: (StoredAuthSecret, StoredAuthSecret),
        stop: CancellationToken,
    ) -> Result<Prepared, AppError> {
        // An external SSH agent can require confirmation, PIN entry or a touch.
        // Its runtime identities are not stored credentials for phone opens.
        if matches!(user.auth_method, AuthMethodConfig::Agent { .. }) {
            return Err(AppError::NeedsDesktop(DesktopReason::Credentials));
        }
        let transport = Transport::Headless {
            stop,
            #[cfg(test)]
            known_hosts: self.known_hosts.clone(),
        };
        let (user_secret, jump_secret) = secrets;
        let bastion = if let Some(jump) = &profile.jump_host {
            let (handle, _) =
                session::authenticate_bastion_on(jump, None, jump_secret, &transport).await?;
            Some(session::prepare_bastion_channel(handle, jump, &profile.host, profile.port).await?)
        } else {
            None
        };
        let (_, handshake, channels) = session::prepare_connection(profile);
        let mut handle = session::do_handshake_on(handshake, profile, bastion, &transport).await?;
        handle.user_id = user.id;
        handle.username.clone_from(&user.username);
        let auth = session::resolve_auth_method(user, None, user_secret)?
            .ok_or(AppError::NeedsDesktop(DesktopReason::Credentials))?;
        session::authenticate(&mut handle, auth, &user.username, None).await?;
        if handle
            .ssh_handle
            .as_ref()
            .expect("authenticated SSH handle")
            .read()
            .await
            .is_closed()
        {
            return Err(AppError::NotConnected);
        }
        Ok(Prepared {
            handle,
            disconnect_rx: channels.disconnect_rx,
        })
    }

    pub(crate) fn publish(
        &self,
        sessions: &mut HashMap<SessionId, SessionHandle>,
        prepared: Prepared,
    ) {
        let notify = self.notify.clone();
        publish_session(
            sessions,
            self.sessions.clone(),
            self.archives.clone(),
            prepared.handle,
            prepared.disconnect_rx,
            move |id| notify(id, false),
            false,
        );
    }
}

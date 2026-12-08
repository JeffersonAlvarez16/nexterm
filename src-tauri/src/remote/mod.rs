use std::{
    fs::{self, Metadata},
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
    sync::Mutex,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{error::AppError, profile::ConnectionProfile, state::SharedSessions, vault::Vault};

mod auth_peer;
mod desktop;
mod endpoint;
mod flow;
mod pair_crypto;
mod pairing;
mod policy;
mod protocol;
mod sftp;
mod suspend;
mod terminal;
mod upload;
mod wire;
use endpoint::{check_parent, check_peer, owned_socket, socket_path, uid, CONNECT_TIMEOUT};
use pairing::{Gate, Registry, VaultHandle};
pub(crate) use pairing::{InvitationView, RemoteStatus};

const MAX_PEERS: usize = 32;

#[derive(Default)]
pub(crate) struct RemoteAccess(Mutex<Option<Listener>>);

impl RemoteAccess {
    #[cfg(test)]
    async fn enable(
        &self,
        data: &Path,
        vault: VaultHandle,
        sessions: SharedSessions,
    ) -> Result<(), AppError> {
        self.enable_with_notifications(data, vault, sessions, || {})
            .await
    }

    pub(crate) async fn enable_with_notifications(
        &self,
        data: &Path,
        vault: VaultHandle,
        sessions: SharedSessions,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), AppError> {
        // Lock order: shared vault, listener slot, then a short gate-state lock.
        let guard = vault.lock().await;
        let unlocked = unlocked(guard.as_ref())?;
        let mut active = self.0.lock().await;
        if active.as_ref().is_some_and(|listener| listener.gate.live()) {
            return Ok(());
        }
        stop_listener(active.take()).await;
        let desktop = Registry::load(unlocked)?.map_or_else(Uuid::new_v4, |state| state.desktop);
        let gate = Arc::new(Gate::new(
            vault.clone(),
            desktop,
            sessions,
            desktop::Desktop::new(changed),
        )?);
        let path = socket_path(data)?;
        let parent = path.parent().expect("socket has a parent");
        check_parent(parent, true)?;

        // The desktop single-instance lock plus this state lock serialize bind and cleanup.
        match owned_socket(&path) {
            Ok(meta) => match timeout(CONNECT_TIMEOUT, UnixStream::connect(&path)).await {
                Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionRefused => {
                    unlink_socket(&path, &meta)?
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "Remote control socket may still be in use",
                    )
                    .into())
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }

        let listener = UnixListener::bind(&path)?;
        let file = SocketFile {
            identity: owned_socket(&path)?,
            path,
        };
        fs::set_permissions(&file.path, fs::Permissions::from_mode(0o600))?;
        save_setting(parent_for(&file.path), true)?;

        let file = Arc::new(StdMutex::new(Some(file)));
        let task = tokio::spawn(serve(listener, gate.clone(), file.clone()));
        *active = Some(Listener { gate, task, file });
        Ok(())
    }

    async fn gate(&self) -> Option<Arc<Gate>> {
        self.0.lock().await.as_ref().map(|l| l.gate.clone())
    }

    pub(crate) async fn status(&self, vault: &VaultHandle) -> Result<RemoteStatus, AppError> {
        let vault = vault.lock().await;
        pairing::status(self.gate().await, unlocked(vault.as_ref()).ok())
    }

    pub(crate) async fn invite(&self, vault: &VaultHandle) -> Result<InvitationView, AppError> {
        let vault = vault.lock().await;
        unlocked(vault.as_ref())?;
        self.gate().await.ok_or_else(inactive)?.invite()
    }

    pub(crate) async fn decide(
        &self,
        vault: &VaultHandle,
        id: Uuid,
        code: Option<&str>,
        name: Option<&str>,
    ) -> Result<(), AppError> {
        let mut vault = vault.lock().await;
        unlocked(vault.as_ref())?;
        self.gate()
            .await
            .ok_or_else(inactive)?
            .decide(vault.as_mut().unwrap(), id, code, name)
    }

    pub(crate) async fn decide_terminal(
        &self,
        vault: &VaultHandle,
        id: Uuid,
        approve: bool,
    ) -> Result<(), AppError> {
        let vault = vault.lock().await;
        unlocked(vault.as_ref())?;
        self.live_gate().await?.terminal_ui.decide(id, approve)
    }

    pub(crate) async fn close_terminal(&self, id: Uuid) -> Result<(), AppError> {
        self.live_gate().await?.terminal_ui.close(id)
    }

    async fn live_gate(&self) -> Result<Arc<Gate>, AppError> {
        self.gate().await.filter(|g| g.live()).ok_or_else(inactive)
    }

    pub(crate) async fn revoke(&self, vault: &VaultHandle, id: Uuid) -> Result<(), AppError> {
        let mut vault = vault.lock().await;
        unlocked(vault.as_ref())?;
        pairing::revoke(self.gate().await, vault.as_mut().unwrap(), id)
    }

    pub(crate) async fn share_session(
        &self,
        vault: &VaultHandle,
        profiles: &[ConnectionProfile],
        device: Uuid,
        session: Uuid,
        grant: Option<(bool, bool, bool)>,
    ) -> Result<(), AppError> {
        let vault = vault.lock().await;
        let gate = self.live_gate().await?;
        let registry = Registry::load(unlocked(vault.as_ref())?)?
            .filter(|r| r.key(device).is_some())
            .ok_or_else(|| AppError::Other("Unknown remote device".into()))?;
        drop(registry);
        gate.policy
            .set(profiles, device, session, grant)
            .await
            .map_err(|_| AppError::Other("Cannot change remote session share".into()))
    }

    pub(crate) async fn sync_profiles(&self, profiles: &[ConnectionProfile]) {
        if let Some(gate) = self.gate().await {
            gate.policy.sync_profiles(profiles);
        }
    }

    pub(crate) async fn disable(&self, data: &Path) -> io::Result<()> {
        let mut active = self.0.lock().await;
        // Disable even when the filesystem can no longer persist the preference.
        stop_listener(active.take()).await;
        let path = socket_path(data)?;
        let parent = parent_for(&path);
        check_parent(parent, true)?;
        save_setting(parent, false)
    }

    pub(crate) async fn shutdown(&self) {
        let mut active = self.0.lock().await;
        stop_listener(active.take()).await;
    }
}

fn unlocked(vault: Option<&Vault>) -> Result<&Vault, AppError> {
    vault
        .filter(|v| v.is_unlocked())
        .ok_or(AppError::VaultLocked)
}

fn inactive() -> AppError {
    AppError::Other("Remote access is not enabled".into())
}

fn parent_for(path: &Path) -> &Path {
    path.parent().expect("socket has a parent")
}

fn save_setting(parent: &Path, enabled: bool) -> io::Result<()> {
    // secure_write stages to .tmp; don't let an existing symlink or hard link
    // redirect that write, even in the private directory.
    for name in ["settings.json", "settings.json.tmp"] {
        match fs::symlink_metadata(parent.join(name)) {
            Ok(meta) if meta.is_file() && meta.uid() == uid() && meta.nlink() == 1 => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Unsafe remote access settings file",
                ))
            }
        }
    }
    crate::fs_secure::secure_write(
        &parent.join("settings.json"),
        if enabled {
            br#"{"enabled":true}"#
        } else {
            br#"{"enabled":false}"#
        },
    )
}

struct SocketFile {
    path: PathBuf,
    identity: Metadata,
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        if let Err(error) = unlink_socket(&self.path, &self.identity) {
            tracing::warn!(kind = ?error.kind(), "Could not remove remote control socket");
        }
    }
}

fn unlink_socket(path: &Path, identity: &Metadata) -> io::Result<()> {
    let current = match owned_socket(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    if (current.dev(), current.ino()) != (identity.dev(), identity.ino()) {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "Remote control socket was replaced",
        ));
    }
    fs::remove_file(path)
}

type SocketLease = Arc<StdMutex<Option<SocketFile>>>;

struct Listener {
    gate: Arc<Gate>,
    task: JoinHandle<()>,
    file: SocketLease,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.gate.invalidate();
        self.file.lock().unwrap().take();
    }
}

async fn stop_listener(listener: Option<Listener>) {
    if let Some(mut listener) = listener {
        listener.gate.invalidate();
        let _ = (&mut listener.task).await;
    }
}

async fn serve(listener: UnixListener, gate: Arc<Gate>, file: SocketLease) {
    let mut peers = JoinSet::new();
    let own_uid = uid();
    let mut sweep = tokio::time::interval(Duration::from_millis(250));
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = gate.stop.cancelled() => break,
            _ = sweep.tick() => { if gate.state().is_err() { break; } }
            _ = peers.join_next(), if !peers.is_empty() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) if gate.live() && check_peer(&stream, own_uid).is_ok() && peers.len() < MAX_PEERS => {
                    peers.spawn(protocol::run_remote(stream, auth_peer::Peer::new(gate.clone())));
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(kind = ?error.kind(), "Remote control accept failed");
                    tokio::select! {
                        _ = gate.stop.cancelled() => break,
                        _ = sleep(Duration::from_millis(100)) => {}
                    }
                }
            }
        }
    }
    gate.invalidate();
    drop(listener);
    peers.shutdown().await;
    file.lock().unwrap().take();
}

#[cfg(test)]
mod n3_tests;
#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod tests;

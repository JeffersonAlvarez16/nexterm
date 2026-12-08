use std::{
    fs::{self, Metadata},
    io::{self, Read},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex as StdMutex, OnceLock},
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
mod device_store;
mod endpoint;
mod flow;
mod pair_crypto;
mod pairing;
mod policy;
mod protocol;
mod sftp;
mod terminal;
mod upload;
mod wire;
use device_store::DeviceStore;
use endpoint::{check_parent, check_peer, owned_socket, socket_path, uid, CONNECT_TIMEOUT};
use pairing::{Gate, Registry, VaultHandle};
pub(crate) use pairing::{InvitationView, RemoteStatus};

const MAX_PEERS: usize = 32;
pub(crate) const EXPERIMENTAL_AVAILABLE: bool = cfg!(all(debug_assertions, target_os = "macos"));

#[cfg_attr(not(test), derive(Default))]
pub(crate) struct RemoteAccess {
    active: Mutex<Option<Listener>>,
    store: OnceLock<Arc<dyn DeviceStore>>,
}

#[cfg(test)]
impl Default for RemoteAccess {
    fn default() -> Self {
        Self::with_store(Arc::new(device_store::MemoryStore::default()))
    }
}

impl RemoteAccess {
    #[cfg(test)]
    fn with_store(store: Arc<dyn DeviceStore>) -> Self {
        Self {
            active: Mutex::default(),
            store: OnceLock::from(store),
        }
    }

    #[cfg(all(target_os = "macos", not(test)))]
    pub(crate) fn configure_store(&self, data: &Path) {
        self.store.get_or_init(|| {
            Arc::new(device_store::FileStore::new(
                data,
                Arc::new(device_store::LegacyKeychain),
            ))
        });
    }

    fn store(&self) -> &Arc<dyn DeviceStore> {
        static UNAVAILABLE: LazyLock<Arc<dyn DeviceStore>> =
            LazyLock::new(|| Arc::new(device_store::UnavailableStore));
        self.store.get().unwrap_or(&UNAVAILABLE)
    }

    pub(crate) async fn restore_with_notifications(
        &self,
        data: &Path,
        vault: VaultHandle,
        sessions: SharedSessions,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), AppError> {
        let mut active = self.active.lock().await;
        self.store().prepare();
        if load_setting(&data.join("remote"))? {
            self.start(&mut active, data, vault, sessions, changed, false)
                .await?;
        }
        Ok(())
    }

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
        // Lock order: shared vault, listener slot, then gate state.
        let guard = vault.lock().await;
        unlocked(guard.as_ref())?;
        let mut active = self.active.lock().await;
        self.start(&mut active, data, vault.clone(), sessions, changed, true)
            .await
    }

    async fn start(
        &self,
        active: &mut Option<Listener>,
        data: &Path,
        vault: VaultHandle,
        sessions: SharedSessions,
        changed: impl Fn() + Send + Sync + 'static,
        persist: bool,
    ) -> Result<(), AppError> {
        if active.as_ref().is_some_and(|listener| listener.gate.live()) {
            return Ok(());
        }
        stop_listener(active.take()).await;
        let gate = Arc::new(Gate::new(
            vault,
            self.store().clone(),
            sessions,
            desktop::Desktop::new(changed),
        ));
        let path = socket_path(data)?;
        let parent = parent_for(&path);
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
        if persist {
            save_setting(parent_for(&file.path), true)?;
        }

        let file = Arc::new(StdMutex::new(Some(file)));
        let task = tokio::spawn(serve(listener, gate.clone(), file.clone()));
        *active = Some(Listener { gate, task, file });
        Ok(())
    }

    async fn gate(&self) -> Option<Arc<Gate>> {
        self.active.lock().await.as_ref().map(|l| l.gate.clone())
    }

    pub(crate) async fn status(&self, vault: &VaultHandle) -> RemoteStatus {
        let vault = vault.lock().await;
        let active = self.active.lock().await;
        pairing::status(
            active.as_ref().map(|l| l.gate.clone()),
            self.store().as_ref(),
            unlocked(vault.as_ref()).is_ok(),
        )
    }

    pub(crate) async fn migrate(&self, vault: &mut Vault) -> Result<(), AppError> {
        if !cfg!(any(target_os = "macos", test)) {
            return Ok(());
        }
        // Called with the shared vault held. Serialize migration with reset
        // and revocation, including when there is no listener.
        let active = self.active.lock().await;
        let _state = active.as_ref().and_then(|l| l.gate.state().ok());
        Registry::migrate(self.store().as_ref(), vault)
    }

    pub(crate) async fn invite(&self, vault: &VaultHandle) -> Result<InvitationView, AppError> {
        let vault = vault.lock().await;
        Registry::require_migrated(unlocked(vault.as_ref())?)?;
        self.gate().await.ok_or_else(inactive)?.invite()
    }

    pub(crate) async fn decide(
        &self,
        vault: &VaultHandle,
        id: Uuid,
        code: Option<&str>,
        name: Option<&str>,
    ) -> Result<(), AppError> {
        let vault = vault.lock().await;
        Registry::require_migrated(unlocked(vault.as_ref())?)?;
        self.gate()
            .await
            .ok_or_else(inactive)?
            .decide(id, code, name)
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

    pub(crate) async fn revoke(&self, id: Uuid) -> Result<(), AppError> {
        let active = self.active.lock().await;
        pairing::revoke(active.as_ref().map(|l| &l.gate), self.store().as_ref(), id)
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
        unlocked(vault.as_ref())?;
        let active = self.active.lock().await;
        let gate = active
            .as_ref()
            .map(|l| &l.gate)
            .filter(|g| g.live())
            .ok_or_else(inactive)?;
        let registry = Registry::load(self.store().as_ref())?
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
        let mut active = self.active.lock().await;
        // Disable even when the filesystem can no longer persist the preference.
        stop_listener(active.take()).await;
        let parent = data.join("remote");
        check_parent(&parent, true)?;
        save_setting(&parent, false)
    }

    pub(crate) async fn reset(&self, data: &Path) -> Result<(), AppError> {
        let mut active = self.active.lock().await;
        stop_listener(active.take()).await;
        if !cfg!(any(target_os = "macos", test)) {
            return Ok(());
        }
        let parent = data.join("remote");
        let settings = match fs::symlink_metadata(&parent) {
            Ok(_) => check_parent(&parent, false).and_then(|_| save_setting(&parent, false)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
        // Try both even on a settings failure: neither should prevent revoking credentials.
        let cleared = self.store().clear();
        settings?;
        cleared
    }

    pub(crate) async fn shutdown(&self) {
        let mut active = self.active.lock().await;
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

fn checked_setting(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.uid() == uid() && meta.nlink() == 1 => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe remote access settings file",
        )),
    }
}

fn load_setting(parent: &Path) -> io::Result<bool> {
    match check_parent(parent, false) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        result => result?,
    }
    let path = parent.join("settings.json");
    if !checked_setting(&path)? {
        return Ok(false);
    }
    #[derive(serde::Deserialize)]
    struct Settings {
        enabled: bool,
    }
    let file = fs::File::open(&path)?;
    let mut bytes = Vec::new();
    file.take(1025).read_to_end(&mut bytes)?;
    if bytes.len() > 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oversized remote settings",
        ));
    }
    Ok(serde_json::from_slice::<Settings>(&bytes)?.enabled)
}

fn save_setting(parent: &Path, enabled: bool) -> io::Result<()> {
    // secure_write stages to .tmp; don't let an existing symlink or hard link
    // redirect that write, even in the private directory.
    for name in ["settings.json", "settings.json.tmp"] {
        checked_setting(&parent.join(name))?;
    }
    use crate::fs_secure::{secure_write_durable, ReplaceOutcome};
    let outcome = secure_write_durable(
        &parent.join("settings.json"),
        if enabled {
            br#"{"enabled":true}"#
        } else {
            br#"{"enabled":false}"#
        },
    )?;
    if let ReplaceOutcome::DurabilityUnconfirmed(error) = outcome {
        tracing::warn!(%error, "Remote settings are visible, but durability is unconfirmed");
    }
    Ok(())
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
mod device_store_tests;
#[cfg(test)]
mod n3_tests;
#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod tests;

use std::{
    fs::{self, Metadata},
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, LazyLock, Mutex as StdMutex, OnceLock,
    },
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
    sync::Mutex,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{
    error::AppError,
    fs_secure::{secure_write_durable, ReplaceOutcome},
    profile::ConnectionProfile,
    state::SharedSessions,
    vault::Vault,
};

#[cfg(any(target_os = "macos", test))]
pub(crate) mod agent;
mod audit;
mod auth_peer;
mod desktop;
mod device_store;
mod endpoint;
mod flow;
mod pair_crypto;
mod pairing;
mod policy;
mod profile_catalog;
mod protocol;
mod sftp;
mod storage;
mod terminal;
mod upload;
mod wire;
use audit::{Audit, Event, LocalResult};
use device_store::DeviceStore;
use endpoint::{check_parent, check_peer, owned_socket, socket_path, uid, CONNECT_TIMEOUT};
use pairing::{Gate, Registry, VaultHandle};
pub(crate) use pairing::{InvitationView, RemoteStatus};
use policy::Policy;
use storage::{check_staging_file, lock, read_private_file, PreparedWrite};

const MAX_PEERS: usize = 32;
pub(crate) const AVAILABLE: bool = cfg!(target_os = "macos");

#[cfg_attr(not(test), derive(Default))]
pub(crate) struct RemoteAccess {
    active: Mutex<Option<Listener>>,
    store: OnceLock<Arc<dyn DeviceStore>>,
    audit: OnceLock<Arc<Audit>>,
    disable_pending: AtomicBool,
    work: crate::lifecycle::work::Work,
    connector: OnceLock<crate::commands::connection::RemoteConnector>,
}

#[cfg(test)]
impl Default for RemoteAccess {
    fn default() -> Self {
        Self::with_store(Arc::new(device_store::MemoryStore::default()))
    }
}

impl RemoteAccess {
    pub(crate) fn with_exit_work(work: crate::lifecycle::work::Work) -> Self {
        Self {
            work,
            ..Self::default()
        }
    }

    #[cfg(test)]
    fn with_store(store: Arc<dyn DeviceStore>) -> Self {
        Self {
            active: Mutex::default(),
            store: OnceLock::from(store),
            audit: OnceLock::new(),
            disable_pending: false.into(),
            work: Default::default(),
            connector: OnceLock::new(),
        }
    }

    pub(crate) fn configure_connector(
        &self,
        connector: crate::commands::connection::RemoteConnector,
    ) {
        let _ = self.connector.set(connector);
    }

    #[cfg(all(target_os = "macos", not(test)))]
    pub(crate) fn configure_store(&self, data: &Path) {
        self.audit_at(data);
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

    fn audit_at(&self, data: &Path) -> &Arc<Audit> {
        self.audit
            .get_or_init(|| Arc::new(Audit::new(data.join("remote"))))
    }

    pub(crate) async fn restore_with_notifications(
        &self,
        data: &Path,
        vault: VaultHandle,
        sessions: SharedSessions,
        profiles: &[ConnectionProfile],
        pairing_changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), AppError> {
        let mut active = self.active.lock().await;
        let audit = self.audit_at(data);
        let enabled = load_setting(&audit.parent)?;
        Registry::load(self.store().as_ref())?;
        if enabled && !self.disable_pending.load(Relaxed) {
            self.start(
                &mut active,
                data,
                vault,
                Policy::new(sessions, profiles),
                pairing_changed,
                false,
            )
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
        self.enable_with_notifications(data, vault, sessions, &[], || {})
            .await
    }

    pub(crate) async fn enable_with_notifications(
        &self,
        data: &Path,
        vault: VaultHandle,
        sessions: SharedSessions,
        profiles: &[ConnectionProfile],
        pairing_changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), AppError> {
        // Lock order: shared vault, listener slot, then gate state.
        let guard = vault.lock().await;
        unlocked(guard.as_ref())?;
        socket_path(data)?;
        let mut active = self.active.lock().await;
        let audit = self.audit_at(data);
        let result = async {
            if self.disable_pending.load(Relaxed) {
                return Err(AppError::Other(
                    "Retry turning off phone access before enabling it".into(),
                ));
            }
            self.start(
                &mut active,
                data,
                vault.clone(),
                Policy::new(sessions, profiles),
                pairing_changed,
                true,
            )
            .await
        }
        .await;
        if result.is_err() && matches!(load_setting(&audit.parent), Ok(true)) {
            stop_listener(active.take()).await;
            // A previous consent may still be on disk when this attempt fails
            // (e.g. after shutdown or when binding encounters a stale node).
            // Use a fresh stage without touching a potentially unsafe old one.
            let off = (|| {
                let _io = lock(&SETTINGS_IO)?;
                publish_setting(
                    PreparedWrite::new(&audit.parent.join("settings.json"), OFF_SETTING, false)?
                        .publish()?,
                    false,
                )
            })();
            self.disable_pending.store(off.is_err(), Relaxed);
            if off.is_err() {
                tracing::warn!("Could not disarm saved phone access after failed enable");
            }
        }
        audit.record(Event::Enable, None, None, local_result(&result));
        result
    }

    async fn start(
        &self,
        active: &mut Option<Listener>,
        data: &Path,
        vault: VaultHandle,
        mut policy: Policy,
        pairing_changed: impl Fn() + Send + Sync + 'static,
        persist: bool,
    ) -> Result<(), AppError> {
        policy.work = self.work.clone();
        policy.connector = self.connector.get().cloned();
        let path = socket_path(data)?;
        let audit = self.audit_at(data);
        if persist {
            let valid = load_setting(&audit.parent)
                .map_err(AppError::from)
                .and_then(|enabled| Registry::load(self.store().as_ref()).map(|_| enabled));
            if !matches!(valid, Ok(true)) {
                stop_listener(active.take()).await;
            }
            valid?;
        }
        if active.as_ref().is_some_and(|listener| listener.gate.live()) {
            return Ok(());
        }
        stop_listener(active.take()).await;
        let gate = Arc::new(Gate::new(
            vault,
            self.store().clone(),
            policy,
            desktop::Desktop::new(pairing_changed),
            audit.clone(),
        ));
        let (listener, file) = bind_socket(path).await?;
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
        let mut active = self.active.lock().await;
        let setting = self
            .audit
            .get()
            .map_or(Ok(false), |audit| load_setting(&audit.parent));
        let registry = Registry::load(self.store().as_ref());
        if (!matches!(setting, Ok(true)) || registry.is_err()) && active.is_some() {
            stop_listener(active.take()).await;
        }
        pairing::status(
            active.as_ref().map(|l| l.gate.clone()),
            registry,
            setting.is_err(),
            self.disable_pending.load(Relaxed),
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
        approve: bool,
    ) -> Result<(), AppError> {
        let vault = vault.lock().await;
        Registry::require_migrated(unlocked(vault.as_ref())?)?;
        self.gate().await.ok_or_else(inactive)?.decide(id, approve)
    }

    pub(crate) async fn close_terminal(&self, id: Uuid) -> Result<(), AppError> {
        self.live_gate().await?.terminal_ui.close(id)
    }

    async fn live_gate(&self) -> Result<Arc<Gate>, AppError> {
        self.gate().await.filter(|g| g.live()).ok_or_else(inactive)
    }

    pub(crate) async fn revoke(&self, id: Uuid) -> Result<(), AppError> {
        let active = self.active.lock().await;
        let result = pairing::revoke(active.as_ref().map(|l| &l.gate), self.store().as_ref(), id);
        if let Some(audit) = self.audit.get() {
            audit.record(Event::Revoke, Some(id), None, local_result(&result));
        }
        result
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
        let audit = self.audit_at(data);
        let result =
            check_parent(&audit.parent, true).and_then(|()| save_setting(&audit.parent, false));
        self.disable_pending.store(result.is_err(), Relaxed);
        audit.record(Event::Disable, None, None, local_result(&result));
        audit.drain().await;
        result
    }

    #[cfg(test)]
    async fn reset(&self, data: &Path) -> Result<(), AppError> {
        self.reset_for_vault(data, || Ok(())).await
    }

    pub(crate) async fn reset_for_vault(
        &self,
        data: &Path,
        commit_vault: impl FnOnce() -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        if !cfg!(any(target_os = "macos", test)) {
            return commit_vault();
        }
        self.reset_storage(data, Some(commit_vault)).await
    }

    pub(crate) async fn repair(&self, data: &Path, vault: &VaultHandle) -> Result<(), AppError> {
        let guard = vault.lock().await;
        unlocked(guard.as_ref())?;
        self.reset_storage(data, None::<fn() -> Result<(), AppError>>)
            .await
    }

    async fn reset_storage(
        &self,
        data: &Path,
        mut commit_vault: Option<impl FnOnce() -> Result<(), AppError>>,
    ) -> Result<(), AppError> {
        let mut active = self.active.lock().await;
        let repair_only = commit_vault.is_none();
        let checked = if repair_only {
            // The vault and active-slot locks also fence pairing, revocation
            // and lifecycle writes until the selected recovery commits.
            let damaged = (|| -> Result<bool, AppError> {
                let _io = lock(&SETTINGS_IO)?;
                Ok(settings_damaged(&data.join("remote"))? || self.store().needs_repair()?)
            })();
            if matches!(damaged, Ok(false)) {
                return Ok(());
            }
            damaged.map(drop)
        } else {
            Ok(())
        };
        stop_listener(active.take()).await;
        let audit = self.audit_at(data);
        let mut saved_off = false;
        let result = (|| {
            checked?;
            let _io = lock(&SETTINGS_IO)?;
            let has_parent = match fs::symlink_metadata(&audit.parent) {
                Ok(_) => {
                    check_parent(&audit.parent, false)?;
                    true
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            let registry = self.store().prepare_reset(repair_only)?;
            let settings = if has_parent {
                let path = audit.parent.join("settings.json");
                let rejected = settings_damaged(&audit.parent)?;
                Some(PreparedWrite::new(&path, OFF_SETTING, rejected)?)
            } else {
                None
            };
            // Access must be durably off before the reversible registry
            // invalidation. Only then is it safe to commit vault deletion.
            if let Some(settings) = settings {
                settings
                    .publish()
                    .and_then(|outcome| publish_setting(outcome, false))
                    .inspect_err(|_| self.disable_pending.store(true, Relaxed))?;
            }
            self.disable_pending.store(false, Relaxed);
            saved_off = true;
            let mut commit = || match commit_vault.take() {
                Some(commit_vault) => commit_vault(),
                None => Ok(()),
            };
            match registry {
                Some(invalidate) => invalidate(&mut commit),
                None => commit(),
            }
        })();
        // A failure before the preference was replaced can leave access enabled
        // on disk with the listener stopped. Offer the retry unless it is known
        // to be off; damaged settings have their own recovery action.
        if result.is_err()
            && !saved_off
            && !matches!(load_setting(&audit.parent), Ok(false))
            && !matches!(settings_damaged(&audit.parent), Ok(true))
        {
            self.disable_pending.store(true, Relaxed);
        }
        audit.record(Event::Disable, None, None, local_result(&result));
        audit.drain().await;
        result
    }

    pub(crate) async fn shutdown(&self) {
        let mut active = self.active.lock().await;
        stop_listener(active.take()).await;
        if let Some(audit) = self.audit.get() {
            audit.drain().await;
        }
    }
}

fn local_result<T, E>(result: &Result<T, E>) -> LocalResult {
    if result.is_ok() {
        LocalResult::Ok
    } else {
        LocalResult::Failed
    }
}

pub(crate) async fn require_unlocked(vault: &VaultHandle) -> Result<(), AppError> {
    unlocked(vault.lock().await.as_ref()).map(|_| ())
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

const SETTINGS_LABEL: &str = "remote access settings";
const OFF_SETTING: &[u8] = br#"{"enabled":false}"#;
static SETTINGS_IO: StdMutex<()> = StdMutex::new(());
const CONSENT_VERSION: u32 = 1;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    consent_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    consent_host: Option<Uuid>,
}

#[cfg(test)]
fn consent_host() -> io::Result<Uuid> {
    Ok(Uuid::from_u128(1))
}

#[cfg(all(not(test), not(target_os = "macos")))]
fn consent_host() -> io::Result<Uuid> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(not(test), target_os = "macos"))]
fn consent_host() -> io::Result<Uuid> {
    unsafe extern "C" {
        fn gethostuuid(id: *mut u8, wait: *const libc::timespec) -> libc::c_int;
    }
    static HOST: OnceLock<Uuid> = OnceLock::new();
    if let Some(host) = HOST.get() {
        return Ok(*host);
    }
    let mut bytes = [0; 16];
    let wait = libc::timespec {
        tv_sec: 1,
        tv_nsec: 0,
    };
    // SAFETY: Darwin writes exactly 16 UUID bytes; both pointers are valid for the call.
    if unsafe { gethostuuid(bytes.as_mut_ptr(), &wait) } != 0 || bytes == [0; 16] {
        return Err(io::Error::other(
            "Cannot identify this Mac for phone access consent",
        ));
    }
    let host = Uuid::from_bytes(bytes);
    let _ = HOST.set(host);
    Ok(host)
}

fn read_setting(parent: &Path) -> io::Result<Option<Settings>> {
    match check_parent(parent, false) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    }
    let mut bytes = Vec::new();
    if !read_private_file(
        &parent.join("settings.json"),
        SETTINGS_LABEL,
        1024,
        &mut bytes,
    )? {
        return Ok(None);
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid remote access settings"))
}

fn settings_damaged(parent: &Path) -> io::Result<bool> {
    match check_parent(parent, false) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        result => result?,
    }
    match read_setting(parent) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(error),
        Err(_) => {
            fs::symlink_metadata(parent.join("settings.json"))?;
            Ok(true)
        }
    }
}

fn load_setting(parent: &Path) -> io::Result<bool> {
    let _io = lock(&SETTINGS_IO)?;
    let Some(settings) = read_setting(parent)? else {
        return Ok(false);
    };
    Ok(match settings.consent_host {
        Some(host) if settings.enabled && settings.consent_version == Some(CONSENT_VERSION) => {
            host == consent_host()?
        }
        _ => false,
    })
}

fn save_setting(parent: &Path, enabled: bool) -> io::Result<()> {
    let _io = lock(&SETTINGS_IO)?;
    read_setting(parent)?;
    let stale = check_staging_file(&parent.join("settings.json.tmp"))?;
    let bytes = serde_json::to_vec(&Settings {
        enabled,
        consent_version: enabled.then_some(CONSENT_VERSION),
        consent_host: enabled.then(consent_host).transpose()?,
    })?;
    let path = parent.join("settings.json");
    // A stale owner-owned stage (even read-only) cannot prevent saving off.
    // Leave it alone and stage at a fresh, private name.
    let outcome = if stale {
        PreparedWrite::new(&path, &bytes, false)?.publish()?
    } else {
        secure_write_durable(&path, &bytes)?
    };
    publish_setting(outcome, enabled)
}

fn publish_setting(outcome: ReplaceOutcome, enabled: bool) -> io::Result<()> {
    match outcome {
        ReplaceOutcome::Published => Ok(()),
        ReplaceOutcome::DurabilityUnconfirmed(_) if enabled => {
            tracing::warn!("Phone access is enabled, but settings durability is unconfirmed");
            Ok(())
        }
        ReplaceOutcome::DurabilityUnconfirmed(error) => Err(error),
    }
}

async fn bind_socket(path: PathBuf) -> io::Result<(UnixListener, SocketFile)> {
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
                ))
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }

    let listener = UnixListener::bind(&path)?;
    let file = SocketFile {
        identity: owned_socket(&path)?,
        path,
    };
    fs::set_permissions(&file.path, fs::Permissions::from_mode(0o600))?;
    Ok((listener, file))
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
    let mut storage_check = tokio::time::interval(Duration::from_secs(2));
    storage_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = gate.stop.cancelled() => break,
            _ = sweep.tick() => { if gate.state().is_err() { break; } }
            _ = storage_check.tick() => {
                if !matches!(load_setting(&gate.audit.parent), Ok(true))
                    || Registry::load(gate.store.as_ref()).is_err()
                {
                    break;
                }
            }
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

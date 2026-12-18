//! Local access for separately enrolled AI agents.

use std::{
    collections::{HashMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use chrono::Utc;
use serde::Serialize;
use tokio::{
    net::UnixListener,
    sync::{OwnedSemaphorePermit, Semaphore},
    task::{spawn_blocking, JoinSet},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    agent::audit::{AuditLog, AuditRecord},
    profile::ConnectionProfile,
    state::SharedSessions,
};

use super::{
    bind_socket,
    endpoint::{check_parent, check_peer, socket_path_named, uid},
    pair_crypto::{encode, random, Key},
    SocketFile,
};

#[path = "agent/operations.rs"]
mod operations;
#[path = "agent/registry.rs"]
mod registry;
#[path = "agent/socket.rs"]
mod socket;
#[cfg(test)]
#[path = "agent/tests.rs"]
mod tests;

pub(crate) use registry::{Agent, Registry, Rule};

const MAX_AGENTS: usize = 128;
const RATE: usize = 30;
const CONCURRENCY: usize = 4;

#[derive(Serialize)]
pub(crate) struct Enrollment {
    agent_id: Uuid,
    credential: String,
}

struct Lease {
    stop: CancellationToken,
    budget: Arc<Budget>,
}

struct Budget {
    slots: Arc<Semaphore>,
    requests: Mutex<VecDeque<Instant>>,
}

impl Default for Lease {
    fn default() -> Self {
        Self {
            stop: CancellationToken::new(),
            budget: Arc::new(Budget {
                slots: Arc::new(Semaphore::new(CONCURRENCY)),
                requests: Mutex::default(),
            }),
        }
    }
}

impl Lease {
    fn admit(&self) -> Result<OwnedSemaphorePermit, &'static str> {
        let now = Instant::now();
        let mut queue = self.budget.requests.lock().unwrap();
        while queue
            .front()
            .is_some_and(|time| now.duration_since(*time) >= Duration::from_secs(60))
        {
            queue.pop_front();
        }
        if queue.len() >= RATE {
            return Err("RATE_LIMITED");
        }
        queue.push_back(now);
        self.budget
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| "BUSY")
    }
}

#[derive(Default)]
struct State {
    registry: Registry,
    leases: HashMap<Uuid, Arc<Lease>>,
}

impl State {
    fn identity(&self, id: Uuid) -> Option<(&Agent, &Arc<Lease>)> {
        if !self.registry.enabled || self.registry.kill_switch {
            return None;
        }
        let agent = self
            .registry
            .agents
            .iter()
            .find(|a| a.id == id && a.enabled)?;
        Some((agent, self.leases.get(&id)?))
    }
}

struct Listener {
    stop: CancellationToken,
    _file: SocketFile,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct ApprovalView {
    request_id: Uuid,
    agent_name: String,
    host: String,
    profile_id: Uuid,
    protected: bool,
    operation: &'static str,
    target: String,
    expires_at: chrono::DateTime<Utc>,
}

pub(crate) struct Service {
    data: PathBuf,
    keys: Arc<dyn registry::Keys>,
    state: Mutex<State>,
    listener: tokio::sync::Mutex<Option<Listener>>,
    instance: Uuid,
    sessions: SharedSessions,
    profiles: Arc<tokio::sync::Mutex<Vec<ConnectionProfile>>>,
    approvals: operations::Approvals,
    notify: Box<dyn Fn(ApprovalView) -> bool + Send + Sync>,
    approval_ttl: Duration,
    audit: Arc<AuditLog>,
    #[cfg(test)]
    fixtures: Mutex<HashMap<Uuid, super::n3_tests::TestSsh>>,
}

impl Service {
    #[cfg(target_os = "macos")]
    pub(crate) fn open(
        data: &Path,
        state: &crate::state::AppState,
        notify: impl Fn(ApprovalView) -> bool + Send + Sync + 'static,
    ) -> io::Result<Arc<Self>> {
        Self::new(data, state, Arc::new(registry::Keychain), notify)
    }

    fn new(
        data: &Path,
        app: &crate::state::AppState,
        keys: Arc<dyn registry::Keys>,
        notify: impl Fn(ApprovalView) -> bool + Send + Sync + 'static,
    ) -> io::Result<Arc<Self>> {
        socket_path_named(data, "agent.sock")?;
        check_parent(&data.join("remote"), true)?;
        let registry = Registry::load(&data.join("agents.json"))?;
        let leases = registry
            .agents
            .iter()
            .map(|agent| (agent.id, Arc::default()))
            .collect();
        Ok(Arc::new(Self {
            data: data.into(),
            keys,
            state: Mutex::new(State { registry, leases }),
            listener: Default::default(),
            instance: Uuid::new_v4(),
            sessions: app.sessions.clone(),
            profiles: app.profiles.clone(),
            approvals: Default::default(),
            notify: Box::new(notify),
            approval_ttl: Duration::from_secs(120),
            audit: Arc::new(AuditLog::new(data.join("remote/agent-audit.jsonl"))?),
            #[cfg(test)]
            fixtures: Mutex::default(),
        }))
    }

    pub(crate) fn list(&self) -> Registry {
        self.state.lock().unwrap().registry.clone()
    }

    fn publish(&self, state: &mut State, next: Registry) -> io::Result<()> {
        next.save(&self.data.join("agents.json"))?;
        state.registry = next;
        Ok(())
    }

    pub(crate) async fn create(
        self: &Arc<Self>,
        name: String,
        hosts: Vec<Uuid>,
        allowlist: Vec<Rule>,
    ) -> io::Result<Enrollment> {
        let service = self.clone();
        spawn_blocking(move || {
            let mut agent = Agent {
                id: Uuid::new_v4(),
                name,
                created_at: Utc::now(),
                enabled: true,
                hosts,
                allowlist,
            };
            agent.validate()?;
            let id = agent.id;
            let key = Key(random());
            // Keychain UI or I/O must not hold the registry lock and delay a kill or revoke.
            service.keys.put(id, &key)?;
            let saved = (|| {
                let mut state = service.state.lock().unwrap();
                if state.registry.agents.len() >= MAX_AGENTS {
                    return Err(io::Error::other("Agent enrollment limit reached"));
                }
                let mut next = state.registry.clone();
                next.agents.push(agent);
                service.publish(&mut state, next)?;
                state.leases.insert(id, Arc::default());
                Ok(())
            })();
            if let Err(error) = saved {
                let _ = service.keys.delete(id);
                return Err(error);
            }
            let encoded = zeroize::Zeroizing::new(encode(key.0.as_slice()));
            Ok(Enrollment {
                agent_id: id,
                credential: format!("nxa1.{id}.{}", *encoded),
            })
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(crate) fn update(
        &self,
        id: Uuid,
        name: String,
        hosts: Vec<Uuid>,
        allowlist: Vec<Rule>,
        enabled: bool,
    ) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        let mut next = state.registry.clone();
        let agent = next
            .agents
            .iter_mut()
            .find(|agent| agent.id == id)
            .ok_or_else(unknown_agent)?;
        agent.name = name;
        agent.hosts = hosts;
        agent.allowlist = allowlist;
        agent.enabled = enabled;
        agent.validate()?;
        self.publish(&mut state, next)?;
        if let Some(lease) = state.leases.get_mut(&id) {
            lease.stop.cancel();
            // Existing and replacement links share the rate and concurrency limits.
            *lease = Arc::new(Lease {
                stop: CancellationToken::new(),
                budget: lease.budget.clone(),
            });
        }
        Ok(())
    }

    pub(crate) async fn revoke(self: &Arc<Self>, id: Uuid) -> io::Result<()> {
        let saved = {
            let mut state = self.state.lock().unwrap();
            let mut next = state.registry.clone();
            next.agents.retain(|agent| agent.id != id);
            if let Some(lease) = state.leases.remove(&id) {
                lease.stop.cancel();
            }
            // Keep the identity blocked in memory even if disk persistence fails.
            // A repeated revoke can finish deleting a Keychain item after an error.
            let saved = self.publish(&mut state, next.clone());
            state.registry = next;
            saved
        };
        let keys = self.keys.clone();
        let deleted = spawn_blocking(move || keys.delete(id))
            .await
            .map_err(io::Error::other)?;
        saved.and(deleted)
    }

    pub(crate) async fn set_enabled(self: &Arc<Self>, enabled: bool) -> io::Result<()> {
        self.change_access(Some(enabled), None).await
    }

    pub(crate) async fn set_kill(self: &Arc<Self>, on: bool) -> io::Result<()> {
        self.change_access(None, Some(on)).await
    }

    pub(crate) async fn restore(self: &Arc<Self>) -> io::Result<()> {
        let mut active = self.listener.lock().await;
        let registry = self.list();
        if active.is_none() && registry.enabled && !registry.kill_switch {
            *active = Some(self.start().await?);
        }
        Ok(())
    }

    async fn change_access(
        self: &Arc<Self>,
        enabled: Option<bool>,
        kill: Option<bool>,
    ) -> io::Result<()> {
        let mut active = self.listener.lock().await;
        let mut next = self.list();
        if let Some(enabled) = enabled {
            next.enabled = enabled;
        }
        if let Some(kill) = kill {
            next.kill_switch = kill;
        }
        let live = next.enabled && !next.kill_switch;
        let fresh = if live && active.is_none() {
            Some(self.start().await?)
        } else {
            None
        };
        if !live {
            active.take();
        }
        let mut state = self.state.lock().unwrap();
        // Preserve concurrent enrollment/update; only the flags were set above.
        next.agents.clone_from(&state.registry.agents);
        let result = self.publish(&mut state, next.clone());
        if !live {
            // Disabling must take effect even if persistence is unavailable.
            state.registry = next;
        }
        result?;
        if fresh.is_some() {
            *active = fresh;
        }
        Ok(())
    }

    pub(crate) async fn shutdown(&self) {
        self.listener.lock().await.take();
    }

    async fn start(self: &Arc<Self>) -> io::Result<Listener> {
        let (server, file) = bind_socket(socket_path_named(&self.data, "agent.sock")?).await?;
        let stop = CancellationToken::new();
        tokio::spawn(serve(
            server,
            Arc::downgrade(self),
            stop.clone(),
            Uuid::new_v4(),
        ));
        Ok(Listener { stop, _file: file })
    }

    fn identity(&self, id: Uuid) -> Option<(Agent, Arc<Lease>)> {
        let state = self.state.lock().unwrap();
        let (agent, lease) = state.identity(id)?;
        Some((agent.clone(), lease.clone()))
    }

    fn with_live_agent<T>(
        &self,
        id: Uuid,
        expected: &Lease,
        use_agent: impl FnOnce(&Agent) -> T,
    ) -> Result<T, &'static str> {
        let state = self.state.lock().unwrap();
        let (agent, lease) = state.identity(id).ok_or("UNAUTHENTICATED")?;
        if !std::ptr::eq(expected, lease.as_ref()) || lease.stop.is_cancelled() {
            return Err("UNAUTHENTICATED");
        }
        Ok(use_agent(agent))
    }

    pub(crate) async fn audit_recent(
        &self,
        limit: usize,
        agent_id: Option<Uuid>,
    ) -> io::Result<Vec<AuditRecord>> {
        let log = self.audit.clone();
        spawn_blocking(move || {
            let id = agent_id.map(|id| id.to_string());
            log.read_recent(limit, id.as_deref())
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(crate) fn respond(&self, id: Uuid, approve: bool) -> io::Result<()> {
        self.approvals.respond(id, approve)
    }
}

fn unknown_agent() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "Unknown agent")
}

async fn serve(server: UnixListener, service: Weak<Service>, stop: CancellationToken, epoch: Uuid) {
    let mut peers = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            _ = peers.join_next(), if !peers.is_empty() => {},
            accepted = server.accept() => {
                let Ok((stream, _)) = accepted else { break };
                let Some(service) = service.upgrade() else { break };
                if peers.len() < 32 && check_peer(&stream, uid()).is_ok() {
                    peers.spawn(socket::peer(stream, service, stop.child_token(), epoch));
                }
            }
        }
    }
    stop.cancel();
    while peers.join_next().await.is_some() {}
}

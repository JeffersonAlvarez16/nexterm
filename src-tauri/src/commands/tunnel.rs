// commands/tunnel.rs — Tunnel Tauri commands
//
// Handles: create_tunnel, start_tunnel, stop_tunnel,
// remove_tunnel, list_tunnels
//
// Tunnel lifecycle: Created (Stopped) → Starting → Active → Stopping → Stopped / Error
// TunnelEvent streamed via Tauri Channel for real-time status updates.

use std::future::{ready, Future};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use tauri::ipc::Channel;
use tauri::State;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::AppError;
use crate::ssh::session::{ssh_request, SSH_REQUEST_TIMEOUT};
use crate::ssh::tunnel::{self, RemoteStartError, TunnelInfo};
use crate::state::{
    AppState, SessionHandle, SessionState, TunnelConfig, TunnelEvent, TunnelHandle, TunnelId,
    TunnelState, TunnelType,
};

/// Create a new tunnel configuration and start it.
/// Use the supplied non-nil ID, or generate one if omitted.
#[tauri::command]
pub async fn create_tunnel(
    state: State<'_, AppState>,
    session_id: Uuid,
    config: TunnelConfig,
    on_event: Channel<TunnelEvent>,
) -> Result<TunnelId, AppError> {
    create_tunnel_inner(&state, session_id, config, on_event).await
}

async fn create_tunnel_inner(
    state: &AppState,
    session_id: Uuid,
    mut config: TunnelConfig,
    on_event: Channel<TunnelEvent>,
) -> Result<TunnelId, AppError> {
    if config.id.is_nil() {
        config.id = Uuid::new_v4();
    }
    let id = config.id;
    reserve_and_start(state, session_id, id, Some(config), on_event, |_| ready(())).await?;
    Ok(id)
}

/// Start a previously stopped tunnel.
#[tauri::command]
pub async fn start_tunnel(
    state: State<'_, AppState>,
    session_id: Uuid,
    tunnel_id: TunnelId,
    on_event: Channel<TunnelEvent>,
) -> Result<(), AppError> {
    start_tunnel_inner(&state, session_id, tunnel_id, on_event, |_| ready(())).await
}

async fn start_tunnel_inner<F: Future<Output = ()>>(
    state: &AppState,
    session_id: Uuid,
    tunnel_id: TunnelId,
    on_event: Channel<TunnelEvent>,
    before_publish: impl FnOnce(CancellationToken) -> F,
) -> Result<(), AppError> {
    reserve_and_start(state, session_id, tunnel_id, None, on_event, before_publish).await
}

fn missing_tunnel(id: TunnelId) -> AppError {
    AppError::TunnelError(format!("Tunnel {id} not found"))
}

async fn reserve_and_start<F: Future<Output = ()>>(
    state: &AppState,
    session_id: Uuid,
    id: TunnelId,
    new_config: Option<TunnelConfig>,
    on_event: Channel<TunnelEvent>,
    before_publish: impl FnOnce(CancellationToken) -> F,
) -> Result<(), AppError> {
    let cancelled = || AppError::TunnelError(format!("Tunnel {id} start cancelled"));
    let (config, previous, token, owner, listener, remote, session_cancel) = {
        let mut sessions = state.sessions.lock().await;
        let session = sessions
            .get_mut(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        if session.state != SessionState::Connected || session.cancel_token.is_cancelled() {
            return Err(AppError::NotConnected);
        }
        let config = match new_config {
            Some(config) => {
                if session.tunnels.contains_key(&id) {
                    return Err(AppError::TunnelError(format!(
                        "Tunnel {id} already exists in session"
                    )));
                }
                config
            }
            None => {
                let existing = session.tunnels.get(&id).ok_or_else(|| missing_tunnel(id))?;
                if !matches!(
                    existing.state,
                    TunnelState::Stopped | TunnelState::Error { .. }
                ) {
                    return Err(AppError::TunnelError(format!(
                        "Tunnel {id} is already running"
                    )));
                }
                existing.config.clone()
            }
        };
        let session_cancel = session.cancel_token.clone();
        let (handle, listener, remote) = match config.tunnel_type {
            TunnelType::Remote => (
                TunnelHandle {
                    id,
                    config: config.clone(),
                    state: TunnelState::Starting,
                    cancel_token: session_cancel.child_token(),
                    task: None,
                    bytes_in: Arc::default(),
                    bytes_out: Arc::default(),
                    active_connections: None,
                },
                None,
                Some((
                    session.ssh_handle.clone().ok_or(AppError::NotConnected)?,
                    session.remote_forward_registry.clone().ok_or_else(|| {
                        AppError::TunnelError("Remote forward registry not available".to_string())
                    })?,
                )),
            ),
            TunnelType::Local | TunnelType::Dynamic => {
                let start = if config.tunnel_type == TunnelType::Local {
                    tunnel::start_local_forward
                } else {
                    tunnel::start_dynamic_forward
                };
                let (handle, startup) = start(
                    state.sessions.clone(),
                    session_id,
                    &config,
                    session_cancel.clone(),
                    on_event.clone(),
                );
                (handle, Some(startup), None)
            }
        };
        let token = handle.cancel_token.clone();
        let owner = handle.bytes_in.clone();
        let previous = session.tunnels.insert(id, handle);
        (
            config,
            previous,
            token,
            owner,
            listener,
            remote,
            session_cancel,
        )
    };

    // Hold only the remote-forward transaction lock through publication and
    // rollback. The SSH write lock is needed exclusively for tcpip_forward.
    let mut remote_guard = None;
    let mut publish = None;
    let result = if let Some((ssh, _)) = &remote {
        match ssh_request(&token, SSH_REQUEST_TIMEOUT, async {
            Ok(ssh.remote_forward.lock().await)
        })
        .await
        {
            Ok(guard) => {
                remote_guard = Some(guard);
                // A stop during the request needs the confirmed (possibly
                // assigned) port for rollback. Only session close interrupts it.
                tunnel::start_remote_forward(
                    ssh,
                    &config,
                    &session_cancel,
                    &token,
                    SSH_REQUEST_TIMEOUT,
                )
                .await
                .map(Some)
            }
            Err(_) if token.is_cancelled() => Err(RemoteStartError::Other(cancelled())),
            Err(error) => Err(RemoteStartError::Other(error)),
        }
    } else if let Some(listener) = listener {
        publish = Some(listener.publish);
        listener
            .ready
            .await
            .unwrap_or_else(|_| Err(cancelled()))
            .map(|()| None)
            .map_err(RemoteStartError::Other)
    } else {
        unreachable!("every tunnel has a remote request or a listener");
    };

    if let Ok(handle) = &result {
        let token = handle
            .as_ref()
            .map_or(&token, |handle| &handle.cancel_token);
        before_publish(token.clone()).await;
    }

    {
        let mut registry = match &remote {
            Some((_, registry)) if result.is_ok() && !token.is_cancelled() => {
                Some(registry.lock().await)
            }
            _ => None,
        };
        let mut sessions = state.sessions.lock().await;
        if let Some(session) = sessions.get_mut(&session_id) {
            let owns_start = session.tunnels.get(&id).is_some_and(|handle| {
                handle.state == TunnelState::Starting && Arc::ptr_eq(&owner, &handle.bytes_in)
            });
            if owns_start && !token.is_cancelled() {
                match result {
                    Ok(handle) => {
                        if let Some(handle) = handle {
                            if let Some(ref mut registry) = registry {
                                tunnel::register_remote_forward(
                                    registry,
                                    &handle,
                                    on_event.clone(),
                                );
                            }
                            session.tunnels.insert(id, handle);
                        } else {
                            session.tunnels.get_mut(&id).unwrap().state =
                                TunnelState::Active { connections: 0 };
                        }
                        drop(registry);
                        let _ = on_event.send(TunnelEvent::StateChanged {
                            tunnel_id: id,
                            state: TunnelState::Active { connections: 0 },
                        });
                        // The listener cannot accept until the map and initial
                        // Active event have been published.
                        if let Some(publish) = publish {
                            let _ = publish.send(());
                        }
                        tracing::info!("Tunnel {id} started for session {session_id}");
                        return Ok(());
                    }
                    Err(error) => {
                        if let Some(previous) = previous {
                            session.tunnels.insert(id, previous);
                        } else {
                            session.tunnels.remove(&id);
                        }
                        return Err(error.into());
                    }
                }
            }
            if owns_start && session_cancel.is_cancelled() {
                // Server-side disconnect leaves a session record behind.
                session.tunnels.remove(&id);
            }
        }
    }

    let error = match (result, &remote) {
        (Ok(Some(handle)), Some((ssh, registry))) => {
            handle.cancel_token.cancel();
            tunnel::cancel_remote_forward(
                ssh,
                &handle.config,
                &handle.bytes_in,
                registry,
                &session_cancel,
                SSH_REQUEST_TIMEOUT,
            )
            .await;
            cancelled()
        }
        (
            Err(
                error @ (RemoteStartError::UnconfirmedAssignedPort
                | RemoteStartError::Other(AppError::ConnectionTimeout)),
            ),
            _,
        ) => error.into(),
        _ => cancelled(),
    };
    drop(remote_guard);
    Err(error)
}

/// Stop a running tunnel.
#[tauri::command]
pub async fn stop_tunnel(
    state: State<'_, AppState>,
    session_id: Uuid,
    tunnel_id: TunnelId,
) -> Result<(), AppError> {
    stop_or_remove(&state, session_id, tunnel_id, false).await
}

/// Remove a tunnel from the session (stops it first if running).
#[tauri::command]
pub async fn remove_tunnel(
    state: State<'_, AppState>,
    session_id: Uuid,
    tunnel_id: TunnelId,
) -> Result<(), AppError> {
    stop_or_remove(&state, session_id, tunnel_id, true).await
}

fn finish_stop(session: &mut SessionHandle, id: TunnelId, remove: bool) {
    if remove {
        session.tunnels.remove(&id);
    } else if let Some(handle) = session.tunnels.get_mut(&id) {
        handle.state = TunnelState::Stopped;
        handle.task = None;
    }
}

async fn stop_or_remove(
    state: &AppState,
    session_id: Uuid,
    id: TunnelId,
    remove: bool,
) -> Result<(), AppError> {
    let (config, owner, task, remote, session_cancel) = {
        let mut sessions = state.sessions.lock().await;
        let session = sessions
            .get_mut(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        let handle = session
            .tunnels
            .get_mut(&id)
            .ok_or_else(|| missing_tunnel(id))?;

        let remote = match (
            handle.config.tunnel_type == TunnelType::Remote,
            &handle.state,
            session.ssh_handle.clone(),
            session.remote_forward_registry.clone(),
        ) {
            (true, TunnelState::Active { .. }, Some(ssh), Some(registry)) => Some((ssh, registry)),
            _ => None,
        };
        if remote.is_none() {
            handle.cancel_token.cancel();
            if handle.task.is_none() {
                // Unconfirmed remote starts handle their own late replies.
                finish_stop(session, id, remove);
                return Ok(());
            }
        }
        (
            handle.config.clone(),
            handle.bytes_in.clone(),
            handle.task.clone(),
            remote,
            session.cancel_token.clone(),
        )
    };

    if let Some(task) = task {
        task.wait().await?;
    }
    let _remote_guard = if let Some((ssh, registry)) = &remote {
        let guard = ssh_request(&session_cancel, SSH_REQUEST_TIMEOUT, async {
            Ok(ssh.remote_forward.lock().await)
        })
        .await?;
        // Another stop might have completed while we were waiting for the
        // transaction lock. Cancel only the route owned by this generation.
        let key = tunnel::RemoteForwardKey {
            address: config.bind_host.clone(),
            port: u32::from(config.bind_port),
        };
        let registered_token = registry
            .lock()
            .await
            .get(&key)
            .filter(|entry| Arc::ptr_eq(&entry.bytes_in, &owner))
            .map(|entry| entry.cancel_token.clone());
        if let Some(token) = registered_token {
            token.cancel();
            tunnel::cancel_remote_forward(
                ssh,
                &config,
                &owner,
                registry,
                &session_cancel,
                SSH_REQUEST_TIMEOUT,
            )
            .await;
        }
        Some(guard)
    } else {
        None
    };

    let mut sessions = state.sessions.lock().await;
    if let Some(session) = sessions.get_mut(&session_id) {
        if session
            .tunnels
            .get(&id)
            .is_some_and(|handle| Arc::ptr_eq(&handle.bytes_in, &owner))
        {
            finish_stop(session, id, remove);
        }
    }
    Ok(())
}

/// List all tunnels for a session with current state.
#[tauri::command]
pub async fn list_tunnels(
    state: State<'_, AppState>,
    session_id: Uuid,
) -> Result<Vec<TunnelInfo>, AppError> {
    list_tunnels_inner(&state, session_id).await
}

async fn list_tunnels_inner(
    state: &AppState,
    session_id: Uuid,
) -> Result<Vec<TunnelInfo>, AppError> {
    let sessions = state.sessions.lock().await;
    let session = sessions
        .get(&session_id)
        .ok_or(AppError::SessionNotFound(session_id))?;

    let tunnels: Vec<TunnelInfo> = session
        .tunnels
        .values()
        .map(tunnel_handle_to_info)
        .collect();

    Ok(tunnels)
}

/// Convert a TunnelHandle to a serializable TunnelInfo
fn tunnel_handle_to_info(handle: &crate::state::TunnelHandle) -> TunnelInfo {
    let connections = handle
        .active_connections
        .as_ref()
        .map(|c| c.load(Ordering::Relaxed))
        .unwrap_or(0);

    TunnelInfo {
        config: handle.config.clone(),
        state: handle.state.clone(),
        bytes_in: handle.bytes_in.load(Ordering::Relaxed),
        bytes_out: handle.bytes_out.load(Ordering::Relaxed),
        active_connections: connections,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    fn events() -> Channel<TunnelEvent> {
        Channel::new(|_| Ok(()))
    }

    async fn stopped_tunnel(state: &AppState) -> (Uuid, TunnelConfig) {
        let session_id = Uuid::new_v4();
        state
            .sessions
            .lock()
            .await
            .insert(session_id, crate::state::test_connected_session(session_id));
        let config = TunnelConfig {
            id: Uuid::new_v4(),
            tunnel_type: TunnelType::Local,
            bind_host: "127.0.0.1".into(),
            bind_port: 0,
            target_host: "localhost".into(),
            target_port: 80,
            label: None,
        };
        assert_eq!(
            create_tunnel_inner(state, session_id, config.clone(), events())
                .await
                .unwrap(),
            config.id
        );
        stop_or_remove(state, session_id, config.id, false)
            .await
            .unwrap();
        (session_id, config)
    }

    #[tokio::test]
    async fn t4_duplicate_start_is_rejected() {
        let state = AppState::default();
        let (session_id, config) = stopped_tunnel(&state).await;
        let id = config.id;
        let (started_tx, started_rx) = oneshot::channel();
        let (resume_tx, resume_rx) = oneshot::channel();
        let first = start_tunnel_inner(&state, session_id, id, events(), |token| async {
            started_tx.send(token).unwrap();
            resume_rx.await.unwrap();
        });
        let competing = async {
            let token = started_rx.await.unwrap();
            let before = list_tunnels_inner(&state, session_id).await.unwrap();
            let duplicate =
                start_tunnel_inner(&state, session_id, id, events(), |_| std::future::ready(()))
                    .await;
            let create = create_tunnel_inner(&state, session_id, config, events()).await;
            let after = list_tunnels_inner(&state, session_id).await.unwrap();
            resume_tx.send(()).unwrap();
            (before, duplicate, create, after, token)
        };
        let (first, (before, duplicate, create, after, token)) = tokio::join!(first, competing);
        assert!(
            matches!(&duplicate, Err(AppError::TunnelError(message)) if *message == format!("Tunnel {id} is already running")),
            "{duplicate:?}"
        );
        assert!(
            matches!(create, Err(AppError::TunnelError(message)) if message == format!("Tunnel {id} already exists in session"))
        );
        assert_eq!(before.len(), 1);
        assert_eq!(after.len(), 1);
        for info in [before, after].into_iter().flatten() {
            assert_eq!(info.state, TunnelState::Starting);
            assert_eq!(
                (info.bytes_in, info.bytes_out, info.active_connections),
                (0, 0, 0)
            );
        }
        first.unwrap();
        assert!(!token.is_cancelled());
        let active = list_tunnels_inner(&state, session_id).await.unwrap();
        assert_eq!(active[0].state, TunnelState::Active { connections: 0 });
        stop_or_remove(&state, session_id, id, true).await.unwrap();
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn cancelled_local_start_releases_port_before_returning() {
        for (kind, remove) in [(TunnelType::Local, true), (TunnelType::Dynamic, false)] {
            let state = AppState::default();
            let (session_id, mut config) = stopped_tunnel(&state).await;
            let addr = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap()
                .local_addr()
                .unwrap();
            config.bind_port = addr.port();
            config.tunnel_type = kind;
            let id = config.id;
            state
                .sessions
                .lock()
                .await
                .get_mut(&session_id)
                .unwrap()
                .tunnels
                .get_mut(&id)
                .unwrap()
                .config = config;

            let (started_tx, started_rx) = oneshot::channel();
            let (resume_tx, resume_rx) = oneshot::channel();
            let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let events = Channel::new({
                let count = count.clone();
                move |_| {
                    count.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                }
            });
            let start = start_tunnel_inner(&state, session_id, id, events, |_| async {
                started_tx.send(()).unwrap();
                resume_rx.await.unwrap();
            });
            let stop = async {
                started_rx.await.unwrap();
                let _client = tokio::net::TcpStream::connect(addr).await.unwrap();
                assert!(
                    tokio::time::timeout(std::time::Duration::from_millis(60), async {
                        while count.load(Ordering::Relaxed) == 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                        }
                    })
                    .await
                    .is_err(),
                    "listener emitted Active before publication"
                );
                stop_or_remove(&state, session_id, id, remove)
                    .await
                    .unwrap();
                let _rebound = tokio::net::TcpListener::bind(addr)
                    .await
                    .expect("stop/remove returned before releasing the listener");
                let tunnels = list_tunnels_inner(&state, session_id).await.unwrap();
                if remove {
                    assert!(tunnels.is_empty());
                } else {
                    assert_eq!(tunnels.len(), 1);
                    assert_eq!(tunnels[0].state, TunnelState::Stopped);
                    assert_eq!(tunnels[0].active_connections, 0);
                }
                resume_tx.send(()).unwrap();
            };
            let (start, ()) = tokio::join!(start, stop);
            assert!(
                matches!(start, Err(AppError::TunnelError(message)) if message == format!("Tunnel {id} start cancelled"))
            );
            assert_eq!(count.load(Ordering::Relaxed), 0);
        }
    }

    #[tokio::test]
    async fn t4_remove_during_start_cleans_up() {
        let state = AppState::default();
        let (session_id, config) = stopped_tunnel(&state).await;
        let id = config.id;
        let (started_tx, started_rx) = oneshot::channel();
        let (resume_tx, resume_rx) = oneshot::channel();
        let event_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let startup_events = Channel::new({
            let count = event_count.clone();
            move |_| {
                count.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
        });
        let start = start_tunnel_inner(&state, session_id, id, startup_events, |token| async {
            started_tx.send(token).unwrap();
            resume_rx.await.unwrap();
        });
        let remove = async {
            let token = started_rx.await.unwrap();
            stop_or_remove(&state, session_id, id, true).await.unwrap();
            assert!(list_tunnels_inner(&state, session_id)
                .await
                .unwrap()
                .is_empty());
            resume_tx.send(()).unwrap();
            token
        };

        let (start, token) = tokio::join!(start, remove);
        assert!(token.is_cancelled(), "late listener was not cancelled");
        assert_eq!(
            event_count.load(Ordering::Relaxed),
            0,
            "removed tunnel emitted Active"
        );
        assert!(
            matches!(start, Err(AppError::TunnelError(message)) if message == format!("Tunnel {id} start cancelled"))
        );
        assert!(list_tunnels_inner(&state, session_id)
            .await
            .unwrap()
            .is_empty());
    }
}

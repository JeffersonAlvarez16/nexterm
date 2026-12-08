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
use crate::ssh::tunnel::{self, TunnelInfo};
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
    let (config, previous, token, reservation, remote) = {
        let mut sessions = state.sessions.lock().await;
        let session = sessions
            .get_mut(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        if session.state != SessionState::Connected {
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
        let remote = if config.tunnel_type == TunnelType::Remote {
            Some((
                session.ssh_handle.clone().ok_or(AppError::NotConnected)?,
                session.remote_forward_registry.clone().ok_or_else(|| {
                    AppError::TunnelError("Remote forward registry not available".to_string())
                })?,
            ))
        } else {
            None
        };
        let token = session.cancel_token.child_token();
        let reservation = Arc::default();
        let previous = session.tunnels.insert(
            id,
            TunnelHandle {
                id,
                config: config.clone(),
                state: TunnelState::Starting,
                cancel_token: token.clone(),
                task: None,
                bytes_in: Arc::clone(&reservation),
                bytes_out: Arc::default(),
                active_connections: None,
            },
        );
        (config, previous, token, reservation, remote)
    };

    // Hold this write guard until publication or rollback. A new remote
    // forward cannot race the cancellation of an abandoned confirmation.
    let mut remote = match remote {
        Some((ssh, registry)) => tokio::select! {
            guard = ssh.write_owned() => Some((guard, registry)),
            _ = token.cancelled() => None,
        },
        None => None,
    };
    let cancelled = || AppError::TunnelError(format!("Tunnel {id} start cancelled"));
    let result = if token.is_cancelled() {
        Err(cancelled())
    } else if let Some((ssh, _)) = &mut remote {
        // Do not drop an in-flight request on cancellation: its reply can
        // identify a live listener and provide the server-assigned port.
        tunnel::start_remote_forward(ssh, &config, token.clone()).await
    } else if config.tunnel_type == TunnelType::Dynamic {
        tunnel::start_dynamic_forward(
            state.sessions.clone(),
            session_id,
            &config,
            token.clone(),
            on_event.clone(),
        )
        .await
    } else {
        tunnel::start_local_forward(
            state.sessions.clone(),
            session_id,
            &config,
            token.clone(),
            on_event.clone(),
        )
        .await
    };

    if let Ok(handle) = &result {
        before_publish(handle.cancel_token.clone()).await;
    }

    {
        // Acquire the registry before the session map so publishing is atomic
        // without awaiting any lock or registering a cancelled remote route.
        let mut registry = match &remote {
            Some((_, registry)) if result.is_ok() && !token.is_cancelled() => {
                Some(registry.lock().await)
            }
            _ => None,
        };
        let mut sessions = state.sessions.lock().await;
        if let Some(session) = sessions.get_mut(&session_id) {
            let owns_start = session.tunnels.get(&id).is_some_and(|handle| {
                handle.state == TunnelState::Starting && Arc::ptr_eq(&reservation, &handle.bytes_in)
            });
            if owns_start && !token.is_cancelled() {
                match result {
                    Ok(handle) => {
                        if let Some(ref mut registry) = registry {
                            tunnel::register_remote_forward(registry, &handle, on_event.clone());
                        }
                        let state = handle.state.clone();
                        session.tunnels.insert(id, handle);
                        drop(registry);
                        let _ = on_event.send(TunnelEvent::StateChanged {
                            tunnel_id: id,
                            state,
                        });
                        tracing::info!("Tunnel {id} started for session {session_id}");
                        return Ok(());
                    }
                    Err(error) => {
                        if let Some(previous) = previous {
                            session.tunnels.insert(id, previous);
                        } else {
                            session.tunnels.remove(&id);
                        }
                        return Err(error);
                    }
                }
            }
            if owns_start {
                // A server-side disconnect cancels the session token but
                // leaves the session record visible to the frontend.
                session.tunnels.remove(&id);
            }
        }
    }

    if let Ok(mut handle) = result {
        if let Some((ssh, registry)) = remote {
            tunnel::cancel_remote_forward(&ssh, &handle.config, &handle.bytes_in, &registry).await;
        }
        tunnel::stop_tunnel(&mut handle);
    }
    Err(cancelled())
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

fn stop_entry(session: &mut SessionHandle, id: TunnelId, remove: bool) {
    if remove {
        if let Some(mut handle) = session.tunnels.remove(&id) {
            tunnel::stop_tunnel(&mut handle);
        }
    } else if let Some(handle) = session.tunnels.get_mut(&id) {
        tunnel::stop_tunnel(handle);
    }
}

async fn stop_or_remove(
    state: &AppState,
    session_id: Uuid,
    id: TunnelId,
    remove: bool,
) -> Result<(), AppError> {
    let (ssh, registry, owner) = {
        let mut sessions = state.sessions.lock().await;
        let session = sessions
            .get_mut(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        let handle = session.tunnels.get(&id).ok_or_else(|| missing_tunnel(id))?;

        // Starting entries have no confirmed remote port. Cancel the
        // reservation immediately; its owner is responsible for late replies.
        match (
            handle.config.tunnel_type == TunnelType::Remote,
            &handle.state,
            session.ssh_handle.clone(),
            session.remote_forward_registry.clone(),
        ) {
            (true, TunnelState::Active { .. }, Some(ssh), Some(registry)) => {
                (ssh, registry, handle.bytes_in.clone())
            }
            _ => {
                stop_entry(session, id, remove);
                return Ok(());
            }
        }
    };

    let ssh = ssh.write().await;
    let config = {
        let mut sessions = state.sessions.lock().await;
        let Some(session) = sessions.get_mut(&session_id) else {
            return Ok(());
        };
        let Some(handle) = session
            .tunnels
            .get(&id)
            .filter(|handle| Arc::ptr_eq(&handle.bytes_in, &owner))
        else {
            return Ok(());
        };
        if !matches!(handle.state, TunnelState::Active { .. }) {
            stop_entry(session, id, remove);
            return Ok(());
        }
        handle.config.clone()
    };

    tunnel::cancel_remote_forward(&ssh, &config, &owner, &registry).await;
    if let Some(session) = state.sessions.lock().await.get_mut(&session_id) {
        stop_entry(session, id, remove);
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

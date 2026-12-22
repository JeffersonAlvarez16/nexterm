// ssh/tunnel.rs — SSH port forwarding (local and remote)
//
// Manages tunnel lifecycle: create, start, stop, delete.
// Local forwards bind a TCP listener and forward through SSH.
// Remote forwards request server-side listeners.
//
// Architecture:
// - Each tunnel gets its own CancellationToken (child of session's token)
// - Local forward: TcpListener accept loop → channel_open_direct_tcpip → bidirectional proxy
// - Remote forward: tcpip_forward() request → handler callback → local TcpStream → proxy
// - Active connection count tracked via Arc<AtomicU32>
// - Bytes transferred tracked via Arc<AtomicU64>
//
// Key constraint: russh::client::Handle is NOT Clone. For local forwarding,
// the accept loop needs to open new SSH channels for each incoming connection.
// Each accept task clones the SSH handle under the session map lock before
// opening its channel.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use russh::client::Msg;
use russh::ChannelMsg;
use tauri::ipc::Channel as TauriChannel;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Mutex, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::error::AppError;
use crate::ssh::session::{ssh_request, with_ssh_read, SSH_REQUEST_TIMEOUT};
use crate::state::{
    SessionId, SharedSessions, TunnelConfig, TunnelEvent, TunnelHandle, TunnelId, TunnelState,
};

/// Resolve the bind host for a local forward, defaulting to loopback.
///
/// Security: a local forward tunnels into the *remote* network. An unspecified
/// bind host must NOT default to a world-/LAN-exposed address. When `bind_host`
/// is empty or whitespace we bind `127.0.0.1`; otherwise we use the trimmed
/// value verbatim (legitimate non-loopback binds are still allowed — see the
/// warning emitted in `start_local_forward`).
fn resolve_bind_host(bind_host: &str) -> String {
    let trimmed = bind_host.trim();
    if trimmed.is_empty() {
        "127.0.0.1".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Socket tuples take a bare IPv6 host. Keep accepting bracketed IPv6 as well.
fn tcp_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .filter(|host| host.contains(':'))
        .unwrap_or(host)
}

/// Returns true when `addr` is a loopback bind address (`127.0.0.0/8`, `::1`,
/// or the literal `localhost`). Used to decide whether to warn that a local
/// forward is exposed beyond the local machine.
fn is_loopback_bind(addr: &str) -> bool {
    if addr.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match addr.parse::<std::net::IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => false,
    }
}

/// Owned by the reservation from before bind until the listener has exited.
pub struct ListenerTask {
    join: Mutex<Option<tokio::task::JoinHandle<()>>>,
    abort: tokio::task::AbortHandle,
}

impl ListenerTask {
    fn new(task: tokio::task::JoinHandle<()>) -> Arc<Self> {
        Arc::new(Self {
            abort: task.abort_handle(),
            join: Mutex::new(Some(task)),
        })
    }

    pub fn abort(&self) {
        self.abort.abort();
    }

    pub async fn wait(&self) -> Result<(), AppError> {
        let mut join = self.join.lock().await;
        if let Some(task) = join.as_mut() {
            if tokio::time::timeout(SSH_REQUEST_TIMEOUT, &mut *task)
                .await
                .is_err()
            {
                task.abort();
                tokio::time::timeout(SSH_REQUEST_TIMEOUT, task)
                    .await
                    .map_err(|_| AppError::ConnectionTimeout)?
                    .ok();
            }
            join.take();
        }
        Ok(())
    }
}

pub struct ListenerStartup {
    pub ready: oneshot::Receiver<Result<(), AppError>>,
    pub publish: oneshot::Sender<()>,
}

async fn prepare_listener(
    bind_host: &str,
    bind_port: u16,
    cancel: &CancellationToken,
    ready: oneshot::Sender<Result<(), AppError>>,
    published: oneshot::Receiver<()>,
) -> Option<TcpListener> {
    let bound = tokio::select! {
        biased;
        _ = cancel.cancelled() => return None,
        result = TcpListener::bind((tcp_host(bind_host), bind_port)) => result,
    };
    let listener = match bound {
        Ok(listener) => listener,
        Err(error) => {
            let message = if error.kind() == std::io::ErrorKind::AddrInUse {
                format!("Port {bind_port} already in use")
            } else {
                format!("Failed to bind {bind_host}:{bind_port}: {error}")
            };
            let _ = ready.send(Err(AppError::TunnelError(message)));
            return None;
        }
    };
    ready.send(Ok(())).ok()?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = published => result.ok().map(|()| listener),
    }
}

/// Start a local port forward (-L style).
///
/// Binds a TCP listener on `config.bind_host:config.bind_port`.
/// For each incoming connection, opens an SSH direct-tcpip channel to
/// `config.target_host:config.target_port` and proxies data bidirectionally.
///
/// The `sessions` parameter provides shared access to the session map
/// for opening new SSH channels from the accept loop.
pub fn start_local_forward(
    sessions: SharedSessions,
    session_id: SessionId,
    config: &TunnelConfig,
    session_cancel: CancellationToken,
    on_event: TauriChannel<TunnelEvent>,
) -> (TunnelHandle, ListenerStartup) {
    let tunnel_id = config.id;
    let tunnel_cancel = session_cancel.child_token();
    let active_connections = Arc::new(AtomicU32::new(0));
    let bytes_in = Arc::new(AtomicU64::new(0));
    let bytes_out = Arc::new(AtomicU64::new(0));

    // Resolve the bind host: an empty/unset bind defaults to loopback so the
    // forward is never silently exposed to the LAN. A non-loopback bind is
    // allowed (legitimate use exists) but warned about, since a local forward
    // tunnels into the remote network.
    let bind_host = resolve_bind_host(&config.bind_host);
    if !is_loopback_bind(&bind_host) {
        tracing::warn!(
            "Local tunnel {tunnel_id}: binding to non-loopback address '{bind_host}' exposes \
             a tunnel into the remote network ({}:{}) to the local machine's network \
             (e.g. 0.0.0.0 exposes it to the whole LAN). Bind 127.0.0.1 to restrict it to \
             this machine.",
            config.target_host,
            config.target_port
        );
    }

    let bind_port = config.bind_port;
    let (ready, wait_ready) = oneshot::channel();
    let (publish, published) = oneshot::channel();

    // Clone what we need for the spawned task
    let target_host = config.target_host.clone();
    let target_port = config.target_port;
    let cancel = tunnel_cancel.clone();
    let conns = active_connections.clone();
    let bytes_in_clone = bytes_in.clone();
    let bytes_out_clone = bytes_out.clone();
    let event_channel = on_event.clone();

    let task = tokio::spawn(async move {
        let Some(listener) =
            prepare_listener(&bind_host, bind_port, &cancel, ready, published).await
        else {
            return;
        };
        tracing::info!("Local tunnel {tunnel_id}: listening on {bind_host}:{bind_port} → {target_host}:{target_port}");
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    tracing::info!("Local tunnel {tunnel_id}: cancelled, stopping listener");
                    break;
                }
                accept_result = listener.accept() => {
                    match accept_result {
                        Ok((stream, peer_addr)) => {
                            let conn_count = conns.fetch_add(1, Ordering::Relaxed) + 1;
                            tracing::debug!(
                                "Local tunnel {tunnel_id}: accepted connection from {peer_addr} (active: {conn_count})"
                            );

                            // Notify frontend of connection count change
                            let _ = event_channel.send(TunnelEvent::StateChanged {
                                tunnel_id,
                                state: TunnelState::Active { connections: conn_count },
                            });

                            // Open SSH direct-tcpip channel by briefly locking sessions
                            let sessions_clone = sessions.clone();
                            let target_h = target_host.clone();
                            let conns_inner = conns.clone();
                            let bytes_in_inner = bytes_in_clone.clone();
                            let bytes_out_inner = bytes_out_clone.clone();
                            let cancel_inner = cancel.clone();
                            let event_inner = event_channel.clone();

                            tokio::spawn(async move {
                                // Open the SSH channel — lock sessions briefly
                                let ssh_handle = {
                                    let sessions_guard = sessions_clone.lock().await;
                                    let session = match sessions_guard.get(&session_id) {
                                        Some(s) => s,
                                        None => {
                                            tracing::error!("Local tunnel {tunnel_id}: session {session_id} not found");
                                            let conn_count = atomic_saturating_sub(&conns_inner, 1);
                                            let _ = event_inner.send(TunnelEvent::StateChanged {
                                                tunnel_id,
                                                state: TunnelState::Active {
                                                    connections: conn_count,
                                                },
                                            });
                                            return;
                                        }
                                    };
                                    let ssh_handle = match &session.ssh_handle {
                                        Some(h) => h.clone(),
                                        None => {
                                            tracing::error!("Local tunnel {tunnel_id}: no SSH handle");
                                            let conn_count = atomic_saturating_sub(&conns_inner, 1);
                                            let _ = event_inner.send(TunnelEvent::StateChanged {
                                                tunnel_id,
                                                state: TunnelState::Active {
                                                    connections: conn_count,
                                                },
                                            });
                                            return;
                                        }
                                    };

                                    ssh_handle
                                };
                                let channel_result = with_ssh_read(&ssh_handle, &cancel_inner, SSH_REQUEST_TIMEOUT, async |ssh: &crate::state::SshHandle| {
                                    ssh.channel_open_direct_tcpip(
                                        target_h.as_str(),
                                        u32::from(target_port),
                                        peer_addr.ip().to_string(),
                                        u32::from(peer_addr.port()),
                                    ).await.map_err(AppError::Ssh)
                                }).await;

                                match channel_result {
                                    Ok(channel) => {
                                        let result = proxy_bidirectional(
                                            stream,
                                            channel,
                                            tunnel_id,
                                            &bytes_in_inner,
                                            &bytes_out_inner,
                                            cancel_inner,
                                        )
                                        .await;

                                        if let Err(e) = result {
                                            tracing::debug!(
                                                "Local tunnel {tunnel_id}: connection from {peer_addr} ended with error: {e}"
                                            );
                                        }
                                    }
                                    Err(e) => {
                                        tracing::debug!(
                                            "Local tunnel {tunnel_id}: failed to open direct-tcpip channel: {e}"
                                        );
                                    }
                                }

                                // Decrement active connections (saturating to avoid u32 underflow)
                                let conn_count = atomic_saturating_sub(&conns_inner, 1);
                                let _ = event_inner.send(TunnelEvent::StateChanged {
                                    tunnel_id,
                                    state: TunnelState::Active { connections: conn_count },
                                });
                            });
                        }
                        Err(e) => {
                            tracing::error!("Local tunnel {tunnel_id}: accept error: {e}");
                            // Don't break on transient accept errors
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        }
                    }
                }
            }
        }
    });

    (
        TunnelHandle {
            id: tunnel_id,
            config: config.clone(),
            state: TunnelState::Starting,
            cancel_token: tunnel_cancel,
            task: Some(ListenerTask::new(task)),
            bytes_in,
            bytes_out,
            active_connections: Some(active_connections),
        },
        ListenerStartup {
            ready: wait_ready,
            publish,
        },
    )
}

pub(crate) enum RemoteStartError {
    UnconfirmedAssignedPort,
    Other(AppError),
}

impl From<RemoteStartError> for AppError {
    fn from(error: RemoteStartError) -> Self {
        match error {
            RemoteStartError::UnconfirmedAssignedPort => Self::TunnelError(
                "Remote port forward timed out; the server-side listener may remain until disconnect."
                    .into(),
            ),
            RemoteStartError::Other(error) => error,
        }
    }
}

/// Start a remote port forward (-R style).
///
/// Requests the SSH server to listen on `config.bind_host:config.bind_port`.
/// When connections arrive on the remote side, the handler's
/// `server_channel_open_forwarded_tcpip` callback handles them via the
/// RemoteForwardRegistry.
pub(crate) async fn start_remote_forward<H: russh::client::Handler>(
    ssh_handle: &tokio::sync::RwLock<russh::client::Handle<H>>,
    config: &TunnelConfig,
    session_cancel: &CancellationToken,
    start_cancel: &CancellationToken,
    limit: Duration,
) -> Result<TunnelHandle, RemoteStartError> {
    let tunnel_id = config.id;
    let tunnel_cancel = start_cancel.child_token();
    let active_connections = Arc::new(AtomicU32::new(0));
    let bytes_in = Arc::new(AtomicU64::new(0));
    let bytes_out = Arc::new(AtomicU64::new(0));

    // Request server to bind the remote port
    let bind_addr = config.bind_host.clone();
    let bind_port = config.bind_port;

    tracing::info!(
        "Remote tunnel {tunnel_id}: requesting server to listen on {bind_addr}:{bind_port}"
    );

    let result = {
        // Preserve serialization of remote forward setup against disconnect.
        let ssh = ssh_request(start_cancel, limit, async { Ok(ssh_handle.write().await) })
            .await
            .map_err(RemoteStartError::Other)?;
        ssh_request(session_cancel, limit, async {
            ssh.tcpip_forward(&bind_addr, u32::from(bind_port))
                .await
                .map_err(|e| match e {
                    russh::Error::RequestDenied => AppError::TunnelError(format!(
                        "Server denied remote port forward on {}:{}. Check server GatewayPorts setting.",
                        bind_addr, bind_port
                    )),
                    other => AppError::TunnelError(format!(
                        "Failed to request remote forward on {}:{}: {}",
                        bind_addr, bind_port, other
                    )),
                })
        }).await
    };
    if matches!(result, Err(AppError::ConnectionTimeout)) {
        if bind_port == 0 {
            return Err(RemoteStartError::UnconfirmedAssignedPort);
        }
        // A late success can leave a listener on the requested port. Ask the
        // server to close it without taking the SSH write lock again.
        if let Err(error) = request_remote_cancel(ssh_handle, config, session_cancel, limit).await {
            tracing::warn!("Tunnel {tunnel_id}: cancel after remote start timeout failed: {error}");
        }
    }
    let actual_port = result.map_err(RemoteStartError::Other)?;

    let effective_port = if actual_port > 0 {
        actual_port as u16
    } else {
        bind_port
    };

    tracing::info!(
        "Remote tunnel {tunnel_id}: server listening on {bind_addr}:{effective_port} → {}:{}",
        config.target_host,
        config.target_port
    );

    // Build the TunnelHandle — update config with effective port if server chose one
    let mut effective_config = config.clone();
    if actual_port > 0 && actual_port as u16 != bind_port {
        effective_config.bind_port = effective_port;
    }

    Ok(TunnelHandle {
        id: tunnel_id,
        config: effective_config,
        state: TunnelState::Active { connections: 0 },
        cancel_token: tunnel_cancel,
        task: None,
        bytes_in,
        bytes_out,
        active_connections: Some(active_connections),
    })
}

/// Route incoming channels only after the command publishes its reservation.
pub fn register_remote_forward(
    registry: &mut HashMap<RemoteForwardKey, RemoteForwardEntry>,
    handle: &TunnelHandle,
    on_event: TauriChannel<TunnelEvent>,
) {
    registry.insert(
        RemoteForwardKey {
            address: handle.config.bind_host.clone(),
            port: u32::from(handle.config.bind_port),
        },
        RemoteForwardEntry {
            tunnel_id: handle.id,
            target_host: handle.config.target_host.clone(),
            target_port: handle.config.target_port,
            active_connections: handle
                .active_connections
                .clone()
                .expect("remote forward tracks connections"),
            bytes_in: handle.bytes_in.clone(),
            bytes_out: handle.bytes_out.clone(),
            cancel_token: handle.cancel_token.clone(),
            on_event,
        },
    );
}

/// Handle an incoming remote-forwarded connection.
/// Called from the Handler's `server_channel_open_forwarded_tcpip` callback.
pub async fn handle_remote_forward_connection(
    channel: russh::Channel<Msg>,
    entry: RemoteForwardEntry,
    originator_address: String,
    originator_port: u32,
) {
    let tunnel_id = entry.tunnel_id;
    let conn_count = entry.active_connections.fetch_add(1, Ordering::Relaxed) + 1;

    tracing::debug!(
        "Remote tunnel {tunnel_id}: incoming connection from {originator_address}:{originator_port} (active: {conn_count})"
    );

    // Notify frontend
    let _ = entry.on_event.send(TunnelEvent::StateChanged {
        tunnel_id,
        state: TunnelState::Active {
            connections: conn_count,
        },
    });

    // Connect to local target and proxy
    let target_host = &entry.target_host;
    let target_port = entry.target_port;
    match TcpStream::connect((tcp_host(target_host), target_port)).await {
        Ok(tcp_stream) => {
            let result = proxy_bidirectional(
                tcp_stream,
                channel,
                tunnel_id,
                &entry.bytes_in,
                &entry.bytes_out,
                entry.cancel_token.clone(),
            )
            .await;

            if let Err(e) = result {
                tracing::debug!(
                    "Remote tunnel {tunnel_id}: connection from {originator_address}:{originator_port} ended with error: {e}"
                );
            }
        }
        Err(e) => {
            tracing::debug!(
                "Remote tunnel {tunnel_id}: failed to connect to local target {target_host}:{target_port}: {e}"
            );
            // Close the SSH channel — target not reachable
            let _ = channel.eof().await;
        }
    }

    // Decrement active connections (saturating to avoid u32 underflow)
    let conn_count = atomic_saturating_sub(&entry.active_connections, 1);
    let _ = entry.on_event.send(TunnelEvent::StateChanged {
        tunnel_id,
        state: TunnelState::Active {
            connections: conn_count,
        },
    });
}

// ─── Atomic Helpers ─────────────────────────────────────

/// Decrement an AtomicU32 with saturating subtraction (never wraps below 0).
///
/// `fetch_sub(1)` on an AtomicU32 wraps to u32::MAX when the counter is already 0.
/// This can happen if a tunnel connection closes after the tunnel was already stopped.
/// We use an explicit CAS loop (portable across toolchains: `fetch_update` is
/// deprecated on newer Rust and `try_update` is unstable on older Rust) to
/// guarantee the counter stays at 0 minimum.
///
/// Returns the new value after decrement (saturated at 0).
fn atomic_saturating_sub(counter: &AtomicU32, val: u32) -> u32 {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.saturating_sub(val);
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(actual) => current = actual,
        }
    }
}

// ─── Bidirectional Proxy ────────────────────────────────

/// Proxy data bidirectionally between a TCP stream and an SSH channel.
/// Used by both local and remote forwarding.
///
/// `bytes_in_counter` tracks data flowing from SSH channel → TCP socket (received).
/// `bytes_out_counter` tracks data flowing from TCP socket → SSH channel (sent).
async fn proxy_bidirectional(
    mut tcp_stream: TcpStream,
    mut channel: russh::Channel<Msg>,
    tunnel_id: TunnelId,
    bytes_in_counter: &AtomicU64,
    bytes_out_counter: &AtomicU64,
    cancel: CancellationToken,
) -> Result<(), AppError> {
    let mut buf = vec![0u8; 65536];
    let mut stream_closed = false;
    let mut channel_closed = false;

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::debug!("Tunnel {tunnel_id}: proxy cancelled");
                let _ = channel.eof().await;
                break;
            }

            // Read from TCP socket → write to SSH channel (outbound)
            read_result = tcp_stream.read(&mut buf), if !stream_closed => {
                match read_result {
                    Ok(0) => {
                        // TCP socket closed
                        stream_closed = true;
                        let _ = channel.eof().await;
                        if channel_closed {
                            break;
                        }
                    }
                    Ok(n) => {
                        bytes_out_counter.fetch_add(n as u64, Ordering::Relaxed);
                        if let Err(e) = channel.data(&buf[..n]).await {
                            tracing::debug!("Tunnel {tunnel_id}: channel write error: {e}");
                            break;
                        }
                    }
                    Err(e) => {
                        tracing::debug!("Tunnel {tunnel_id}: tcp read error: {e}");
                        let _ = channel.eof().await;
                        break;
                    }
                }
            }

            // Read from SSH channel → write to TCP socket (inbound)
            msg = channel.wait(), if !channel_closed => {
                match msg {
                    Some(ChannelMsg::Data { ref data }) => {
                        bytes_in_counter.fetch_add(data.len() as u64, Ordering::Relaxed);
                        if let Err(e) = tcp_stream.write_all(data).await {
                            tracing::debug!("Tunnel {tunnel_id}: tcp write error: {e}");
                            break;
                        }
                    }
                    Some(ChannelMsg::Eof) => {
                        channel_closed = true;
                        let _ = tcp_stream.shutdown().await;
                        if stream_closed {
                            break;
                        }
                    }
                    Some(ChannelMsg::WindowAdjusted { .. }) => {
                        // Ignore flow control messages
                    }
                    Some(_) => {
                        // Ignore other channel messages
                    }
                    None => {
                        // Channel dropped
                        let _ = tcp_stream.shutdown().await;
                        break;
                    }
                }
            }
        }
    }

    Ok(())
}

const MAX_DYNAMIC_CONNECTIONS: usize = 64;
const SOCKS5_PHASE_TIMEOUT: Duration = Duration::from_secs(10);

async fn run_socks5_phase<T>(
    cancel: &CancellationToken,
    phase: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = tokio::time::timeout(SOCKS5_PHASE_TIMEOUT, phase) => result.ok(),
    }
}

/// Keep the count and semaphore slot tied to the connection's lifetime.
struct DynamicConnection {
    tunnel_id: TunnelId,
    counter: Arc<AtomicU32>,
    on_event: TauriChannel<TunnelEvent>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for DynamicConnection {
    fn drop(&mut self) {
        let connections = atomic_saturating_sub(&self.counter, 1);
        let _ = self.on_event.send(TunnelEvent::StateChanged {
            tunnel_id: self.tunnel_id,
            state: TunnelState::Active { connections },
        });
    }
}

/// Start a dynamic port forward (-D style / SOCKS5 proxy).
///
/// Binds a local SOCKS5 listener on `config.bind_host:config.bind_port`.
/// For each incoming connection, performs the RFC 1928 SOCKS5 handshake to learn
/// the target host/port, then opens `channel_open_direct_tcpip` and proxies data.
///
/// `config.target_host` and `config.target_port` are NOT used — the target is
/// determined per-connection from the SOCKS5 CONNECT request.
pub fn start_dynamic_forward(
    sessions: SharedSessions,
    session_id: SessionId,
    config: &TunnelConfig,
    session_cancel: CancellationToken,
    on_event: TauriChannel<TunnelEvent>,
) -> (TunnelHandle, ListenerStartup) {
    use crate::ssh::socks5;

    let tunnel_id = config.id;
    let tunnel_cancel = session_cancel.child_token();
    let active_connections = Arc::new(AtomicU32::new(0));
    let bytes_in = Arc::new(AtomicU64::new(0));
    let bytes_out = Arc::new(AtomicU64::new(0));

    let bind_host = resolve_bind_host(&config.bind_host);
    if !is_loopback_bind(&bind_host) {
        tracing::warn!(
            "Dynamic tunnel {tunnel_id}: binding SOCKS5 proxy to non-loopback address '{bind_host}'. \
             This allows ANY local process to tunnel arbitrary connections through the SSH session \
             to the remote network. Bind 127.0.0.1 to restrict access to this machine only."
        );
    }

    let bind_port = config.bind_port;
    let (ready, wait_ready) = oneshot::channel();
    let (publish, published) = oneshot::channel();

    let cancel = tunnel_cancel.clone();
    let conns = active_connections.clone();
    let bytes_in_clone = bytes_in.clone();
    let bytes_out_clone = bytes_out.clone();
    let event_channel = on_event.clone();

    let task = tokio::spawn(async move {
        let Some(listener) =
            prepare_listener(&bind_host, bind_port, &cancel, ready, published).await
        else {
            return;
        };
        tracing::info!("Dynamic (SOCKS5) tunnel {tunnel_id}: listening on {bind_host}:{bind_port}");
        let slots = Arc::new(Semaphore::new(MAX_DYNAMIC_CONNECTIONS));
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    tracing::info!("Dynamic tunnel {tunnel_id}: cancelled, stopping listener");
                    break;
                }
                accept_result = async {
                    // Wait for capacity before accepting, leaving extra clients in the TCP backlog.
                    let permit = slots.clone().acquire_owned().await.expect("connection semaphore is never closed");
                    listener.accept().await.map(|(stream, peer_addr)| (stream, peer_addr, permit))
                } => {
                    match accept_result {
                        Ok((stream, peer_addr, permit)) => {
                            let conn_count = conns.fetch_add(1, Ordering::Relaxed) + 1;
                            tracing::debug!(
                                "Dynamic tunnel {tunnel_id}: accepted connection from {peer_addr} (active: {conn_count})"
                            );

                            let _ = event_channel.send(TunnelEvent::StateChanged {
                                tunnel_id,
                                state: TunnelState::Active { connections: conn_count },
                            });

                            let connection = DynamicConnection {
                                tunnel_id,
                                counter: conns.clone(),
                                on_event: event_channel.clone(),
                                _permit: permit,
                            };
                            let sessions_clone = sessions.clone();
                            let bytes_in_inner = bytes_in_clone.clone();
                            let bytes_out_inner = bytes_out_clone.clone();
                            let cancel_inner = cancel.clone();

                            tokio::spawn(async move {
                                let _connection = connection;
                                // ── SOCKS5 handshake ───────────────────────
                                // Split the TcpStream so we can borrow reader and writer
                                // separately for the SOCKS5 handshake phases. After the
                                // handshake, the halves are reunited for proxy_bidirectional.
                                let (mut read_half, mut write_half) = stream.into_split();

                                // Phase 1: method negotiation
                                let Some(method_result) = run_socks5_phase(
                                    &cancel_inner,
                                    socks5::negotiate_method(&mut read_half, &mut write_half),
                                ).await else {
                                    tracing::debug!("Dynamic tunnel {tunnel_id}: SOCKS5 negotiation cancelled or timed out for {peer_addr}");
                                    return;
                                };
                                if let Err(e) = method_result {
                                    tracing::debug!(
                                        "Dynamic tunnel {tunnel_id}: SOCKS5 negotiation failed from {peer_addr}: {e}"
                                    );
                                    return;
                                }

                                // Phase 2: read CONNECT request (read-half only)
                                let Some(request_result) = run_socks5_phase(
                                    &cancel_inner,
                                    socks5::read_connect_request(&mut read_half),
                                ).await else {
                                    tracing::debug!("Dynamic tunnel {tunnel_id}: SOCKS5 CONNECT read cancelled or timed out for {peer_addr}");
                                    return;
                                };
                                let connect_req = match request_result {
                                    Ok(req) => req,
                                    Err(socks5::Socks5Error::UnsupportedCommand(cmd)) => {
                                        tracing::debug!(
                                            "Dynamic tunnel {tunnel_id}: unsupported SOCKS5 CMD {cmd:#04x} from {peer_addr}"
                                        );
                                        let _ = socks5::send_error_reply(&mut write_half, socks5::rep::COMMAND_NOT_SUPPORTED).await;
                                        return;
                                    }
                                    Err(socks5::Socks5Error::UnsupportedAddressType(atyp)) => {
                                        tracing::debug!(
                                            "Dynamic tunnel {tunnel_id}: unsupported SOCKS5 ATYP {atyp:#04x} from {peer_addr}"
                                        );
                                        let _ = socks5::send_error_reply(&mut write_half, socks5::rep::ADDRESS_TYPE_NOT_SUPPORTED).await;
                                        return;
                                    }
                                    Err(e) => {
                                        tracing::debug!(
                                            "Dynamic tunnel {tunnel_id}: SOCKS5 request parse error from {peer_addr}: {e}"
                                        );
                                        let _ = socks5::send_error_reply(&mut write_half, socks5::rep::GENERAL_FAILURE).await;
                                        return;
                                    }
                                };

                                // Phase 3: clone the handle under the map lock, then open the SSH channel.
                                let ssh_handle = {
                                    let sessions = sessions_clone.lock().await;
                                    match sessions.get(&session_id) {
                                        None => Err("session not found"),
                                        Some(session) => session.ssh_handle.clone().ok_or("no SSH handle"),
                                    }
                                };
                                let ssh_handle = match ssh_handle {
                                    Ok(ssh) => ssh,
                                    Err(e) => {
                                        tracing::error!("Dynamic tunnel {tunnel_id}: {e}");
                                        let _ = socks5::send_error_reply(&mut write_half, socks5::rep::GENERAL_FAILURE).await;
                                        return;
                                    }
                                };
                                let channel_result = with_ssh_read(&ssh_handle, &cancel_inner, SSH_REQUEST_TIMEOUT, async |ssh: &crate::state::SshHandle| {
                                    ssh.channel_open_direct_tcpip(
                                        connect_req.host.as_str(),
                                        u32::from(connect_req.port),
                                        peer_addr.ip().to_string(),
                                        u32::from(peer_addr.port()),
                                    ).await.map_err(AppError::Ssh)
                                }).await;

                                match channel_result {
                                    Ok(channel) => {
                                        // Phase 4: send SOCKS5 success reply
                                        if let Err(e) = socks5::send_success_reply(&mut write_half).await {
                                            tracing::debug!(
                                                "Dynamic tunnel {tunnel_id}: failed to send success reply to {peer_addr}: {e}"
                                            );
                                        } else {
                                            // Reunite the split halves for proxy_bidirectional
                                            match read_half.reunite(write_half) {
                                                Ok(stream) => {
                                                    let result = proxy_bidirectional(
                                                        stream,
                                                        channel,
                                                        tunnel_id,
                                                        &bytes_in_inner,
                                                        &bytes_out_inner,
                                                        cancel_inner,
                                                    )
                                                    .await;

                                                    if let Err(e) = result {
                                                        tracing::debug!(
                                                            "Dynamic tunnel {tunnel_id}: connection from {peer_addr} ended with error: {e}"
                                                        );
                                                    }
                                                }
                                                Err(_) => {
                                                    // Should never happen — halves are from the same stream
                                                    tracing::error!(
                                                        "Dynamic tunnel {tunnel_id}: failed to reunite stream halves"
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        tracing::debug!(
                                            "Dynamic tunnel {tunnel_id}: failed to open direct-tcpip channel to {}:{}: {e}",
                                            connect_req.host, connect_req.port
                                        );
                                        let _ = socks5::send_error_reply(&mut write_half, socks5::rep::GENERAL_FAILURE).await;
                                    }
                                }
                            });
                        }
                        Err(e) => {
                            tracing::error!("Dynamic tunnel {tunnel_id}: accept error: {e}");
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        }
                    }
                }
            }
        }
    });

    (
        TunnelHandle {
            id: tunnel_id,
            config: config.clone(),
            state: TunnelState::Starting,
            cancel_token: tunnel_cancel,
            task: Some(ListenerTask::new(task)),
            bytes_in,
            bytes_out,
            active_connections: Some(active_connections),
        },
        ListenerStartup {
            ready: wait_ready,
            publish,
        },
    )
}

async fn request_remote_cancel<H: russh::client::Handler>(
    ssh: &tokio::sync::RwLock<russh::client::Handle<H>>,
    config: &TunnelConfig,
    session_cancel: &CancellationToken,
    limit: Duration,
) -> Result<(), AppError> {
    with_ssh_read(ssh, session_cancel, limit, async |ssh| {
        ssh.cancel_tcpip_forward(&config.bind_host, u32::from(config.bind_port))
            .await
            .map_err(AppError::Ssh)
    })
    .await
}

/// Cancel a confirmed remote forward using its effective (possibly assigned)
/// port. The caller serializes this with starts using the forwarding transaction lock.
pub(crate) async fn cancel_remote_forward<H: russh::client::Handler>(
    ssh: &tokio::sync::RwLock<russh::client::Handle<H>>,
    config: &TunnelConfig,
    owner: &Arc<AtomicU64>,
    registry: &RemoteForwardRegistry,
    session_cancel: &CancellationToken,
    limit: Duration,
) {
    if let Err(error) = request_remote_cancel(ssh, config, session_cancel, limit).await {
        tracing::warn!("Tunnel {}: cancel_tcpip_forward failed: {error}", config.id);
    }
    let key = RemoteForwardKey {
        address: config.bind_host.clone(),
        port: u32::from(config.bind_port),
    };
    let mut registry = registry.lock().await;
    if registry
        .get(&key)
        .is_some_and(|entry| Arc::ptr_eq(&entry.bytes_in, owner))
    {
        registry.remove(&key);
    }
}

#[cfg(test)]
async fn stop_tunnel(handle: &mut TunnelHandle) {
    handle.cancel_token.cancel();
    if let Some(task) = handle.task.take() {
        task.wait().await.unwrap();
    }
    handle.state = TunnelState::Stopped;
}

// ─── Remote Forward Registry ────────────────────────────
//
// Shared between tunnel.rs and handler.rs. The handler needs to look up
// which remote forward an incoming forwarded_tcpip channel belongs to.

/// Key for the remote forward registry — matches on address:port.
#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub struct RemoteForwardKey {
    pub address: String,
    pub port: u32,
}

/// Entry in the remote forward registry — contains all info needed
/// to handle incoming connections for a specific remote forward.
pub struct RemoteForwardEntry {
    pub tunnel_id: TunnelId,
    pub target_host: String,
    pub target_port: u16,
    pub active_connections: Arc<AtomicU32>,
    pub bytes_in: Arc<AtomicU64>,
    pub bytes_out: Arc<AtomicU64>,
    pub cancel_token: CancellationToken,
    pub on_event: TauriChannel<TunnelEvent>,
}

// Allow cloning for spawning into tasks
impl Clone for RemoteForwardEntry {
    fn clone(&self) -> Self {
        Self {
            tunnel_id: self.tunnel_id,
            target_host: self.target_host.clone(),
            target_port: self.target_port,
            active_connections: self.active_connections.clone(),
            bytes_in: self.bytes_in.clone(),
            bytes_out: self.bytes_out.clone(),
            cancel_token: self.cancel_token.clone(),
            on_event: self.on_event.clone(),
        }
    }
}

/// Type alias for the shared remote forward registry
pub type RemoteForwardRegistry = Arc<Mutex<HashMap<RemoteForwardKey, RemoteForwardEntry>>>;

/// Create a new empty remote forward registry
pub fn new_remote_forward_registry() -> RemoteForwardRegistry {
    Arc::new(Mutex::new(HashMap::new()))
}

// ─── Tunnel Info (serializable summary for frontend) ────

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelInfo {
    pub config: TunnelConfig,
    pub state: TunnelState,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub active_connections: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::TunnelType;
    use russh::{client, keys, server};
    use tokio::sync::{mpsc, RwLock};

    const REMOTE_TEST_LIMIT: Duration = Duration::from_millis(100);
    const REMOTE_TEST_DEADLINE: Duration = Duration::from_secs(3);
    const STALLED_PORT: u16 = 24001;
    const ASSIGNED_PORT: u16 = 24002;
    const SIBLING_PORT: u16 = 24003;

    #[derive(Clone, Debug, PartialEq)]
    enum ForwardRequest {
        Start(String, u32),
        Cancel(String, u32),
    }

    struct ForwardServer {
        stalled: Option<ForwardRequest>,
        release: oneshot::Receiver<()>,
        requests: mpsc::UnboundedSender<ForwardRequest>,
    }

    impl ForwardServer {
        async fn request(&mut self, request: ForwardRequest) {
            let stall = self.stalled.as_ref() == Some(&request);
            self.requests.send(request).unwrap();
            if stall {
                self.stalled = None;
                // Hold the reply past the deadline, then allow late replies
                // and other SSH traffic to run through the same transport.
                let _ = (&mut self.release).await;
            }
        }
    }

    impl server::Handler for ForwardServer {
        type Error = russh::Error;

        async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
            Ok(server::Auth::Accept)
        }

        async fn tcpip_forward(
            &mut self,
            host: &str,
            port: &mut u32,
            _: &mut server::Session,
        ) -> Result<bool, Self::Error> {
            self.request(ForwardRequest::Start(host.into(), *port))
                .await;
            if *port == 0 {
                *port = u32::from(ASSIGNED_PORT);
            }
            Ok(true)
        }

        async fn cancel_tcpip_forward(
            &mut self,
            host: &str,
            port: u32,
            _: &mut server::Session,
        ) -> Result<bool, Self::Error> {
            self.request(ForwardRequest::Cancel(host.into(), port))
                .await;
            Ok(true)
        }

        async fn channel_open_session(
            &mut self,
            _: russh::Channel<server::Msg>,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            reply.accept().await;
            Ok(())
        }
    }

    struct ForwardClient(keys::PublicKey, crate::ssh::handler::SshClientHandler);

    impl client::Handler for ForwardClient {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            key: &keys::PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            crate::ssh::known_hosts::verify_fixture_key(key, &self.0)
        }

        async fn server_channel_open_forwarded_tcpip(
            &mut self,
            channel: russh::Channel<Msg>,
            host: &str,
            port: u32,
            origin: &str,
            origin_port: u32,
            reply: client::ChannelOpenHandle,
            session: &mut client::Session,
        ) -> Result<(), Self::Error> {
            self.1
                .server_channel_open_forwarded_tcpip(
                    channel,
                    host,
                    port,
                    origin,
                    origin_port,
                    reply,
                    session,
                )
                .await
        }
    }

    struct ForwardTest {
        ssh: RwLock<client::Handle<ForwardClient>>,
        server: server::Handle,
        registry: RemoteForwardRegistry,
        requests: mpsc::UnboundedReceiver<ForwardRequest>,
        release: Option<oneshot::Sender<()>>,
        session_cancel: CancellationToken,
    }

    impl ForwardTest {
        async fn new(stalled: Option<ForwardRequest>) -> Self {
            let key =
                keys::PrivateKey::random(&mut ssh_rand::rng(), keys::Algorithm::Ed25519).unwrap();
            let (handler, _, _, registry, _) =
                crate::ssh::handler::SshClientHandler::new("test.invalid".into(), 22);
            let client = ForwardClient(key.public_key().clone(), handler);
            let config = server::Config {
                keys: vec![key],
                ..Default::default()
            };
            let (client_io, server_io) = tokio::io::duplex(64 * 1024);
            let (release, wait) = oneshot::channel();
            let (requests_tx, requests) = mpsc::unbounded_channel();
            let server = ForwardServer {
                stalled,
                release: wait,
                requests: requests_tx,
            };
            let (ssh, server) = tokio::time::timeout(REMOTE_TEST_DEADLINE, async {
                let (server, ssh) = tokio::join!(
                    server::run_stream(Arc::new(config), server_io, server),
                    client::connect_stream(Arc::default(), client_io, client),
                );
                let mut ssh = ssh.unwrap();
                assert!(ssh.authenticate_none("test").await.unwrap().success());
                (RwLock::new(ssh), server.unwrap().handle())
            })
            .await
            .expect("in-memory SSH handshake timed out");
            Self {
                ssh,
                server,
                registry,
                requests,
                release: Some(release),
                session_cancel: CancellationToken::new(),
            }
        }

        async fn start(
            &self,
            config: &TunnelConfig,
            limit: Duration,
        ) -> Result<TunnelHandle, AppError> {
            start_remote_forward(
                &self.ssh,
                config,
                &self.session_cancel,
                &self.session_cancel.child_token(),
                limit,
            )
            .await
            .map_err(AppError::from)
        }

        async fn register(&self, handle: &TunnelHandle) {
            register_remote_forward(
                &mut *self.registry.lock().await,
                handle,
                TauriChannel::new(|_| Ok(())),
            );
        }

        async fn start_sibling(&mut self) -> (TunnelHandle, TcpListener) {
            let target = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let mut config = remote_config(SIBLING_PORT);
            config.target_host = "127.0.0.1".into();
            config.target_port = target.local_addr().unwrap().port();
            let handle = self.start(&config, REMOTE_TEST_DEADLINE).await.unwrap();
            self.expect_request(ForwardRequest::Start(config.bind_host, SIBLING_PORT.into()))
                .await;
            self.register(&handle).await;
            (handle, target)
        }

        async fn expect_request(&mut self, expected: ForwardRequest) {
            assert_eq!(
                tokio::time::timeout(REMOTE_TEST_DEADLINE, self.requests.recv())
                    .await
                    .unwrap(),
                Some(expected)
            );
        }

        async fn assert_sibling_works(&self, sibling: TunnelHandle, target: TcpListener) {
            assert!(
                !sibling.cancel_token.is_cancelled(),
                "timeout cancelled another tunnel"
            );
            tokio::time::timeout(REMOTE_TEST_DEADLINE, async {
                let channel = self
                    .server
                    .channel_open_forwarded_tcpip(
                        &sibling.config.bind_host,
                        SIBLING_PORT.into(),
                        "127.0.0.1",
                        12345,
                    )
                    .await
                    .unwrap();
                channel.data(&b"a"[..]).await.unwrap();
                let (mut stream, _) = target.accept().await.unwrap();
                assert_eq!(stream.read_u8().await.unwrap(), b'a');
            })
            .await
            .expect("another remote tunnel could not forward data after the timeout");
        }

        async fn assert_reader_works(&self) {
            assert!(
                !self.session_cancel.is_cancelled(),
                "forward timeout cancelled the session"
            );
            with_ssh_read(
                &self.ssh,
                &self.session_cancel,
                REMOTE_TEST_DEADLINE,
                async |ssh| ssh.channel_open_session().await.map_err(AppError::Ssh),
            )
            .await
            .expect("SSH reader could not open a channel after the timeout");
        }
    }

    fn remote_config(port: u16) -> TunnelConfig {
        forwarding_config(TunnelType::Remote, ([127, 0, 0, 1], port).into())
    }

    async fn check_start_timeout(port: u16) {
        let config = remote_config(port);
        let request = ForwardRequest::Start(config.bind_host.clone(), port.into());
        let mut fixture = ForwardTest::new(Some(request.clone())).await;
        let (sibling, target) = fixture.start_sibling().await;

        let result = tokio::time::timeout(
            REMOTE_TEST_DEADLINE,
            fixture.start(&config, REMOTE_TEST_LIMIT),
        )
        .await
        .expect("remote start (including best-effort cleanup) was not bounded");
        let error = result
            .err()
            .expect("timed-out forward must not become active");
        assert!(
            !fixture.session_cancel.is_cancelled(),
            "start timeout cancelled the session"
        );
        fixture.release.take().unwrap().send(()).unwrap();
        fixture.expect_request(request).await;
        if port == 0 {
            assert_eq!(error.to_string(), "Tunnel error: Remote port forward timed out; the server-side listener may remain until disconnect.");
        } else {
            assert_eq!(error.to_string(), "Connection timeout");
            fixture
                .expect_request(ForwardRequest::Cancel(
                    config.bind_host.clone(),
                    port.into(),
                ))
                .await;
        }
        fixture.assert_reader_works().await;
        fixture.assert_sibling_works(sibling, target).await;
        // The channel opens fence previous requests on the transport: there
        // were no extra cancels (in particular, none for port zero).
        assert!(matches!(
            fixture.requests.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn t4d_fixed_port_start_timeout_cancels_only_the_requested_forward() {
        check_start_timeout(STALLED_PORT).await;
    }

    #[tokio::test]
    async fn t4d_assigned_port_start_timeout_warns_without_cancelling() {
        check_start_timeout(0).await;
    }

    #[tokio::test]
    async fn t4d_cancel_timeout_leaves_session_and_other_tunnels_alive() {
        let config = remote_config(STALLED_PORT);
        let mut fixture = ForwardTest::new(Some(ForwardRequest::Cancel(
            config.bind_host.clone(),
            STALLED_PORT.into(),
        )))
        .await;
        let (sibling, target) = fixture.start_sibling().await;
        let handle = fixture.start(&config, REMOTE_TEST_DEADLINE).await.unwrap();
        fixture
            .expect_request(ForwardRequest::Start(
                config.bind_host.clone(),
                STALLED_PORT.into(),
            ))
            .await;
        fixture.register(&handle).await;
        tokio::time::timeout(
            REMOTE_TEST_DEADLINE,
            cancel_remote_forward(
                &fixture.ssh,
                &handle.config,
                &handle.bytes_in,
                &fixture.registry,
                &fixture.session_cancel,
                REMOTE_TEST_LIMIT,
            ),
        )
        .await
        .expect("remote cancellation was not bounded");
        assert!(
            !fixture.session_cancel.is_cancelled(),
            "cancel timeout cancelled the session"
        );
        fixture.release.take().unwrap().send(()).unwrap();
        fixture
            .expect_request(ForwardRequest::Cancel(
                config.bind_host,
                STALLED_PORT.into(),
            ))
            .await;
        fixture.assert_reader_works().await;
        fixture.assert_sibling_works(sibling, target).await;
    }

    #[tokio::test]
    async fn t4d_preserves_successful_start_and_cancel_on_assigned_port() {
        let mut fixture = ForwardTest::new(None).await;
        let handle = fixture
            .start(&remote_config(0), REMOTE_TEST_DEADLINE)
            .await
            .unwrap();
        assert_eq!(handle.config.bind_port, ASSIGNED_PORT);
        assert_eq!(handle.state, TunnelState::Active { connections: 0 });
        fixture
            .expect_request(ForwardRequest::Start(handle.config.bind_host.clone(), 0))
            .await;
        fixture.register(&handle).await;
        cancel_remote_forward(
            &fixture.ssh,
            &handle.config,
            &handle.bytes_in,
            &fixture.registry,
            &fixture.session_cancel,
            REMOTE_TEST_DEADLINE,
        )
        .await;
        fixture
            .expect_request(ForwardRequest::Cancel(
                handle.config.bind_host,
                ASSIGNED_PORT.into(),
            ))
            .await;
        fixture.assert_reader_works().await;
    }

    fn forwarding_config(tunnel_type: TunnelType, addr: std::net::SocketAddr) -> TunnelConfig {
        TunnelConfig {
            id: uuid::Uuid::new_v4(),
            tunnel_type,
            bind_host: addr.ip().to_string(),
            bind_port: addr.port(),
            target_host: "localhost".into(),
            target_port: 80,
            label: None,
        }
    }

    async fn publish_test_listener(
        (mut handle, startup): (TunnelHandle, ListenerStartup),
    ) -> TunnelHandle {
        startup.ready.await.unwrap().unwrap();
        handle.state = TunnelState::Active { connections: 0 };
        startup.publish.send(()).unwrap();
        handle
    }

    async fn dynamic_test_listener(addr: std::net::SocketAddr) -> TunnelHandle {
        publish_test_listener(start_dynamic_forward(
            Arc::default(),
            uuid::Uuid::nil(),
            &forwarding_config(TunnelType::Dynamic, addr),
            CancellationToken::new(),
            TauriChannel::new(|_| Ok(())),
        ))
        .await
    }

    async fn dynamic_loopback() -> (TunnelHandle, std::net::SocketAddr) {
        let probe = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);
        (dynamic_test_listener(addr).await, addr)
    }

    async fn expect_eof(stream: &mut TcpStream, within: Duration) {
        assert_eq!(
            tokio::time::timeout(within, stream.read(&mut [0]))
                .await
                .expect("pending SOCKS5 handshake was not closed")
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn t4_socks_timeout_in_both_read_phases() {
        let (mut tunnel, addr) = dynamic_loopback().await;
        let mut greeting = TcpStream::connect(addr).await.unwrap();
        greeting.write_all(&[5]).await.unwrap();
        let mut request = TcpStream::connect(addr).await.unwrap();
        request.write_all(&[5, 1, 0]).await.unwrap();
        let mut method = [0; 2];
        request.read_exact(&mut method).await.unwrap();
        assert_eq!(method, [5, 0]);
        request.write_all(&[5, 1]).await.unwrap();

        let deadline = Duration::from_secs(12);
        tokio::join!(
            expect_eof(&mut greeting, deadline),
            expect_eof(&mut request, deadline)
        );
        assert_eq!(
            tunnel
                .active_connections
                .as_ref()
                .unwrap()
                .load(Ordering::Relaxed),
            0
        );
        stop_tunnel(&mut tunnel).await;
    }

    #[tokio::test]
    async fn t4_socks_stop_closes_pending_handshakes() {
        let (mut tunnel, addr) = dynamic_loopback().await;
        let mut greeting = TcpStream::connect(addr).await.unwrap();
        let mut request = TcpStream::connect(addr).await.unwrap();
        request.write_all(&[5, 1, 0]).await.unwrap();
        let mut method = [0; 2];
        request.read_exact(&mut method).await.unwrap();
        assert_eq!(method, [5, 0]);
        assert_eq!(
            tunnel
                .active_connections
                .as_ref()
                .unwrap()
                .load(Ordering::Relaxed),
            2
        );

        stop_tunnel(&mut tunnel).await;
        let deadline = Duration::from_secs(1);
        tokio::join!(
            expect_eof(&mut greeting, deadline),
            expect_eof(&mut request, deadline)
        );
        assert_eq!(
            tunnel
                .active_connections
                .as_ref()
                .unwrap()
                .load(Ordering::Relaxed),
            0
        );
    }

    #[tokio::test]
    async fn t4_socks_connection_limit_releases_a_slot() {
        let (mut tunnel, addr) = dynamic_loopback().await;
        let mut clients = Vec::new();
        let mut method = [0; 2];
        let deadline = Duration::from_secs(2);
        for _ in 0..64 {
            let mut client = TcpStream::connect(addr).await.unwrap();
            client.write_all(&[5, 1, 0]).await.unwrap();
            tokio::time::timeout(deadline, client.read_exact(&mut method))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(method, [5, 0]);
            clients.push(client);
        }
        let mut waiting = TcpStream::connect(addr).await.unwrap();
        waiting.write_all(&[5, 1, 0]).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), waiting.readable())
                .await
                .is_err()
        );
        assert_eq!(
            tunnel
                .active_connections
                .as_ref()
                .unwrap()
                .load(Ordering::Relaxed),
            64
        );

        drop(clients.pop());
        tokio::time::timeout(deadline, waiting.read_exact(&mut method))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(method, [5, 0]);
        assert_eq!(
            tunnel
                .active_connections
                .as_ref()
                .unwrap()
                .load(Ordering::Relaxed),
            64
        );
        stop_tunnel(&mut tunnel).await;
    }

    #[tokio::test]
    async fn t4_preserves_socks_unsupported_command_reply() {
        let (mut tunnel, addr) = dynamic_loopback().await;
        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(&[5, 1, 0]).await.unwrap();
        let deadline = Duration::from_secs(2);
        let mut method = [0; 2];
        tokio::time::timeout(deadline, client.read_exact(&mut method))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(method, [5, 0]);

        client.write_all(&[5, 2, 0, 1]).await.unwrap();
        let mut reply = [0; 10];
        tokio::time::timeout(deadline, client.read_exact(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, [5, 7, 0, 1, 0, 0, 0, 0, 0, 0]);
        expect_eof(&mut client, deadline).await;
        assert_eq!(
            tunnel
                .active_connections
                .as_ref()
                .unwrap()
                .load(Ordering::Relaxed),
            0
        );
        stop_tunnel(&mut tunnel).await;
    }

    async fn ipv6_loopback_addr() -> Option<std::net::SocketAddr> {
        match TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)).await {
            Ok(listener) => Some(listener.local_addr().unwrap()),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::Unsupported
                ) =>
            {
                eprintln!("Skipping IPv6 loopback: {error}");
                None
            }
            Err(error) => panic!("IPv6 loopback probe failed: {error}"),
        }
    }

    #[tokio::test]
    async fn t4_tunnels_bind_ipv6_loopback() {
        let Some(addr) = ipv6_loopback_addr().await else {
            return;
        };

        let mut local = publish_test_listener(start_local_forward(
            Arc::default(),
            uuid::Uuid::nil(),
            &forwarding_config(TunnelType::Local, addr),
            CancellationToken::new(),
            TauriChannel::new(|_| Ok(())),
        ))
        .await;
        TcpStream::connect(addr).await.unwrap();
        stop_tunnel(&mut local).await;
        // Reuse the same port: stopping awaits listener termination.
        let mut dynamic = dynamic_test_listener(addr).await;
        TcpStream::connect(addr).await.unwrap();
        stop_tunnel(&mut dynamic).await;
    }

    #[tokio::test]
    async fn t4_preserves_bracketed_ipv6_listeners() {
        let Some(addr) = ipv6_loopback_addr().await else {
            return;
        };
        let mut config = forwarding_config(TunnelType::Local, addr);
        config.bind_host = "[::1]".into();
        let mut local = publish_test_listener(start_local_forward(
            Arc::default(),
            uuid::Uuid::nil(),
            &config,
            CancellationToken::new(),
            TauriChannel::new(|_| Ok(())),
        ))
        .await;
        TcpStream::connect(addr).await.unwrap();
        stop_tunnel(&mut local).await;

        let addr = ipv6_loopback_addr().await.unwrap();
        config.tunnel_type = TunnelType::Dynamic;
        config.bind_port = addr.port();
        let mut dynamic = publish_test_listener(start_dynamic_forward(
            Arc::default(),
            uuid::Uuid::nil(),
            &config,
            CancellationToken::new(),
            TauriChannel::new(|_| Ok(())),
        ))
        .await;
        TcpStream::connect(addr).await.unwrap();
        stop_tunnel(&mut dynamic).await;
    }

    #[test]
    fn remote_forward_key_equality() {
        let k1 = RemoteForwardKey {
            address: "0.0.0.0".to_string(),
            port: 8080,
        };
        let k2 = RemoteForwardKey {
            address: "0.0.0.0".to_string(),
            port: 8080,
        };
        assert_eq!(k1, k2);
    }

    #[test]
    fn remote_forward_key_inequality() {
        let k1 = RemoteForwardKey {
            address: "0.0.0.0".to_string(),
            port: 8080,
        };
        let k2 = RemoteForwardKey {
            address: "0.0.0.0".to_string(),
            port: 9090,
        };
        assert_ne!(k1, k2);
    }

    #[test]
    fn tunnel_info_serializes() {
        let info = TunnelInfo {
            config: TunnelConfig {
                id: uuid::Uuid::nil(),
                tunnel_type: TunnelType::Local,
                bind_host: "127.0.0.1".to_string(),
                bind_port: 8080,
                target_host: "remote.host".to_string(),
                target_port: 80,
                label: Some("test".to_string()),
            },
            state: TunnelState::Active { connections: 3 },
            bytes_in: 1024,
            bytes_out: 2048,
            active_connections: 3,
        };
        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains("127.0.0.1"));
        assert!(json.contains("\"connections\":3"));
    }

    #[test]
    fn tunnel_state_serialization() {
        let stopped = TunnelState::Stopped;
        let json = serde_json::to_string(&stopped).unwrap();
        assert_eq!(json, "\"stopped\"");

        let active = TunnelState::Active { connections: 5 };
        let json = serde_json::to_string(&active).unwrap();
        assert!(json.contains("connections"));

        let error = TunnelState::Error {
            message: "port in use".to_string(),
        };
        let json = serde_json::to_string(&error).unwrap();
        assert!(json.contains("port in use"));
    }

    #[test]
    fn atomic_saturating_sub_normal_decrement() {
        let counter = AtomicU32::new(5);
        assert_eq!(atomic_saturating_sub(&counter, 1), 4);
        assert_eq!(counter.load(Ordering::Relaxed), 4);
        assert_eq!(atomic_saturating_sub(&counter, 1), 3);
        assert_eq!(counter.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn atomic_saturating_sub_at_zero_does_not_underflow() {
        let counter = AtomicU32::new(0);
        // This would wrap to u32::MAX with plain fetch_sub — must stay 0
        assert_eq!(atomic_saturating_sub(&counter, 1), 0);
        assert_eq!(counter.load(Ordering::Relaxed), 0);
        // Repeated calls still stay at 0
        assert_eq!(atomic_saturating_sub(&counter, 1), 0);
        assert_eq!(counter.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn atomic_saturating_sub_decrement_to_zero() {
        let counter = AtomicU32::new(1);
        assert_eq!(atomic_saturating_sub(&counter, 1), 0);
        assert_eq!(counter.load(Ordering::Relaxed), 0);
        // Next call saturates at 0
        assert_eq!(atomic_saturating_sub(&counter, 1), 0);
        assert_eq!(counter.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn atomic_saturating_sub_large_value() {
        let counter = AtomicU32::new(2);
        // Subtracting more than the current value saturates to 0
        assert_eq!(atomic_saturating_sub(&counter, 100), 0);
        assert_eq!(counter.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn resolve_bind_host_defaults_empty_to_loopback() {
        assert_eq!(resolve_bind_host(""), "127.0.0.1");
        assert_eq!(resolve_bind_host("   "), "127.0.0.1");
    }

    #[test]
    fn resolve_bind_host_preserves_explicit_values() {
        assert_eq!(resolve_bind_host("0.0.0.0"), "0.0.0.0");
        assert_eq!(resolve_bind_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(resolve_bind_host("192.168.1.5"), "192.168.1.5");
        // Surrounding whitespace is trimmed
        assert_eq!(resolve_bind_host("  192.168.1.5  "), "192.168.1.5");
    }

    #[test]
    fn is_loopback_bind_true_for_loopback_addresses() {
        assert!(is_loopback_bind("127.0.0.1"));
        assert!(is_loopback_bind("127.0.0.5"));
        assert!(is_loopback_bind("::1"));
        assert!(is_loopback_bind("localhost"));
    }

    #[test]
    fn is_loopback_bind_false_for_exposed_addresses() {
        assert!(!is_loopback_bind("0.0.0.0"));
        assert!(!is_loopback_bind("192.168.1.5"));
        assert!(!is_loopback_bind("::"));
        assert!(!is_loopback_bind(""));
    }
}

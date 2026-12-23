// ssh/terminal.rs — PTY terminal channel management
//
// Handles opening PTY channels, data streaming (input/output),
// terminal resize, and channel lifecycle.
//
// Architecture (H1 fix — mpsc command channel):
// - The reader task OWNS the SSH channel exclusively (no shared Mutex).
// - Write/resize/close operations send commands through an mpsc channel.
// - The reader task uses tokio::select! to listen for both SSH data and commands.
// - This eliminates Mutex contention — writes never block on the reader.

use tauri::ipc::Channel;
use tokio::sync::mpsc;

use crate::error::AppError;
use crate::ssh::exec::EXIT_STATUS_GRACE;
use crate::ssh::session::{open_ssh_channel, ssh_request, SSH_REQUEST_TIMEOUT};
use crate::state::{
    SharedSshHandle, TerminalChannelHandle, TerminalCommand, TerminalEvent, TerminalId,
};
use tokio_util::sync::CancellationToken;

/// Default terminal type for PTY requests
const TERM_TYPE: &str = "xterm-256color";

/// PTY terminal modes for interactive full-screen terminal apps.
///
/// Editors like vim/nano depend on the server receiving a sane TTY profile for
/// signals, canonical processing, echo, flow control, and line ending
/// translation. Relying on server defaults (`&[]`) can leave these modes in an
/// inconsistent state, which manifests as Esc/Ctrl keys not behaving correctly
/// or insert mode appearing "stuck".
const PTY_MODES: &[(russh::Pty, u32)] = &[
    (russh::Pty::ISIG, 1),
    (russh::Pty::ICANON, 1),
    (russh::Pty::ECHO, 1),
    (russh::Pty::ECHOE, 1),
    (russh::Pty::ECHOK, 1),
    (russh::Pty::ECHONL, 0),
    (russh::Pty::IEXTEN, 1),
    (russh::Pty::IXON, 1),
    (russh::Pty::IXOFF, 0),
    (russh::Pty::ICRNL, 1),
    (russh::Pty::INLCR, 0),
    (russh::Pty::IGNCR, 0),
    (russh::Pty::OPOST, 1),
    (russh::Pty::ONLCR, 1),
    (russh::Pty::CS8, 1),
    (russh::Pty::TTY_OP_ISPEED, 14_400),
    (russh::Pty::TTY_OP_OSPEED, 14_400),
];

/// Buffer size for the terminal command channel.
/// 256 is generous — each command is tiny (keystroke bytes or resize dimensions).
/// This avoids backpressure on the frontend even during burst typing.
const COMMAND_CHANNEL_SIZE: usize = 256;

const OUTPUT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(12);
const OUTPUT_CAP: usize = 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlushReason {
    Size,
    Deadline,
    Idle,
    Close,
}

impl FlushReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Size => "size",
            Self::Deadline => "deadline",
            Self::Idle => "idle",
            Self::Close => "close",
        }
    }
}

#[derive(Default)]
struct OutputBatcher {
    pending: Vec<u8>,
    next_flush: Option<tokio::time::Instant>,
    interactive: bool,
}

impl OutputBatcher {
    fn deadline(&self) -> Option<tokio::time::Instant> {
        self.next_flush.filter(|_| !self.pending.is_empty())
    }

    fn flush(
        &mut self,
        now: tokio::time::Instant,
        reason: FlushReason,
        send: &mut impl FnMut(Vec<u8>, FlushReason) -> bool,
    ) -> bool {
        if self.pending.is_empty() {
            return true;
        }
        self.next_flush = Some(now + OUTPUT_INTERVAL);
        send(std::mem::take(&mut self.pending), reason)
    }

    fn push(
        &mut self,
        now: tokio::time::Instant,
        mut bytes: &[u8],
        mut send: impl FnMut(Vec<u8>, FlushReason) -> bool,
    ) -> bool {
        if self.deadline().is_some_and(|deadline| now >= deadline)
            && !self.flush(now, FlushReason::Deadline, &mut send)
        {
            return false;
        }
        let immediate = self.interactive || self.next_flush.is_none_or(|deadline| now >= deadline);
        self.interactive = false;
        while !bytes.is_empty() {
            let take = bytes.len().min(OUTPUT_CAP - self.pending.len());
            self.pending.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.pending.len() == OUTPUT_CAP && !self.flush(now, FlushReason::Size, &mut send) {
                return false;
            }
        }
        !immediate || self.flush(now, FlushReason::Idle, &mut send)
    }
}

// ─── Open PTY ───────────────────────────────────────────

/// Open a PTY channel on an existing SSH session.
/// Returns a TerminalChannelHandle with the reader task already spawned.
///
/// This function:
/// 1. Opens an SSH session channel
/// 2. Requests a PTY with xterm-256color and the specified dimensions
/// 3. Starts a shell on the channel
/// 4. Spawns a background task that owns the channel and processes both
///    SSH output and incoming commands (write/resize/close)
pub async fn open_pty(
    ssh_handle: &SharedSshHandle,
    cancel: &CancellationToken,
    cols: u32,
    rows: u32,
    on_output: Channel<TerminalEvent>,
) -> Result<TerminalChannelHandle, AppError> {
    let terminal_id = uuid::Uuid::new_v4();

    // Open a session channel
    let channel = open_ssh_channel(ssh_handle, cancel).await?;
    let channel_id = channel.id();

    // Request PTY
    ssh_request(cancel, SSH_REQUEST_TIMEOUT, async {
        channel
            .request_pty(
                true, // interactive editors need PTY negotiation to succeed explicitly
                TERM_TYPE, cols, rows, 0, // pixel width (0 = let server decide)
                0, // pixel height
                PTY_MODES,
            )
            .await
            .map_err(AppError::Ssh)?;
        channel.request_shell(true).await.map_err(AppError::Ssh)
    })
    .await?;

    // Create the command channel
    let (command_tx, command_rx) = mpsc::channel::<TerminalCommand>(COMMAND_CHANNEL_SIZE);

    // Spawn the reader task — it OWNS the channel (no Arc<Mutex>)
    let reader_task = spawn_terminal_task(terminal_id, channel, command_rx, on_output);

    let handle = TerminalChannelHandle {
        id: terminal_id,
        channel_id,
        command_tx,
        reader_task: Some(reader_task),
        cols,
        rows,
    };

    Ok(handle)
}

/// Negotiate a PTY before requesting a shell on a phone channel.
#[cfg(all(desktop, unix))]
pub(crate) async fn request_phone_pty(
    channel: &mut russh::Channel<russh::client::Msg>,
    cols: u32,
    rows: u32,
) -> Result<(), AppError> {
    channel
        .request_pty(true, TERM_TYPE, cols, rows, 0, 0, PTY_MODES)
        .await?;
    wait_for_request_reply(channel).await
}

#[cfg(all(desktop, unix))]
pub(crate) async fn request_phone_shell(
    channel: &mut russh::Channel<russh::client::Msg>,
) -> Result<(), AppError> {
    channel.request_shell(true).await?;
    wait_for_request_reply(channel).await
}

#[cfg(all(desktop, unix))]
async fn wait_for_request_reply(
    channel: &mut russh::Channel<russh::client::Msg>,
) -> Result<(), AppError> {
    use russh::ChannelMsg;
    loop {
        let reason = match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => "SSH server rejected the channel request",
            Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                "SSH channel ended before replying to the request"
            }
            // russh delivers asynchronous flow-control notifications on the same stream.
            Some(ChannelMsg::WindowAdjusted { .. } | ChannelMsg::XonXoff { .. }) => continue,
            Some(_) => "Unexpected SSH channel message before the request reply",
        };
        return Err(AppError::Other(reason.into()));
    }
}

// ─── Terminal Task (reader + command processor) ─────────

/// Spawn the terminal task that owns the SSH channel exclusively.
///
/// Uses `tokio::select!` to multiplex between:
/// - SSH channel output (data from the remote shell)
/// - Command channel (write/resize/close from frontend)
///
/// This eliminates all Mutex contention — the channel is never shared.
fn spawn_terminal_task(
    terminal_id: TerminalId,
    mut channel: russh::Channel<russh::client::Msg>,
    mut command_rx: mpsc::Receiver<TerminalCommand>,
    on_output: Channel<TerminalEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        use russh::ChannelMsg;

        let diag_enabled = crate::terminal_diag_enabled();
        macro_rules! diag {
            ($($fields:tt)*) => {
                if diag_enabled {
                    tracing::info!(target: crate::TERMINAL_DIAG_LOG_TARGET, %terminal_id, $($fields)*);
                }
            };
        }
        let mut batch = OutputBatcher::default();
        let mut send_output = |data: Vec<u8>, reason: FlushReason| {
            let bytes = data.len();
            let sent = on_output.send(TerminalEvent::Output { data }).is_ok();
            diag!(
                event = "channel_batch",
                bytes,
                reason = reason.as_str(),
                result = if sent { "ok" } else { "err" },
            );
            sent
        };
        let mut waiting_for_status = false;
        let status_timer = tokio::time::sleep(EXIT_STATUS_GRACE);
        tokio::pin!(status_timer);
        let reason = loop {
            let deadline = batch.deadline();
            tokio::select! {
                _ = &mut status_timer, if waiting_for_status => {
                    break Some("Shell session ended".to_string());
                }
                _ = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => {
                    if !batch.flush(tokio::time::Instant::now(), FlushReason::Deadline, &mut send_output) {
                        break None;
                    }
                }
                // Branch 1: SSH channel output
                msg = channel.wait() => {
                    match msg {
                        Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                            diag!(event = "ssh_output", bytes = data.len());
                            if !batch.push(tokio::time::Instant::now(), &data, &mut send_output) {
                                tracing::debug!("Terminal output channel dropped for {terminal_id}");
                                break None;
                            }
                        }
                        Some(ChannelMsg::ExitStatus { exit_status }) => {
                            diag!(event = "ssh_exit_status", exit_status);
                            tracing::info!(
                                "Terminal {terminal_id} exited with status {exit_status}"
                            );
                            break Some(format!("Process exited with code {exit_status}"));
                        }
                        Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                            diag!(event = "ssh_exit_signal");
                            tracing::info!(
                                "Terminal {terminal_id} killed by signal: {signal_name:?}"
                            );
                            break Some(format!("Process killed by signal {signal_name:?}"));
                        }
                        Some(ChannelMsg::Eof) => {
                            diag!(event = "ssh_eof");
                            tracing::debug!("Terminal {terminal_id} EOF");
                            // OpenSSH may report the shell's status after output ends.
                            // Repeated EOF must not extend the wait.
                            if !waiting_for_status {
                                status_timer.as_mut().reset(tokio::time::Instant::now() + EXIT_STATUS_GRACE);
                                waiting_for_status = true;
                            }
                        }
                        Some(ChannelMsg::Close) | None if waiting_for_status => {
                            break Some("Shell session ended".to_string());
                        }
                        Some(ChannelMsg::Close) => {
                            diag!(event = "ssh_close");
                            tracing::debug!("Terminal {terminal_id} channel closed");
                            break Some("Channel closed".to_string());
                        }
                        None => {
                            // Channel stream ended
                            diag!(event = "ssh_stream_end");
                            tracing::debug!("Terminal {terminal_id} channel stream ended");
                            break Some("Connection lost".to_string());
                        }
                        Some(_) => {
                            // Ignore other message types (WindowAdjust, etc.)
                        }
                    }
                }

                // Branch 2: Commands from frontend (write/resize/close)
                cmd = command_rx.recv() => {
                    match cmd {
                        Some(TerminalCommand::Write(_) | TerminalCommand::Resize(..))
                            if waiting_for_status => {}
                        Some(TerminalCommand::Write(data)) => {
                            // Never schedule input behind the output timer; the response
                            // to this input also bypasses the current batch window.
                            batch.interactive = true;
                            let start_us = diag_enabled.then(|| {
                                let start_us = chrono::Utc::now().timestamp_micros();
                                diag!(event = "ssh_write_start", bytes = data.len(), start_us);
                                start_us
                            });
                            let result = channel.data(&data[..]).await;
                            if let Some(start_us) = start_us {
                                diag!(
                                    event = "ssh_write_end",
                                    bytes = data.len(),
                                    start_us,
                                    end_us = chrono::Utc::now().timestamp_micros(),
                                    result = match &result {
                                        Ok(()) => "ok",
                                        Err(russh::Error::SendError) => "err_send",
                                        Err(russh::Error::IO(_)) => "err_io",
                                        Err(_) => "err_other",
                                    },
                                );
                            }
                            if let Err(e) = result {
                                tracing::error!(
                                    "Terminal {terminal_id} write failed: {e}"
                                );
                                batch.flush(tokio::time::Instant::now(), FlushReason::Close, &mut send_output);
                                let _ = on_output.send(TerminalEvent::Error {
                                    message: format!("Write failed: {e}"),
                                });
                                break None;
                            }
                        }
                        Some(TerminalCommand::Resize(cols, rows)) => {
                            diag!(event = "pty_resize", cols, rows);
                            if let Err(e) = channel.window_change(cols, rows, 0, 0).await {
                                tracing::error!(
                                    "Terminal {terminal_id} resize failed: {e}"
                                );
                                // Keep the stream open; flush immediately before the control event.
                                batch.flush(tokio::time::Instant::now(), FlushReason::Idle, &mut send_output);
                                let _ = on_output.send(TerminalEvent::Error {
                                    message: format!("Resize failed: {e}"),
                                });
                            }
                        }
                        Some(TerminalCommand::Close) => {
                            diag!(event = "ssh_close_requested");
                            tracing::debug!("Terminal {terminal_id} close requested");
                            batch.flush(tokio::time::Instant::now(), FlushReason::Close, &mut send_output);
                            if !waiting_for_status {
                                if let Err(e) = channel.close().await {
                                    tracing::warn!(
                                        "Terminal {terminal_id} close error (may already be closed): {e}"
                                    );
                                }
                            }
                            break Some("Terminal closed by user".to_string());
                        }
                        None => {
                            // All senders dropped — terminal handle was dropped
                            diag!(event = "ssh_close_handle_dropped");
                            tracing::debug!(
                                "Terminal {terminal_id} command channel closed (handle dropped)"
                            );
                            batch.flush(tokio::time::Instant::now(), FlushReason::Close, &mut send_output);
                            if !waiting_for_status {
                                let _ = channel.close().await;
                            }
                            break Some("Terminal handle dropped".to_string());
                        }
                    }
                }
            }
        };
        if let Some(reason) = reason {
            if batch.flush(
                tokio::time::Instant::now(),
                FlushReason::Close,
                &mut send_output,
            ) {
                let _ = on_output.send(TerminalEvent::Closed { reason });
            }
        }
        if waiting_for_status {
            // EOF alone leaves the channel open. Do not let cleanup hold up the event.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), channel.close()).await;
        }
        tracing::debug!("Terminal {terminal_id} task exiting");
    })
}

// ─── Write Data ─────────────────────────────────────────

/// Send raw bytes (keystrokes) to a terminal channel via the command channel.
/// This never blocks on the reader — it sends through mpsc and returns immediately.
pub async fn write_data(
    command_tx: &mpsc::Sender<TerminalCommand>,
    data: &[u8],
) -> Result<(), AppError> {
    command_tx
        .send(TerminalCommand::Write(data.to_vec()))
        .await
        .map_err(|_| AppError::Other("Terminal channel closed".to_string()))?;
    Ok(())
}

// ─── Resize PTY ─────────────────────────────────────────

/// Send a window-change (resize) request to a terminal channel via the command channel.
pub async fn resize_pty(
    command_tx: &mpsc::Sender<TerminalCommand>,
    cols: u32,
    rows: u32,
) -> Result<(), AppError> {
    command_tx
        .send(TerminalCommand::Resize(cols, rows))
        .await
        .map_err(|_| AppError::Other("Terminal channel closed".to_string()))?;
    Ok(())
}

// ─── Close Terminal ─────────────────────────────────────

/// Close a terminal by sending a Close command through the command channel.
/// The reader task will close the SSH channel and exit.
pub async fn close_terminal(command_tx: &mpsc::Sender<TerminalCommand>) -> Result<(), AppError> {
    // Use try_send for close — if the channel is full or closed, that's fine
    let _ = command_tx.try_send(TerminalCommand::Close);
    Ok(())
}

#[cfg(test)]
mod output_tests {
    use super::*;
    use std::{sync::Arc, time::Duration};
    use tokio::time::Instant;

    #[test]
    fn output_starts_immediately_then_combines_a_burst_at_the_deadline() {
        let mut batch = OutputBatcher::default();
        let start = Instant::now();
        let mut events = Vec::new();
        let mut send = |bytes, reason| {
            events.push((bytes, reason));
            true
        };
        batch.push(start, b"echo", &mut send);
        batch.push(start, b"one ", &mut send);
        batch.push(start, b"two", &mut send);
        batch.push(start + OUTPUT_INTERVAL, b"!", &mut send);
        assert_eq!(
            events,
            [
                (b"echo".to_vec(), FlushReason::Idle),
                (b"one two".to_vec(), FlushReason::Deadline),
            ],
        );
    }

    #[test]
    fn interactive_echo_and_close_flush_pending_bytes_in_order() {
        let mut batch = OutputBatcher::default();
        let start = Instant::now();
        let mut events = Vec::new();
        let mut send = |bytes, reason| {
            events.push((bytes, reason));
            true
        };
        batch.push(start, b"prompt", &mut send);
        batch.push(start, b"pending ", &mut send);
        assert_eq!(batch.deadline(), Some(start + OUTPUT_INTERVAL));
        batch.interactive = true;
        batch.push(start, b"typed", &mut send);
        assert_eq!(batch.deadline(), None);
        batch.push(start, b"tail", &mut send);
        batch.flush(start, FlushReason::Close, &mut send);
        assert_eq!(
            events,
            [
                (b"prompt".to_vec(), FlushReason::Idle),
                (b"pending typed".to_vec(), FlushReason::Idle),
                (b"tail".to_vec(), FlushReason::Close),
            ],
        );
    }

    struct TerminalPeer(mpsc::Sender<russh::Channel<russh::server::Msg>>);

    impl russh::server::Handler for TerminalPeer {
        type Error = russh::Error;

        async fn auth_none(&mut self, _: &str) -> Result<russh::server::Auth, Self::Error> {
            Ok(russh::server::Auth::Accept)
        }

        async fn channel_open_session(
            &mut self,
            channel: russh::Channel<russh::server::Msg>,
            reply: russh::server::ChannelOpenHandle,
            _: &mut russh::server::Session,
        ) -> Result<(), Self::Error> {
            reply.accept().await;
            self.0.send(channel).await.unwrap();
            Ok(())
        }
    }

    struct TerminalTestClient(russh::keys::PublicKey);

    impl russh::client::Handler for TerminalTestClient {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            key: &russh::keys::PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            crate::ssh::known_hosts::verify_fixture_key(key, &self.0)
        }
    }

    struct TerminalTest {
        server: russh::server::RunningSession<TerminalPeer>,
        _client: russh::client::Handle<TerminalTestClient>,
        peer: russh::Channel<russh::server::Msg>,
        commands: mpsc::Sender<TerminalCommand>,
        output: mpsc::UnboundedReceiver<serde_json::Value>,
        reader: tokio::task::JoinHandle<()>,
    }

    impl TerminalTest {
        async fn open() -> Self {
            use russh::{client, keys, server};

            let key =
                keys::PrivateKey::random(&mut ssh_rand::rng(), keys::Algorithm::Ed25519).unwrap();
            let client = TerminalTestClient(key.public_key().clone());
            let config = Arc::new(server::Config {
                keys: vec![key],
                ..Default::default()
            });
            let (client_io, server_io) = tokio::io::duplex(64 * 1024);
            let (peer_tx, mut peer_rx) = mpsc::channel(1);
            let (server, client) = tokio::join!(
                server::run_stream(config, server_io, TerminalPeer(peer_tx)),
                client::connect_stream(Arc::default(), client_io, client),
            );
            let mut client = client.unwrap();
            assert!(client.authenticate_none("test").await.unwrap().success());
            let channel = client.channel_open_session().await.unwrap();
            let peer = peer_rx.recv().await.unwrap();
            let (commands, command_rx) = mpsc::channel(COMMAND_CHANNEL_SIZE);
            let (output_tx, output) = mpsc::unbounded_channel();
            let on_output = Channel::new(move |body: tauri::ipc::InvokeResponseBody| {
                output_tx.send(body.deserialize().unwrap()).unwrap();
                Ok(())
            });
            let reader = spawn_terminal_task(uuid::Uuid::new_v4(), channel, command_rx, on_output);
            Self {
                server: server.unwrap(),
                _client: client,
                peer,
                commands,
                output,
                reader,
            }
        }

        async fn read_output(&mut self, len: usize) -> Vec<u8> {
            let mut bytes = Vec::new();
            while bytes.len() < len {
                let message = self.output.recv().await.expect("terminal output ended");
                assert_eq!(message["event"], "output", "{message}");
                let batch = serde_json::from_value::<Vec<u8>>(message["data"]["data"].clone())
                    .expect("output bytes");
                assert!(!batch.is_empty() && batch.len() <= OUTPUT_CAP);
                bytes.extend(batch);
            }
            bytes
        }

        async fn close(self) {
            close_terminal(&self.commands).await.unwrap();
            self.reader.await.unwrap();
        }
    }

    #[tokio::test]
    async fn terminal_reports_exit_status_after_eof_and_preserves_output() {
        let mut terminal = TerminalTest::open().await;
        let server = terminal.server.handle();
        let id = terminal.peer.id();
        let output = b"last shell output\r\n";
        terminal.peer.data(output.as_slice()).await.unwrap();
        server.eof(id).await.unwrap();
        server.exit_status_request(id, 7).await.unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            assert_eq!(terminal.read_output(output.len()).await, output);
            assert_eq!(
                terminal.output.recv().await.unwrap(),
                serde_json::json!({"event": "closed", "data": {"reason": "Process exited with code 7"}}),
            );
            terminal.reader.await.unwrap();
            assert!(terminal.output.try_recv().is_err());
        })
        .await
        .expect("terminal did not report its exit status");
    }

    #[tokio::test]
    async fn terminal_does_not_wait_indefinitely_for_exit_status() {
        let mut terminal = TerminalTest::open().await;
        let server = terminal.server.handle();
        let id = terminal.peer.id();
        let output = b"last shell output\r\n";
        terminal.peer.data(output.as_slice()).await.unwrap();
        server.eof(id).await.unwrap();

        assert_eq!(terminal.read_output(output.len()).await, output);
        assert!(
            tokio::time::timeout(Duration::from_millis(500), terminal.output.recv())
                .await
                .is_err(),
            "terminal closed at EOF without waiting for status",
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        server.eof(id).await.unwrap();
        let closed = tokio::time::timeout(Duration::from_millis(1700), terminal.output.recv())
            .await
            .expect("repeated EOF extended the exit-status wait");
        assert_eq!(
            closed.unwrap(),
            serde_json::json!({"event": "closed", "data": {"reason": "Shell session ended"}}),
        );
        terminal.reader.await.unwrap();
        assert!(terminal.output.try_recv().is_err());
    }

    #[tokio::test]
    async fn terminal_still_reports_exit_status_without_eof() {
        let mut terminal = TerminalTest::open().await;
        terminal
            .server
            .handle()
            .exit_status_request(terminal.peer.id(), 0)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            assert_eq!(
                terminal.output.recv().await.unwrap(),
                serde_json::json!({"event": "closed", "data": {"reason": "Process exited with code 0"}}),
            );
            terminal.reader.await.unwrap();
            assert!(terminal.output.try_recv().is_err());
        })
        .await
        .expect("terminal did not report the exit status before EOF");
    }

    #[tokio::test]
    async fn large_redraw_and_small_output_flush_without_more_data() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut terminal = TerminalTest::open().await;
            let mut redraw = b"\x1b[?1049h".to_vec();
            redraw.resize(OUTPUT_CAP + 1, b'~');
            let echo = b"\r\n-- INSERT --";
            let server = terminal.server.handle();
            // Write directly into the server session so its first SSH message
            // fills the cap. Channel::data would split into 8 KiB copy buffers.
            server
                .data(
                    terminal.peer.id(),
                    tokio_util::bytes::Bytes::copy_from_slice(&redraw),
                )
                .await
                .unwrap();
            server
                .data(
                    terminal.peer.id(),
                    tokio_util::bytes::Bytes::from_static(echo),
                )
                .await
                .unwrap();
            // Start the deadline check after observing the first full batch, not
            // at send time (which would include the encrypted transport and IPC).
            assert_eq!(terminal.read_output(OUTPUT_CAP).await, redraw[..OUTPUT_CAP]);
            // Windows timers advance in steps of about 16 ms, so two intervals
            // are not enough there on a busy machine.
            let deadline = OUTPUT_INTERVAL * if cfg!(windows) { 10 } else { 2 };
            let tail = tokio::time::timeout(deadline, terminal.read_output(1 + echo.len()))
                .await
                .expect("small redraw never flushed without more SSH data");
            assert_eq!(tail, [b"~", echo.as_slice()].concat());
            assert!(terminal.output.try_recv().is_err());
            terminal.close().await;
        })
        .await
        .expect("in-memory terminal scenario timed out");
    }

    #[tokio::test]
    async fn input_is_forwarded_after_large_alternate_screen_redraw() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut terminal = TerminalTest::open().await;
            let mut redraw = b"\x1b[?1049h".to_vec();
            redraw.resize(OUTPUT_CAP + 1, b'~');
            terminal.peer.data(redraw.as_slice()).await.unwrap();
            assert_eq!(terminal.read_output(redraw.len()).await, redraw);
            let input = b"ihola mundo";
            for byte in input {
                write_data(&terminal.commands, std::slice::from_ref(byte))
                    .await
                    .unwrap();
            }
            let mut received = Vec::new();
            while received.len() < input.len() {
                match terminal.peer.wait().await {
                    Some(russh::ChannelMsg::Data { data }) => received.extend_from_slice(&data),
                    Some(russh::ChannelMsg::WindowAdjusted { .. }) => {}
                    other => panic!("expected terminal input, got {other:?}"),
                }
            }
            assert_eq!(received, input);
            terminal.close().await;
        })
        .await
        .expect("in-memory terminal scenario timed out");
    }

    #[tokio::test]
    async fn session_disconnect_flushes_buffered_terminal_output() {
        use crate::state::{SessionHandle, SessionState};
        use russh::keys::ssh_encoding::{Decode, Decoder};

        let id = uuid::Uuid::new_v4();
        let mut session = SessionHandle {
            id,
            profile: Default::default(),
            user_id: uuid::Uuid::nil(),
            username: String::new(),
            state: SessionState::Connected,
            ssh_handle: None,
            bastion_handle: None,
            terminals: Default::default(),
            sftp: None,
            tunnels: Default::default(),
            keepalive_task: None,
            monitoring_task: None,
            cancel_token: CancellationToken::new(),
            remote_forward_registry: None,
        };
        let (command_tx, mut commands) = mpsc::channel(1);
        let (ready_tx, ready) = tokio::sync::oneshot::channel();
        let (output_tx, mut output) = mpsc::unbounded_channel();
        let reader_task = tokio::spawn(async move {
            let now = Instant::now();
            let mut batch = OutputBatcher::default();
            let mut send = |bytes, _| output_tx.send(bytes).is_ok();
            batch.push(now, b"first", &mut send);
            batch.push(now, b"tail", &mut send);
            ready_tx.send(()).unwrap();
            assert!(matches!(
                commands.recv().await,
                Some(TerminalCommand::Close)
            ));
            batch.flush(Instant::now(), FlushReason::Close, &mut send);
        });
        session.terminals.insert(
            id,
            TerminalChannelHandle {
                id,
                channel_id: russh::ChannelId::decode(&mut Decoder::new(&[0; 4][..]).unwrap())
                    .unwrap(),
                command_tx,
                reader_task: Some(reader_task),
                cols: 80,
                rows: 24,
            },
        );
        ready.await.unwrap();
        assert_eq!(output.try_recv().unwrap(), b"first");
        assert!(output.try_recv().is_err());
        crate::ssh::session::disconnect(&mut session).await.unwrap();
        assert_eq!(
            output
                .try_recv()
                .expect("disconnect lost the pending batch"),
            b"tail"
        );
        assert!(session.terminals.is_empty());
        assert_eq!(session.state, SessionState::Disconnected);
    }

    #[test]
    fn terminal_output_is_capped_without_changing_byte_order() {
        let mut batch = OutputBatcher::default();
        let start = Instant::now();
        let mut events = Vec::new();
        let mut send = |bytes, reason| {
            assert_eq!(reason, FlushReason::Size);
            events.push(bytes);
            true
        };
        let bytes = vec![42; OUTPUT_CAP * 2];
        batch.push(start, &bytes, &mut send);
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|event| event.len() == OUTPUT_CAP));
        assert_eq!(events.concat(), bytes);
    }
}

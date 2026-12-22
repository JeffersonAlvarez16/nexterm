// ssh/exec.rs — SSH exec-and-capture primitive
//
// Provides a one-shot "run command and collect output" capability distinct from
// the interactive PTY channel in terminal.rs. Used by monitoring, docker, and
// proxmox features that need complete stdout/stderr/exit-code without a TTY.
//
// Architecture:
// - ExecAccumulator: pure struct (no russh dependency) — fully unit-testable.
//   Processes AccumulatorEvent values and tracks stdout/stderr/exit.
// - run_on_channel: async fn that drives a real russh channel through exec,
//   translates ChannelMsg into AccumulatorEvent, enforces timeout and
//   cancellation, and cleans up the channel on every exit path.
// - ssh_exec is in commands/exec.rs — it looks up the session, opens a channel
//   after dropping the sessions mutex, and then calls run_on_channel.
//
// CRITICAL correctness invariants (from SSH spec):
// 1. ExitStatus and Eof arrive in EITHER order. OpenSSH usually sends Eof first
//    and the status once the process is reaped. The loop ends when both arrived,
//    on Close / None, or EXIT_STATUS_GRACE after Eof if no status ever comes.
// 2. ChannelMsg is #[non_exhaustive] — the match MUST have a wildcard arm.
// 3. Channel opening only holds a read lock on the individual SSH handle.
// 4. stdout ← ChannelMsg::Data; stderr ← ExtendedData { ext: 1 } (SSH_EXTENDED_DATA_STDERR).
// 5. Output cap: 10 MB per stream. On overflow: set truncated=true, stop
//    appending that stream, but keep draining until Eof/Close so the channel
//    closes cleanly.
// 6. Close the channel on every path, success included.

use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::error::AppError;
use crate::state::{SessionId, SessionState, SharedSessions};

/// Clone the SSH handle under the session map lock; release it before opening the channel.
pub(crate) async fn open_session_channel(
    sessions: &SharedSessions,
    session_id: SessionId,
) -> Result<(russh::Channel<russh::client::Msg>, CancellationToken), AppError> {
    let (ssh, cancel) = {
        let sessions = sessions.lock().await;
        let session = sessions
            .get(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        if session.state != SessionState::Connected {
            return Err(AppError::NotConnected);
        }
        let ssh = session.ssh_handle.clone().ok_or(AppError::NotConnected)?;
        (ssh, session.cancel_token.clone())
    };
    let channel = crate::ssh::session::open_ssh_channel(&ssh, &cancel).await?;
    Ok((channel, cancel))
}

// ─── Constants ──────────────────────────────────────────

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
pub const DEFAULT_OUTPUT_CAP_BYTES: usize = 10 * 1024 * 1024; // 10 MB

/// How long to wait for the exit status once the output is complete. Servers
/// that send neither a status nor Close must not hold the result.
pub(super) const EXIT_STATUS_GRACE: Duration = Duration::from_secs(2);

// ─── ExecOutput ─────────────────────────────────────────

/// Outcome of a single exec-and-capture call.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecOutput {
    /// UTF-8 lossy decoded stdout
    pub stdout: String,
    /// UTF-8 lossy decoded stderr
    pub stderr: String,
    /// Exit code, if the server sent one. None if the process was killed by a
    /// signal or the session ended abnormally before the exit status arrived.
    pub exit_code: Option<i32>,
    /// Signal name that killed the process, if any (e.g. "KILL", "TERM").
    pub exit_signal: Option<String>,
    /// True if stdout exceeded the output cap and was truncated.
    pub stdout_truncated: bool,
    /// True if stderr exceeded the output cap and was truncated.
    pub stderr_truncated: bool,
}

// ─── ExecOptions ────────────────────────────────────────

/// Options controlling a run_on_channel call.
#[derive(Debug, Clone)]
pub struct ExecOptions {
    /// Timeout in seconds for the entire exec call. Default: DEFAULT_TIMEOUT_SECS.
    pub timeout_secs: u64,
    /// Maximum bytes to accumulate per stream before truncating. Default: DEFAULT_OUTPUT_CAP_BYTES.
    pub output_cap_bytes: usize,
}

impl Default for ExecOptions {
    fn default() -> Self {
        Self {
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            output_cap_bytes: DEFAULT_OUTPUT_CAP_BYTES,
        }
    }
}

// ─── AccumulatorEvent ───────────────────────────────────

/// Mirror of the ChannelMsg variants relevant to exec — decoupled from russh so
/// ExecAccumulator can be unit-tested without a live SSH connection.
#[derive(Debug)]
pub enum AccumulatorEvent {
    /// Bytes received on stdout (ChannelMsg::Data).
    Stdout(Vec<u8>),
    /// Bytes received on stderr (ChannelMsg::ExtendedData { ext: 1 }).
    Stderr(Vec<u8>),
    /// Process exited with the given code (ChannelMsg::ExitStatus).
    ExitCode(u32),
    /// Process was killed by a signal (ChannelMsg::ExitSignal).
    ExitSignal(String),
    /// Channel is done — accumulation should stop.
    Done,
}

// ─── ExecAccumulator ────────────────────────────────────

/// Pure, synchronous accumulator — no async, no russh dependency.
///
/// Call `process()` for each event, then call `finish()` to consume the
/// accumulator and produce an ExecOutput. The `done` field becomes true
/// when a `Done` event is processed.
pub struct ExecAccumulator {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exit_code: Option<i32>,
    exit_signal: Option<String>,
    stdout_truncated: bool,
    stderr_truncated: bool,
    /// True once a Done event has been received.
    pub done: bool,
    cap: usize,
}

impl ExecAccumulator {
    /// Create a new accumulator with the given output cap per stream.
    pub fn new(cap: usize) -> Self {
        Self {
            stdout: Vec::new(),
            stderr: Vec::new(),
            exit_code: None,
            exit_signal: None,
            stdout_truncated: false,
            stderr_truncated: false,
            done: false,
            cap,
        }
    }

    /// Process a single event. After receiving `Done`, further events are ignored.
    pub fn process(&mut self, event: AccumulatorEvent) {
        if self.done {
            return;
        }
        match event {
            AccumulatorEvent::Stdout(data) => {
                if !self.stdout_truncated {
                    let remaining = self.cap.saturating_sub(self.stdout.len());
                    if data.len() > remaining {
                        self.stdout.extend_from_slice(&data[..remaining]);
                        self.stdout_truncated = true;
                    } else {
                        self.stdout.extend_from_slice(&data);
                    }
                }
                // When truncated, keep draining (caller's loop must continue) —
                // we just stop appending.
            }
            AccumulatorEvent::Stderr(data) => {
                if !self.stderr_truncated {
                    let remaining = self.cap.saturating_sub(self.stderr.len());
                    if data.len() > remaining {
                        self.stderr.extend_from_slice(&data[..remaining]);
                        self.stderr_truncated = true;
                    } else {
                        self.stderr.extend_from_slice(&data);
                    }
                }
            }
            AccumulatorEvent::ExitCode(code) => {
                // u32 from SSH → i32 for usability (most callers expect signed).
                self.exit_code = Some(code as i32);
            }
            AccumulatorEvent::ExitSignal(signal) => {
                self.exit_signal = Some(signal);
            }
            AccumulatorEvent::Done => {
                self.done = true;
            }
        }
    }

    /// True once the process outcome (exit code or signal) is known.
    fn has_exit(&self) -> bool {
        self.exit_code.is_some() || self.exit_signal.is_some()
    }

    /// Consume the accumulator and produce the final ExecOutput.
    pub fn finish(self) -> ExecOutput {
        ExecOutput {
            stdout: String::from_utf8_lossy(&self.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&self.stderr).into_owned(),
            exit_code: self.exit_code,
            exit_signal: self.exit_signal,
            stdout_truncated: self.stdout_truncated,
            stderr_truncated: self.stderr_truncated,
        }
    }
}

// ─── Signal helpers ─────────────────────────────────────

/// Map a russh `Sig` to its bare SSH signal name (e.g. `Sig::KILL` → `"KILL"`).
///
/// `Sig::name()` is private in russh 0.48, so we maintain an explicit match.
/// `Sig::Custom(s)` yields `s` as-is — callers that store e.g. `"SIGFOO"` get
/// back `"SIGFOO"` with no extra prefix or wrapping quotes.
pub fn sig_name(sig: &russh::Sig) -> String {
    match sig {
        russh::Sig::ABRT => "ABRT".to_string(),
        russh::Sig::ALRM => "ALRM".to_string(),
        russh::Sig::FPE => "FPE".to_string(),
        russh::Sig::HUP => "HUP".to_string(),
        russh::Sig::ILL => "ILL".to_string(),
        russh::Sig::INT => "INT".to_string(),
        russh::Sig::KILL => "KILL".to_string(),
        russh::Sig::PIPE => "PIPE".to_string(),
        russh::Sig::QUIT => "QUIT".to_string(),
        russh::Sig::SEGV => "SEGV".to_string(),
        russh::Sig::TERM => "TERM".to_string(),
        russh::Sig::USR1 => "USR1".to_string(),
        russh::Sig::Custom(s) => s.clone(),
    }
}

// ─── run_on_channel ─────────────────────────────────────

/// Core exec primitive.
///
/// Takes an already-opened session channel (opened by the caller under a brief
/// sessions-lock, mirroring tunnel.rs), sends the exec request, accumulates
/// output, and returns ExecOutput.
///
/// # Cancellation
///
/// Pass a `CancellationToken` to allow the caller to abort the exec. On
/// cancellation the channel is closed and [`AppError::ExecCancelled`] is returned.
///
/// # Timeout
///
/// The entire operation is wrapped in `tokio::time::timeout`. On expiry the
/// channel is closed and `AppError::ExecTimeout` is returned.
///
/// # Error paths
///
/// Once the exec request was sent, the channel is closed on every path
/// (best-effort, bounded, error ignored) to prevent channel leaks.
pub async fn run_on_channel(
    mut channel: russh::Channel<russh::client::Msg>,
    command: impl Into<Vec<u8>>,
    opts: ExecOptions,
    cancel_token: Option<CancellationToken>,
) -> Result<ExecOutput, AppError> {
    let command_bytes: Vec<u8> = command.into();

    // Send the exec request.
    channel
        .exec(true, command_bytes)
        .await
        .map_err(AppError::Ssh)?;

    let result = collect_output(
        &mut channel,
        opts.output_cap_bytes,
        Duration::from_secs(opts.timeout_secs),
        cancel_token,
    )
    .await;
    // Always close: a server that only sent Eof keeps its side open.
    let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
    result
}

/// Agent channels have neither a PTY nor forwarding. Bound the exec send and
/// collection by the same deadline, including time already spent opening it.
#[cfg(all(desktop, unix, any(target_os = "macos", test)))]
pub(crate) async fn run_agent_on_channel(
    mut channel: russh::Channel<russh::client::Msg>,
    command: &str,
    cap: usize,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
    profile_fence: tokio::sync::OwnedMutexGuard<Vec<crate::profile::ConnectionProfile>>,
) -> Result<ExecOutput, AppError> {
    // Order exec publication against profile changes, but never hold this lock
    // waiting for remote output or for a congested sender indefinitely.
    let enqueue_deadline = deadline.min(tokio::time::Instant::now() + Duration::from_secs(1));
    let start = if tokio::time::Instant::now() >= deadline {
        Err(AppError::ExecTimeout)
    } else {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(AppError::ExecCancelled),
            result = tokio::time::timeout_at(enqueue_deadline, channel.exec(true, command.as_bytes())) => {
                result.map_err(|_| AppError::ExecTimeout).and_then(|result| result.map_err(AppError::Ssh))
            }
        }
    };
    drop(profile_fence);
    let result = match start {
        Ok(()) => {
            collect_output(
                &mut channel,
                cap,
                deadline.saturating_duration_since(tokio::time::Instant::now()),
                Some(cancel.clone()),
            )
            .await
        }
        Err(error) => Err(error),
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
    result
}

async fn collect_output(
    channel: &mut russh::Channel<russh::client::Msg>,
    cap: usize,
    timeout_dur: Duration,
    cancel_token: Option<CancellationToken>,
) -> Result<ExecOutput, AppError> {
    use russh::ChannelMsg;
    let mut acc = ExecAccumulator::new(cap);
    let cancel = cancel_token.unwrap_or_default();
    let mut eof = false;

    let wait_for_messages = async {
        // Pending until Eof, then bounds the wait for the exit status.
        let grace = tokio::time::sleep(Duration::MAX);
        tokio::pin!(grace);
        loop {
            let msg = tokio::select! {
                _ = cancel.cancelled() => return Err(AppError::ExecCancelled),
                _ = &mut grace, if eof => return Ok(()),
                msg = channel.wait() => msg,
            };
            match msg {
                Some(ChannelMsg::Data { data }) => {
                    acc.process(AccumulatorEvent::Stdout(data.to_vec()));
                }
                // Other ext types (rare/unknown) — drain but discard.
                Some(ChannelMsg::ExtendedData { data, ext: 1 }) => {
                    acc.process(AccumulatorEvent::Stderr(data.to_vec()));
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    acc.process(AccumulatorEvent::ExitCode(exit_status));
                }
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                    acc.process(AccumulatorEvent::ExitSignal(sig_name(&signal_name)));
                }
                // Only the first Eof starts the wait: repeating it must not extend it.
                Some(ChannelMsg::Eof) if !eof => {
                    eof = true;
                    grace
                        .as_mut()
                        .reset(tokio::time::Instant::now() + EXIT_STATUS_GRACE);
                }
                Some(ChannelMsg::Close) | None => return Ok(()),
                // #[non_exhaustive]: WindowAdjusted, Success, etc. — ignore.
                Some(_) => {}
            }
            if eof && acc.has_exit() {
                return Ok(());
            }
        }
    };

    match tokio::time::timeout(timeout_dur, wait_for_messages).await {
        Ok(result) => result?,
        // The output is already complete; only the exit status is missing.
        Err(_) if eof => {}
        Err(_) => return Err(AppError::ExecTimeout),
    }
    acc.process(AccumulatorEvent::Done);
    Ok(acc.finish())
}

// ─── Tests ──────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── WU1: ExecAccumulator unit tests (pure, no russh) ──

    #[test]
    fn stdout_accumulates() {
        let mut acc = ExecAccumulator::new(DEFAULT_OUTPUT_CAP_BYTES);
        acc.process(AccumulatorEvent::Stdout(b"hello ".to_vec()));
        acc.process(AccumulatorEvent::Stdout(b"world".to_vec()));
        acc.process(AccumulatorEvent::Done);
        let out = acc.finish();
        assert_eq!(out.stdout, "hello world");
        assert!(!out.stdout_truncated);
    }

    #[test]
    fn stderr_separated_from_stdout() {
        let mut acc = ExecAccumulator::new(DEFAULT_OUTPUT_CAP_BYTES);
        acc.process(AccumulatorEvent::Stdout(b"out".to_vec()));
        acc.process(AccumulatorEvent::Stderr(b"err".to_vec()));
        acc.process(AccumulatorEvent::Done);
        let out = acc.finish();
        assert_eq!(out.stdout, "out");
        assert_eq!(out.stderr, "err");
    }

    #[test]
    fn exit_code_captured() {
        let mut acc = ExecAccumulator::new(DEFAULT_OUTPUT_CAP_BYTES);
        acc.process(AccumulatorEvent::ExitCode(42));
        acc.process(AccumulatorEvent::Done);
        let out = acc.finish();
        assert_eq!(out.exit_code, Some(42));
    }

    #[test]
    fn exit_signal_captured() {
        let mut acc = ExecAccumulator::new(DEFAULT_OUTPUT_CAP_BYTES);
        acc.process(AccumulatorEvent::ExitSignal("KILL".to_string()));
        acc.process(AccumulatorEvent::Done);
        let out = acc.finish();
        assert_eq!(out.exit_signal.as_deref(), Some("KILL"));
    }

    #[test]
    fn eof_terminates_via_done_event() {
        let mut acc = ExecAccumulator::new(DEFAULT_OUTPUT_CAP_BYTES);
        assert!(!acc.done);
        acc.process(AccumulatorEvent::Done);
        assert!(acc.done);
        // Further events are ignored after Done.
        acc.process(AccumulatorEvent::Stdout(b"ignored".to_vec()));
        let out = acc.finish();
        assert_eq!(out.stdout, "");
    }

    #[test]
    fn stdout_truncated_at_cap() {
        let cap = 10;
        let mut acc = ExecAccumulator::new(cap);
        // Send exactly cap bytes — no truncation yet.
        acc.process(AccumulatorEvent::Stdout(b"0123456789".to_vec()));
        assert!(!acc.finish_ref().stdout_truncated());

        let mut acc2 = ExecAccumulator::new(cap);
        // Send cap + 1 bytes in one chunk.
        acc2.process(AccumulatorEvent::Stdout(b"01234567890".to_vec()));
        let out = acc2.finish();
        assert!(out.stdout_truncated);
        assert_eq!(out.stdout.len(), cap);
    }

    #[test]
    fn stderr_truncated_at_cap() {
        let cap = 5;
        let mut acc = ExecAccumulator::new(cap);
        acc.process(AccumulatorEvent::Stderr(b"123456".to_vec()));
        let out = acc.finish();
        assert!(out.stderr_truncated);
        assert_eq!(out.stderr.len(), cap);
    }

    #[test]
    fn utf8_lossy_decoding() {
        let mut acc = ExecAccumulator::new(DEFAULT_OUTPUT_CAP_BYTES);
        // Invalid UTF-8 bytes — should not panic, replaced with U+FFFD.
        acc.process(AccumulatorEvent::Stdout(vec![0xFF, 0xFE, b'X']));
        acc.process(AccumulatorEvent::Done);
        let out = acc.finish();
        assert!(out.stdout.contains('X'));
        // Contains the replacement character for the invalid bytes.
        assert!(out.stdout.contains('\u{FFFD}'));
    }

    #[test]
    fn no_exit_code_gives_none() {
        let mut acc = ExecAccumulator::new(DEFAULT_OUTPUT_CAP_BYTES);
        acc.process(AccumulatorEvent::Done);
        let out = acc.finish();
        assert_eq!(out.exit_code, None);
    }

    #[test]
    fn multiple_data_chunks_concatenate() {
        let mut acc = ExecAccumulator::new(DEFAULT_OUTPUT_CAP_BYTES);
        for i in 0..5u8 {
            acc.process(AccumulatorEvent::Stdout(vec![b'a' + i]));
        }
        acc.process(AccumulatorEvent::Done);
        let out = acc.finish();
        assert_eq!(out.stdout, "abcde");
    }

    #[test]
    fn exit_status_before_eof_does_not_terminate() {
        // Simulates SSH spec: ExitStatus arrives before Eof. Data after
        // ExitStatus must still be captured.
        let mut acc = ExecAccumulator::new(DEFAULT_OUTPUT_CAP_BYTES);
        acc.process(AccumulatorEvent::ExitCode(0));
        assert!(!acc.done, "ExitCode must NOT set done=true");
        acc.process(AccumulatorEvent::Stdout(b"late data".to_vec()));
        acc.process(AccumulatorEvent::Done);
        let out = acc.finish();
        assert_eq!(out.stdout, "late data");
        assert_eq!(out.exit_code, Some(0));
    }

    // ── collect_output against a real russh channel ───────────────────────────

    use tokio::{sync::mpsc, time::Instant};

    struct Peer {
        opened: mpsc::Sender<russh::ChannelId>,
        closed: mpsc::Sender<russh::ChannelId>,
    }

    impl russh::server::Handler for Peer {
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
            self.opened.send(channel.id()).await.unwrap();
            Ok(())
        }

        async fn channel_close(
            &mut self,
            id: russh::ChannelId,
            _: &mut russh::server::Session,
        ) -> Result<(), Self::Error> {
            let _ = self.closed.send(id).await;
            Ok(())
        }
    }

    struct TestClient(russh::keys::PublicKey);

    impl russh::client::Handler for TestClient {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            key: &russh::keys::PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            crate::ssh::known_hosts::verify_fixture_key(key, &self.0)
        }
    }

    struct Fixture {
        server: russh::server::RunningSession<Peer>,
        _client: russh::client::Handle<TestClient>,
        channel: russh::Channel<russh::client::Msg>,
        id: russh::ChannelId,
        closed: mpsc::Receiver<russh::ChannelId>,
    }

    impl Fixture {
        async fn open() -> Self {
            use russh::{client, keys, server};
            let key =
                keys::PrivateKey::random(&mut ssh_rand::rng(), keys::Algorithm::Ed25519).unwrap();
            let handler = TestClient(key.public_key().clone());
            let config = std::sync::Arc::new(server::Config {
                keys: vec![key],
                ..Default::default()
            });
            let (client_io, server_io) = tokio::io::duplex(64 * 1024);
            let (opened, mut ids) = mpsc::channel(1);
            let (closed_tx, closed) = mpsc::channel(1);
            let (server, client) = tokio::join!(
                server::run_stream(
                    config,
                    server_io,
                    Peer {
                        opened,
                        closed: closed_tx
                    }
                ),
                client::connect_stream(Default::default(), client_io, handler),
            );
            let mut client = client.unwrap();
            assert!(client.authenticate_none("test").await.unwrap().success());
            let channel = client.channel_open_session().await.unwrap();
            let id = ids.recv().await.unwrap();
            Self {
                server: server.unwrap(),
                _client: client,
                channel,
                id,
                closed,
            }
        }

        async fn output_then_eof(&self) {
            let server = self.server.handle();
            server
                .data(self.id, tokio_util::bytes::Bytes::from_static(b"done\n"))
                .await
                .unwrap();
            server.eof(self.id).await.unwrap();
        }
    }

    #[tokio::test]
    async fn exit_status_sent_after_eof_is_captured() {
        // OpenSSH sends EOF when the output ends and the status once the process
        // has been reaped, so the status usually comes last.
        for token in [None, Some(CancellationToken::new())] {
            let mut fixture = Fixture::open().await;
            fixture.output_then_eof().await;
            let (server, id) = (fixture.server.handle(), fixture.id);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                server.exit_status_request(id, 3).await.unwrap();
                server.close(id).await.unwrap();
            });
            let out = collect_output(&mut fixture.channel, 1024, Duration::from_secs(5), token)
                .await
                .unwrap();
            assert_eq!(out.stdout, "done\n");
            assert_eq!(out.exit_code, Some(3));
        }
    }

    #[tokio::test]
    async fn missing_exit_status_after_eof_does_not_hold_the_output() {
        let mut fixture = Fixture::open().await;
        fixture.output_then_eof().await;
        let start = Instant::now();
        let out = collect_output(&mut fixture.channel, 1024, Duration::from_secs(30), None)
            .await
            .unwrap();
        assert_eq!((out.stdout.as_str(), out.exit_code), ("done\n", None));
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn repeated_eof_does_not_extend_the_wait() {
        let mut fixture = Fixture::open().await;
        fixture.output_then_eof().await;
        let (server, id) = (fixture.server.handle(), fixture.id);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            server.eof(id).await.unwrap();
        });
        let out = tokio::time::timeout(
            EXIT_STATUS_GRACE + Duration::from_millis(700),
            collect_output(&mut fixture.channel, 1024, Duration::from_secs(30), None),
        )
        .await
        .expect("the second EOF extended the wait")
        .unwrap();
        assert_eq!((out.stdout.as_str(), out.exit_code), ("done\n", None));
    }

    #[tokio::test]
    async fn successful_run_closes_the_channel() {
        let mut fixture = Fixture::open().await;
        let server = fixture.server.handle();
        server.exit_status_request(fixture.id, 0).await.unwrap();
        fixture.output_then_eof().await;
        let out = run_on_channel(fixture.channel, "true", ExecOptions::default(), None)
            .await
            .unwrap();
        assert_eq!(out.exit_code, Some(0));
        let closed = tokio::time::timeout(Duration::from_secs(5), fixture.closed.recv()).await;
        assert_eq!(closed.expect("channel left open"), Some(fixture.id));
    }

    #[tokio::test]
    async fn deadline_while_waiting_for_the_status_keeps_the_complete_output() {
        let mut fixture = Fixture::open().await;
        fixture.output_then_eof().await;
        let out = collect_output(&mut fixture.channel, 1024, Duration::from_millis(300), None)
            .await
            .unwrap();
        assert_eq!((out.stdout.as_str(), out.exit_code), ("done\n", None));
    }

    #[tokio::test]
    async fn exit_status_before_eof_returns_at_eof() {
        let mut fixture = Fixture::open().await;
        let server = fixture.server.handle();
        server.exit_status_request(fixture.id, 7).await.unwrap();
        fixture.output_then_eof().await;
        let start = Instant::now();
        let out = collect_output(&mut fixture.channel, 1024, Duration::from_secs(30), None)
            .await
            .unwrap();
        assert_eq!((out.stdout.as_str(), out.exit_code), ("done\n", Some(7)));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn timeout_and_cancellation_still_fail() {
        let mut fixture = Fixture::open().await;
        let result =
            collect_output(&mut fixture.channel, 1024, Duration::from_millis(50), None).await;
        assert!(matches!(result, Err(AppError::ExecTimeout)));

        fixture.output_then_eof().await;
        let token = CancellationToken::new();
        let stop = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.cancel();
        });
        let start = Instant::now();
        let result = collect_output(
            &mut fixture.channel,
            1024,
            Duration::from_secs(30),
            Some(token),
        )
        .await;
        assert!(matches!(result, Err(AppError::ExecCancelled)));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    // ── sig_name tests ────────────────────────────────────────────────────────

    #[test]
    fn sig_name_standard_gives_bare_name() {
        assert_eq!(sig_name(&russh::Sig::KILL), "KILL");
        assert_eq!(sig_name(&russh::Sig::TERM), "TERM");
        assert_eq!(sig_name(&russh::Sig::SEGV), "SEGV");
        assert_eq!(sig_name(&russh::Sig::INT), "INT");
        assert_eq!(sig_name(&russh::Sig::HUP), "HUP");
    }

    #[test]
    fn sig_name_custom_gives_raw_string() {
        // Custom("SIGFOO") → "SIGFOO" (no prefix, no quotes)
        assert_eq!(
            sig_name(&russh::Sig::Custom("SIGFOO".to_string())),
            "SIGFOO"
        );
    }

    // ── finish_ref helper ──────────────────────────────────────────────────────
    // finish() consumes self, but stdout_truncated_at_cap needs to check the
    // flag on a still-alive accumulator (first assertion). We use a tiny
    // by-ref view struct scoped inside the test module.

    struct ExecOutputRef<'a> {
        acc: &'a ExecAccumulator,
    }

    impl ExecOutputRef<'_> {
        fn stdout_truncated(&self) -> bool {
            self.acc.stdout_truncated
        }
    }

    impl ExecAccumulator {
        fn finish_ref(&self) -> ExecOutputRef<'_> {
            ExecOutputRef { acc: self }
        }
    }
}

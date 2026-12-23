//! Transport-independent v1 desktop peer. Negotiation is not authentication.
use super::{
    audit::{Audit, Event as AuditEvent, Outcome},
    auth_peer::Peer,
    flow::WINDOW,
    pairing::Gate,
    policy::{OpenError, Policy, SessionView, Share},
    sftp::{self, Download},
    terminal::{self, Input, Output, Pty},
    upload::{self, Upload},
    wire::{self, Control, Frame, ReadError, DATA_OFFSET, VERSION},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    future::{pending, poll_fn, Future},
    io,
    sync::Arc,
    task::Poll,
    time::Duration,
};
use tokio::{
    io::{self as transport, AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot},
    time::{sleep_until, timeout, timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) use super::{flow::Channels, wire::Code};

const MAX_CONTROLS: usize = 16;
const IO_DEADLINE: Duration = Duration::from_secs(5);
const FRAME_DEADLINE: Duration = Duration::from_secs(30);
const OPEN_DEADLINE: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListProfiles {
    #[serde(default, deserialize_with = "list_cursor")]
    cursor: Option<Uuid>,
}

fn list_cursor<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Uuid>, D::Error> {
    Uuid::deserialize(input).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenProfile {
    profile: Uuid,
}

enum ListProjection {
    Sessions,
    Profiles(ListProfiles),
}

impl ListProjection {
    async fn reply(
        self,
        gate: &Gate,
        device: Uuid,
        stop: &CancellationToken,
        rid: String,
    ) -> Packet {
        let result = match self {
            Self::Sessions => {
                let (sessions, shares) = gate.policy.list(device, stop).await;
                wire::bounded_control(
                    json!({"type":"response","rid":rid,"result":{"sessions":sessions}}),
                )
                .map(|bytes| (bytes, shares))
            }
            Self::Profiles(params) => {
                gate.policy
                    .profiles(gate, device, stop, &rid, params.cursor)
                    .await
            }
        };
        match result {
            Ok((bytes, shares)) => Packet(bytes, Effect::Projection(shares)),
            Err(code) => Packet::response(rid, Err(code)),
        }
    }
}

struct ProjectionJob {
    list: ListProjection,
    gate: Arc<Gate>,
    device: Uuid,
    stop: CancellationToken,
    rid: String,
    reply: oneshot::Sender<Packet>,
}

async fn project_lists(mut jobs: mpsc::Receiver<ProjectionJob>) {
    while let Some(ProjectionJob {
        list,
        gate,
        device,
        stop,
        rid,
        mut reply,
    }) = jobs.recv().await
    {
        tokio::select! {
            biased;
            _ = stop.cancelled() => {},
            // The drive loop also discards pending lists before a fatal write.
            _ = reply.closed() => {},
            packet = list.reply(&gate, device, &stop, rid) => { let _ = reply.send(packet); }
        }
    }
}

// True means this chunk's capacity can be re-granted now; false means the
// downstream sink has accepted the chunk but still occupies that capacity.
type Sink<'a> = dyn FnMut(u32, Vec<u8>) -> Result<bool, Code> + Send + 'a;

enum Effect {
    None,
    Data(u32),
    Grant(u32, u32),
    Open(u32),
    Projection(Vec<Share>),
    Closed(u32),
    Finish,
}

struct Packet(Vec<u8>, Effect);

impl Packet {
    fn json(value: Value) -> Self {
        Self(wire::control(value), Effect::None)
    }

    fn error(code: Code) -> Self {
        Self::json(json!({"type":"error","code":code}))
    }

    fn response(rid: String, result: Result<Value, Code>) -> Self {
        Self::json(match result {
            Ok(value) => json!({"type":"response","rid":rid,"result":value}),
            Err(code) => json!({"type":"response","rid":rid,"error":{"code":code}}),
        })
    }

    fn opened(rid: String, result: OpenResult) -> Self {
        match result {
            Ok((session, share)) => Self(
                wire::control(json!({"type":"response","rid":rid,"result":{"session":session}})),
                Effect::Projection(vec![share]),
            ),
            Err(OpenError(code, Some(reason))) => Self::json(
                json!({"type":"response","rid":rid,"error":{"code":code,"reason":reason}}),
            ),
            Err(OpenError(code, None)) => Self::response(rid, Err(code)),
        }
    }

    fn credit(id: u32, bytes: u32) -> Self {
        Self(
            wire::control(json!({"type":"credit","channel":id,"bytes":bytes})),
            Effect::Grant(id, bytes),
        )
    }

    fn closed(id: u32, code: Option<Code>) -> Self {
        Self::closed_with_recovery(id, code, None)
    }

    fn closed_with_recovery(id: u32, code: Option<Code>, backup_path: Option<String>) -> Self {
        let mut value = json!({"type":"closed","channel":id});
        if let Some(code) = code {
            value["code"] = json!(code);
        }
        if let Some(path) = backup_path {
            value["backupPath"] = json!(path);
        }
        Self(wire::control(value), Effect::Closed(id))
    }

    fn downloaded(id: u32, download: &Download) -> Self {
        Self::transferred(id, download.sequence, download.bytes, false)
    }

    fn transferred(id: u32, sequence: u64, bytes: u64, cleanup_warning: bool) -> Self {
        let mut value =
            json!({"type":"closed","channel":id,"finalSequence":sequence,"bytes":bytes});
        if cleanup_warning {
            value["warning"] = json!("TEMP_CLEANUP_FAILED");
        }
        Self(wire::control(value), Effect::Closed(id))
    }
}

struct Writing {
    packet: Packet,
    sent: usize,
    deadline: Instant,
}

impl Writing {
    async fn advance(&mut self, tx: &mut (impl AsyncWrite + Unpin)) -> io::Result<bool> {
        timeout_at(self.deadline, async {
            let bytes = &self.packet.0;
            if self.sent < bytes.len() {
                let n = tx.write(&bytes[self.sent..]).await?;
                if n == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                self.sent += n;
            }
            if self.sent == bytes.len() {
                tx.flush().await?;
                Ok(true)
            } else {
                Ok(false)
            }
        })
        .await?
    }
}

#[derive(Default)]
struct Writer {
    controls: VecDeque<Packet>,
    writing: Option<Writing>,
}

impl Writer {
    fn respond(&mut self, packet: Packet) -> Result<(), Code> {
        if self.controls.len() == MAX_CONTROLS {
            return Err(Code::Backpressure);
        }
        if let Effect::Closed(closed) = packet.1 {
            self.controls
                .retain(|p| !matches!(p.1, Effect::Grant(id, _) if id == closed));
            if self.writing.as_ref().is_some_and(|w| {
                w.sent == 0
                    && matches!(w.packet.1, Effect::Data(id) | Effect::Grant(id, _) if id == closed)
            }) {
                self.writing = None;
            }
        }
        self.controls.push_back(packet);
        Ok(())
    }

    // If an open response is already partially written it must finish before
    // the typed close; otherwise replace it with a failed request response.
    fn discard_open(&mut self, id: u32) -> bool {
        let is_open = |p: &Packet| matches!(p.1, Effect::Open(channel) if channel == id);
        self.controls.retain(|p| !is_open(p));
        if let Some(writing) = &self.writing {
            if is_open(&writing.packet) {
                if writing.sent > 0 {
                    return false;
                }
                self.writing = None;
            }
        }
        true
    }

    fn discard_grants(&mut self, discard: impl Fn(u32) -> bool) {
        let stale = |packet: &Packet| matches!(packet.1, Effect::Grant(id, _) if discard(id));
        self.controls.retain(|packet| !stale(packet));
        if self
            .writing
            .as_ref()
            .is_some_and(|w| w.sent == 0 && stale(&w.packet))
        {
            self.writing = None;
        }
    }

    fn select(&mut self, ready: bool, channels: &mut Channels) -> Result<(), Code> {
        if self.writing.is_none() {
            let packet = if let Some(control) = self.controls.pop_front() {
                Some(control)
            } else if ready {
                channels
                    .next()?
                    .map(|(id, bytes)| Packet(bytes, Effect::Data(id)))
            } else {
                None
            };
            self.writing = packet.map(|packet| Writing {
                packet,
                sent: 0,
                deadline: Instant::now() + IO_DEADLINE,
            });
        }
        Ok(())
    }

    async fn fatal(self, tx: &mut (impl AsyncWrite + Unpin), code: Code) {
        // A partly written frame must finish or the receiver can't parse a
        // following error. Never send old queued frames after a fatal error.
        let _ = timeout(IO_DEADLINE, async {
            if let Some(w) = self.writing.filter(|w| w.sent > 0) {
                // Do not finish a partially written projection or PTY data
                // frame after the application authorization has been torn down.
                if matches!(
                    w.packet.1,
                    Effect::Projection(_) | Effect::Data(_) | Effect::Grant(_, _)
                ) {
                    return Ok(());
                }
                timeout_at(w.deadline, tx.write_all(&w.packet.0[w.sent..])).await??;
            }
            tx.write_all(&Packet::error(code).0).await?;
            tx.flush().await
        })
        .await;
    }
}

#[cfg(test)]
pub(super) async fn run(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    stop: CancellationToken,
    channels: Channels,
    mut receive: impl FnMut(u32, Vec<u8>) -> Result<bool, Code> + Send,
) {
    run_inner(stream, stop, channels, &mut receive, None).await;
}

pub(super) async fn run_remote(stream: impl AsyncRead + AsyncWrite + Unpin, peer: Peer) {
    run_inner(
        stream,
        peer.stop(),
        Channels::default(),
        &mut |_, _| Err(Code::Unauthenticated),
        Some(peer),
    )
    .await;
}

async fn run_inner(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    stop: CancellationToken,
    channels: Channels,
    receive: &mut Sink<'_>,
    security: Option<Peer>,
) {
    let (projection_jobs, jobs) = mpsc::channel(MAX_CONTROLS);
    // Keep projections as a sibling of drive, not a branch inside it. A
    // dispatch resolving a session may queue behind a listing on the same
    // mutex. Poll both even while dispatch is parked, and drop both with the
    // link. No detached listing task has to be joined or aborted.
    tokio::select! {
        biased;
        _ = stop.cancelled() => {},
        _ = project_lists(jobs) => {},
        _ = drive(stream, channels, receive, security, projection_jobs) => {},
    }
}

async fn while_live<T>(live: &impl Fn() -> bool, future: impl Future<Output = T>) -> Option<T> {
    tokio::pin!(future);
    poll_fn(|cx| {
        if live() {
            future.as_mut().poll(cx).map(Some)
        } else {
            Poll::Ready(None)
        }
    })
    .await
}

async fn drive(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    mut channels: Channels,
    receive: &mut Sink<'_>,
    mut security: Option<Peer>,
    projection_jobs: mpsc::Sender<ProjectionJob>,
) {
    let guard = security.as_ref().map(Peer::guard);
    let mut app = Application::new(projection_jobs);
    let live = || {
        guard
            .as_ref()
            .is_none_or(|(gate, stop)| gate.live() && !stop.is_cancelled())
    };
    let (mut rx, mut tx) = transport::split(stream);
    let mut writer = Writer::default();
    let mut ready = false;
    let error = 'connection: loop {
        let deadline = if ready { FRAME_DEADLINE } else { IO_DEADLINE };
        let next = timeout(deadline, wire::read(&mut rx));
        tokio::pin!(next);
        loop {
            writer.discard_grants(|id| app.uploads.get(&id).is_some_and(|u| !u.fence.live()));
            if let Err(code) = app
                .finish_drained(&mut channels, &mut writer)
                .and_then(|()| writer.select(ready, &mut channels))
            {
                break 'connection code;
            }
            let stall = if ready { channels.next_stall() } else { None };
            tokio::select! {
                result = &mut next => {
                    let frame = match result {
                        Ok(Ok(Some(frame))) => frame,
                        Ok(Ok(None) | Err(ReadError::Transport)) => return,
                        Ok(Err(ReadError::Malformed)) => break 'connection Code::ProtocolError,
                        Err(_) => break 'connection Code::Timeout,
                    };
                    if !live() { return; }
                    match dispatch(frame, &mut ready, &mut channels, receive, security.as_mut(), &mut app).await
                        .and_then(|reply| reply.map_or(Ok(()), |packet| writer.respond(packet)))
                    {
                        Ok(()) => break,
                        Err(code) => break 'connection code,
                    }
                }
                result = async {
                    match app.open.as_mut() {
                        Some(open) => (&mut open.task).await.unwrap_or_else(|_| Err(Code::ConnectFailed.into())),
                        None => pending().await,
                    }
                } => {
                    let open = app.open.take().expect("completed pending open");
                    if let Err(code) = writer.respond(open.finish(result)) {
                        break 'connection code;
                    }
                }
                reply = async {
                    match app.projections.front_mut() {
                        Some(reply) => reply.await,
                        None => pending().await,
                    }
                } => {
                    app.projections.pop_front();
                    if let Err(code) = reply.map_err(|_| Code::Canceled).and_then(|packet| writer.respond(packet)) {
                        break 'connection code;
                    }
                }
                Some((id, event)) = app.events.recv() => {
                    if let Err(code) = app.output(id, event, &mut channels, &mut writer) {
                        break 'connection code;
                    }
                }
                Some((id, event)) = app.file_events.recv() => {
                    if let Err(code) = app.file_output(id, event, &mut channels, &mut writer) {
                        break 'connection code;
                    }
                }
                Some((id, event)) = app.upload_events.recv() => {
                    if let Err(code) = app.upload_output(id, event, &mut channels, &mut writer) {
                        break 'connection code;
                    }
                }
                result = async {
                    match security.as_mut() {
                        Some(peer) => peer.notification().await,
                        None => pending().await,
                    }
                } => {
                    let reply = result.and_then(|value| writer.respond(Packet(wire::control(value), Effect::Finish)));
                    if let Err(code) = reply { break 'connection code; }
                }
                result = async {
                    match writer.writing.as_mut() {
                        Some(writing) => {
                            if let Effect::Data(id) = writing.packet.1 {
                                if writing.sent == 0 && app.downloads.get(&id).is_some_and(|d| !d.fence.live()) {
                                    return Ok(false);
                                }
                            }
                            let fence = match writing.packet.1 {
                                Effect::Open(id) | Effect::Grant(id, _) => app.ptys.get(&id).map(|p| p.share.clone())
                                    .or_else(|| app.uploads.get(&id).map(|u| u.fence.share.clone())),
                                Effect::Data(id) => app.ptys.get(&id).map(|p| p.share.clone()),
                                _ => None,
                            };
                            let projection = match &writing.packet.1 {
                                Effect::Projection(shares) => Some(shares.clone()),
                                _ => None,
                            };
                            while_live(&|| live() && fence.as_ref().is_none_or(Share::live)
                                && projection.as_ref().is_none_or(|shares| shares.iter().all(Share::live)), writing.advance(&mut tx))
                            .await
                            .unwrap_or_else(|| Err(io::ErrorKind::Interrupted.into()))
                        }
                        None => pending().await,
                    }
                } => match result {
                    Ok(true) => {
                        let packet = writer.writing.take().expect("finished frame").packet;
                        if matches!(packet.1, Effect::Finish) { return; }
                        if let Effect::Open(id) = packet.1 {
                            if let (Some(pty), Some((gate, _))) = (app.ptys.get_mut(&id), &guard) {
                                pty.announce(&gate.terminal_ui, id);
                            }
                            if let Some(download) = app.downloads.get_mut(&id) {
                                download.pending.take();
                                download.acknowledge();
                            }
                            if let Some(upload) = app.uploads.get_mut(&id) {
                                upload.pending.take();
                                if let Some(written) = upload.opened.take() { let _ = written.send(()); }
                            }
                        }
                        if let Effect::Data(id) = packet.1 {
                            if let Err(code) = app.download_written(id, packet.0.len() - DATA_OFFSET, &mut writer) {
                                break 'connection code;
                            }
                        }
                        if let Effect::Grant(id, bytes) = packet.1 {
                            if channels.contains(id) || channels.desktop_closed(id) {
                                if let Err(code) = channels.grant(id, bytes) {
                                    break 'connection code;
                                }
                            }
                        }
                    }
                    Ok(false) => {},
                    Err(_) => return,
                },
                id = async {
                    match stall {
                        Some((deadline, id)) => { sleep_until(deadline).await; id }
                        None => pending().await,
                    }
                } => {
                    if app.downloads.contains_key(&id) {
                        if let Err(code) = app.end_download(id, Some(Code::Backpressure), &mut channels, &mut writer) {
                            break 'connection code;
                        }
                        continue;
                    }
                    let closed = if app.ptys.get(&id).is_some_and(Pty::closing) {
                        app.desktop_close(id, &mut channels)
                    } else {
                        app.finish_pty(id, Some(Code::Backpressure));
                        channels.close(id).map(|()| Packet::closed(id, Some(Code::Backpressure)))
                    };
                    if let Err(code) = closed.and_then(|packet| writer.respond(packet)) {
                        break 'connection code;
                    }
                }
            }
        }
    };
    // A write can be parked in the OS when the machine sleeps. Test the fence
    // on every poll, including a fatal writer finishing a partial frame.
    app.ptys.clear();
    app.uploads.clear();
    app.open.take();
    app.projections.clear();
    let _ = while_live(&live, writer.fatal(&mut tx, error)).await;
}

async fn dispatch(
    frame: Frame,
    ready: &mut bool,
    channels: &mut Channels,
    receive: &mut Sink<'_>,
    security: Option<&mut Peer>,
    app: &mut Application,
) -> Result<Option<Packet>, Code> {
    if !*ready {
        return match frame {
            Frame::Control(Control::Hello { versions }) if versions.contains(&VERSION) => {
                *ready = true;
                Ok(Some(Packet::json(
                    json!({"type":"hello.ok","version":VERSION}),
                )))
            }
            Frame::Control(Control::Hello { .. }) => Err(Code::VersionUnsupported),
            _ => Err(Code::ProtocolError),
        };
    }
    let reply = match frame {
        Frame::Control(Control::Hello { .. }) => return Err(Code::ProtocolError),
        Frame::Control(
            handshake @ (Control::PairStart { .. }
            | Control::PairProof { .. }
            | Control::AuthStart { .. }
            | Control::AuthProof { .. }),
        ) => {
            let response = match security {
                Some(peer) => peer.control(handshake).await?,
                None => return Err(Code::Unauthenticated),
            };
            Packet::json(response)
        }
        Frame::Control(Control::Request { rid, op, params }) => {
            if rid.is_empty() || rid.len() > 64 || op.is_empty() {
                return Err(Code::ProtocolError);
            }
            let event = AuditEvent::operation(&op);
            let session = event
                .filter(|_| op != "session.open")
                .and_then(|_| params.get("session")?.as_str()?.parse::<Uuid>().ok());
            let Some((peer, device)) = security.as_ref().and_then(|p| p.device().map(|id| (p, id)))
            else {
                if let (Some(peer), Some(event)) = (security, event) {
                    peer.guard()
                        .0
                        .audit
                        .record(event, None, session, Code::Unauthenticated);
                }
                return Ok(Some(Packet::response(rid, Err(Code::Unauthenticated))));
            };
            if app.requests.len() == 4096 {
                return Err(Code::Backpressure);
            }
            if !app.requests.insert(rid.clone()) {
                return Err(Code::ProtocolError);
            }
            let (gate, _) = peer.guard();
            let audit = gate.audit.clone();
            let rejected = |code| {
                if let Some(event) = event {
                    audit.record(event, Some(device), session, code);
                }
            };
            let params = Value::Object(params);
            let result = match op.as_str() {
                "sessions.list" | "profiles.list" => {
                    let list = if op == "sessions.list" {
                        ListProjection::Sessions
                    } else {
                        match serde_json::from_value(params) {
                            Ok(params) => ListProjection::Profiles(params),
                            Err(_) => {
                                return Ok(Some(Packet::response(rid, Err(Code::InvalidParams))))
                            }
                        }
                    };
                    if app.projections.len() == MAX_CONTROLS {
                        Err(Code::Backpressure)
                    } else {
                        let (reply, pending) = oneshot::channel();
                        app.projection_jobs
                            .try_send(ProjectionJob {
                                list,
                                gate,
                                device,
                                stop: peer.stop(),
                                rid,
                                reply,
                            })
                            .map_err(|_| Code::Backpressure)?;
                        app.projections.push_back(pending);
                        return Ok(None);
                    }
                }
                "session.open" if app.open.is_some() => Err(Code::Backpressure),
                "session.open" => match serde_json::from_value::<OpenProfile>(params) {
                    Ok(params) => {
                        app.open = Some(PendingOpen::start(
                            gate,
                            rid,
                            audit,
                            device,
                            peer.stop().child_token(),
                            params.profile,
                        ));
                        return Ok(None);
                    }
                    Err(_) => Err(Code::InvalidParams),
                },
                "terminal.open" => match serde_json::from_value(params) {
                    Ok(params) => match channels.open() {
                        Ok(id) => {
                            match terminal::start(
                                gate,
                                device,
                                peer.lease(),
                                params,
                                id,
                                rid.clone(),
                                app.sender.clone(),
                            )
                            .await
                            {
                                Ok(pty) => {
                                    app.ptys.insert(id, pty);
                                    return Ok(None);
                                }
                                Err(code) => {
                                    channels.close(id)?;
                                    Err(code)
                                }
                            }
                        }
                        Err(code) => Err(code),
                    },
                    Err(_) => Err(Code::InvalidParams),
                },
                "terminal.resize" => app.resize(params),
                op @ ("sftp.list" | "sftp.stat" | "sftp.download") => {
                    let (kind, channel) = match op {
                        "sftp.list" => (sftp::Kind::List, None),
                        "sftp.stat" => (sftp::Kind::Stat, None),
                        _ => match channels.open() {
                            Ok(id) => (sftp::Kind::Download, Some(id)),
                            Err(code) => {
                                rejected(code);
                                return Ok(Some(Packet::response(rid, Err(code))));
                            }
                        },
                    };
                    match sftp::start(
                        peer,
                        device,
                        kind,
                        params,
                        rid.clone(),
                        channel,
                        app.file_sender.clone(),
                    )
                    .await
                    {
                        Ok(download) => {
                            if let (Some(id), Some(download)) = (channel, download) {
                                app.downloads.insert(id, download);
                            }
                            return Ok(None);
                        }
                        Err(code) => {
                            if let Some(id) = channel {
                                channels.close(id)?;
                            }
                            Err(code)
                        }
                    }
                }
                "sftp.upload" => match channels.open() {
                    Ok(id) => match upload::start(
                        peer,
                        device,
                        params,
                        rid.clone(),
                        id,
                        app.upload_sender.clone(),
                    )
                    .await
                    {
                        Ok(upload) => {
                            app.uploads.insert(id, upload);
                            return Ok(None);
                        }
                        Err(code) => {
                            channels.close(id)?;
                            Err(code)
                        }
                    },
                    Err(code) => Err(code),
                },
                _ => Err(Code::Unsupported),
            };
            if let Some(code) = result.as_ref().err() {
                rejected(*code);
            }
            Packet::response(rid, result)
        }
        Frame::Control(Control::Ping) => Packet::json(json!({"type":"pong"})),
        Frame::Control(Control::Other) => Packet::error(Code::Unsupported),
        Frame::Control(Control::Credit { channel, bytes }) => {
            if bytes.get() > WINDOW {
                return Err(Code::ProtocolError);
            }
            if channels.provisioned() || security.as_ref().is_some_and(|p| p.device().is_some()) {
                let id = channel.get();
                if security.is_some() && !channels.desktop_closed(id) && !app.download_announced(id)
                {
                    app.announced(id)?;
                }
                channels.credit(id, bytes.get())?;
                return Ok(None);
            }
            Packet::error(Code::Unauthenticated)
        }
        Frame::Control(Control::Cancel {
            channel: None,
            rid: Some(rid),
        }) => {
            if security.as_ref().is_none_or(|p| p.device().is_none()) {
                return Ok(Some(Packet::error(Code::Unauthenticated)));
            }
            if rid.is_empty() || rid.len() > 64 {
                return Err(Code::ProtocolError);
            }
            if let Some(open) = app
                .open
                .as_ref()
                .filter(|open| open.rid.as_ref() == Some(&rid))
            {
                // The worker reports the outcome. If publication already won,
                // a cancel must not claim the desktop session was not opened.
                open.stop.cancel();
            }
            return Ok(None);
        }
        Frame::Control(
            control @ (Control::Cancel {
                channel: Some(channel),
                rid: None,
            }
            | Control::Close { channel }),
        ) => {
            if channels.provisioned() || security.as_ref().is_some_and(|p| p.device().is_some()) {
                let id = channel.get();
                let code = matches!(control, Control::Cancel { .. }).then_some(Code::Canceled);
                if let Some(upload) = app.uploads.get_mut(&id).filter(|u| u.pending.is_none()) {
                    upload.stop(Code::Canceled);
                    // The worker owns cleanup and reports what actually happened if
                    // this races a commit that was already sent to the SFTP server.
                    return Ok(None);
                }
                if app.download_announced(id) {
                    if let Some(mut download) = app.downloads.remove(&id) {
                        download.audit.finish(Some(Code::Canceled));
                    }
                    channels.desktop_close(id)?;
                    return Ok(Some(Packet::closed(id, code)));
                }
                if security.is_some() {
                    if channels.desktop_closed(id) {
                        return Ok(None);
                    }
                    if app.announced(id)?.closing() {
                        return Ok(Some(app.desktop_close(id, channels)?));
                    }
                    app.finish_pty(id, code);
                }
                channels.close(id)?;
                Packet::closed(id, code)
            } else {
                Packet::error(Code::Unauthenticated)
            }
        }
        Frame::Control(Control::Cancel { .. }) => return Err(Code::ProtocolError),
        Frame::Data(id, sequence, data) => {
            let len = data.len() as u32;
            if security.is_some() {
                if channels.desktop_closed(id) {
                    channels.accept(id, sequence, len)?;
                    return Ok(None);
                }
                if let Some(upload) = app.uploads.get_mut(&id).filter(|u| u.pending.is_none()) {
                    channels.accept(id, sequence, len)?;
                    if upload.fence.live()
                        && matches!(
                            upload.input.try_send(data),
                            Err(mpsc::error::TrySendError::Full(_))
                        )
                    {
                        upload.stop(Code::Backpressure);
                    }
                    return Ok(None);
                }
                let pty = app.announced(id)?;
                channels.accept(id, sequence, len)?;
                if pty.ended || pty.closing() {
                    return Ok(None);
                }
                if pty.input.try_send(Input::Data(data)).is_err() {
                    app.finish_pty(id, Some(Code::Backpressure));
                    channels.close(id)?;
                    return Ok(Some(Packet::closed(id, Some(Code::Backpressure))));
                }
                return Ok(None);
            }
            channels.accept(id, sequence, len)?;
            if !receive(id, data)? {
                return Ok(None);
            }
            Packet::credit(id, len)
        }
    };
    Ok(Some(reply))
}

type OpenResult = Result<(SessionView, Share), OpenError>;

struct PendingOpen {
    rid: Option<String>,
    audit: Arc<Audit>,
    device: Uuid,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<OpenResult>,
}

impl PendingOpen {
    fn start(
        gate: Arc<super::pairing::Gate>,
        rid: String,
        audit: Arc<Audit>,
        device: Uuid,
        stop: CancellationToken,
        profile: Uuid,
    ) -> Self {
        let deadline = Instant::now() + OPEN_DEADLINE;
        let worker_stop = stop.clone();
        // Even an unrelated dispatch awaiting application state must not park
        // this deadline or the cleanup of a canceled connection.
        let task = tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = worker_stop.cancelled() => Err(Code::Canceled.into()),
                result = timeout_at(deadline, Policy::open(&gate, device, &worker_stop, profile, deadline)) => {
                    result.unwrap_or_else(|_| Err(Code::Timeout.into()))
                }
            }
        });
        Self {
            rid: Some(rid),
            audit,
            device,
            stop,
            task,
        }
    }

    fn finish(mut self, result: OpenResult) -> Packet {
        let code = result.as_ref().err().map(|error| error.0);
        let local = result.as_ref().ok().map(|(_, share)| share.local);
        self.audit.record(
            AuditEvent::SessionOpen,
            Some(self.device),
            local,
            Outcome::from_error(code),
        );
        Packet::opened(self.rid.take().expect("pending request id"), result)
    }
}

impl Drop for PendingOpen {
    fn drop(&mut self) {
        // Dropping a JoinHandle alone would detach it. The link owns this job
        // until publication, including on transport EOF and listener shutdown.
        self.stop.cancel();
        self.task.abort();
        if self.rid.is_some() {
            self.audit.record(
                AuditEvent::SessionOpen,
                Some(self.device),
                None,
                Code::Canceled,
            );
        }
    }
}

struct Application {
    open: Option<PendingOpen>,
    projection_jobs: mpsc::Sender<ProjectionJob>,
    // Counts queued, executing and completed-but-not-yet-dequeued listings.
    projections: VecDeque<oneshot::Receiver<Packet>>,
    ptys: BTreeMap<u32, Pty>,
    downloads: BTreeMap<u32, Download>,
    uploads: BTreeMap<u32, Upload>,
    upload_sender: mpsc::Sender<(u32, upload::Event)>,
    upload_events: mpsc::Receiver<(u32, upload::Event)>,
    file_sender: mpsc::Sender<(u32, sftp::Event)>,
    file_events: mpsc::Receiver<(u32, sftp::Event)>,
    requests: HashSet<String>,
    sender: mpsc::Sender<(u32, Output)>,
    events: mpsc::Receiver<(u32, Output)>,
}

impl Application {
    fn new(projection_jobs: mpsc::Sender<ProjectionJob>) -> Self {
        let (sender, events) = mpsc::channel(8);
        let (file_sender, file_events) = mpsc::channel(8);
        let (upload_sender, upload_events) = mpsc::channel(8);
        Self {
            open: None,
            projection_jobs,
            projections: VecDeque::new(),
            uploads: BTreeMap::new(),
            upload_sender,
            upload_events,
            ptys: BTreeMap::new(),
            downloads: BTreeMap::new(),
            file_sender,
            file_events,
            requests: HashSet::new(),
            sender,
            events,
        }
    }

    fn announced(&self, id: u32) -> Result<&Pty, Code> {
        self.ptys
            .get(&id)
            .filter(|p| p.announced && p.share.live())
            .ok_or(Code::ProtocolError)
    }

    fn download_announced(&self, id: u32) -> bool {
        self.downloads.get(&id).is_some_and(|d| d.pending.is_none())
    }

    fn file_output(
        &mut self,
        id: u32,
        event: sftp::Event,
        channels: &mut Channels,
        writer: &mut Writer,
    ) -> Result<(), Code> {
        use sftp::Event;
        let event = match event {
            Event::Metadata(rid, share, result) => {
                let result = if share.live() {
                    result
                } else {
                    Err(Code::SessionGone)
                };
                let success = result.is_ok();
                let mut reply = Packet::response(rid, result);
                if success {
                    reply.1 = Effect::Projection(vec![share]);
                }
                return writer.respond(reply);
            }
            event => event,
        };
        let Some(download) = self.downloads.get_mut(&id) else {
            return Ok(());
        };
        if !download.fence.live() {
            return self.end_download(id, Some(Code::SessionGone), channels, writer);
        }
        match event {
            Event::Opened(size, written) => {
                download.written = Some(written);
                let rid = download.pending.clone().expect("one download open");
                let mut reply = Packet::response(rid, Ok(json!({"channel":id,"size":size})));
                reply.1 = Effect::Open(id);
                writer.respond(reply)
            }
            Event::Chunk(data, written) => match channels.queue(id, data) {
                Ok(()) => {
                    download.written = Some(written);
                    Ok(())
                }
                Err(code) => self.end_download(id, Some(code), channels, writer),
            },
            Event::End(result) => self.end_download(id, result.err(), channels, writer),
            Event::Metadata(..) => unreachable!(),
        }
    }

    fn download_written(&mut self, id: u32, len: usize, writer: &mut Writer) -> Result<(), Code> {
        let Some(download) = self.downloads.get_mut(&id).filter(|d| d.fence.live()) else {
            return Ok(());
        };
        download.bytes = download
            .bytes
            .checked_add(len as u64)
            .ok_or(Code::SftpFailed)?;
        download.sequence += 1;
        writer.respond(Packet::json(
            json!({"type":"progress","channel":id,"bytes":download.bytes}),
        ))?;
        download.acknowledge();
        Ok(())
    }

    fn end_download(
        &mut self,
        id: u32,
        code: Option<Code>,
        channels: &mut Channels,
        writer: &mut Writer,
    ) -> Result<(), Code> {
        let mut download = self.downloads.remove(&id).expect("active download");
        download.audit.finish(code);
        if download.pending.is_some() && writer.discard_open(id) {
            channels.close(id)?;
            let rid = download.pending.take().expect("pending open");
            return writer.respond(Packet::response(rid, Err(code.unwrap_or(Code::SftpFailed))));
        }
        channels.desktop_close(id)?;
        writer.respond(match code {
            Some(code) => Packet::closed(id, Some(code)),
            None => Packet::downloaded(id, &download),
        })
    }

    fn upload_output(
        &mut self,
        id: u32,
        event: upload::Event,
        channels: &mut Channels,
        writer: &mut Writer,
    ) -> Result<(), Code> {
        let upload = self.uploads.get_mut(&id).expect("active upload");
        match event {
            upload::Event::Opened(size, credit, ack) => {
                if !upload.fence.live() {
                    return Ok(());
                }
                upload.opened = Some(ack);
                let rid = upload.pending.clone().expect("one upload open");
                let mut response = Packet::response(rid, Ok(json!({"channel":id,"size":size})));
                response.1 = Effect::Open(id);
                writer.respond(response)?;
                if credit > 0 {
                    writer.respond(Packet::credit(id, credit))?;
                }
                Ok(())
            }
            upload::Event::Wrote(bytes, grant) => {
                if !upload.fence.live() {
                    return Ok(());
                }
                writer.respond(Packet::json(
                    json!({"type":"progress","channel":id,"bytes":bytes}),
                ))?;
                if grant > 0 {
                    writer.respond(Packet::credit(id, grant))?;
                }
                Ok(())
            }
            upload::Event::End(result) => {
                let mut upload = self.uploads.remove(&id).unwrap();
                let result = result.map_err(|mut failure| {
                    if failure.code == Code::Canceled {
                        failure.code = upload.stopped.unwrap_or(failure.code);
                    }
                    failure
                });
                if let Some(rid) = upload.pending.take().filter(|_| writer.discard_open(id)) {
                    writer.discard_grants(|channel| channel == id);
                    channels.close(id)?;
                    return writer.respond(Packet::response(
                        rid,
                        Err(result
                            .err()
                            .map_or(Code::SftpFailed, |failure| failure.code)),
                    ));
                }
                channels.desktop_close(id)?;
                writer.respond(match result {
                    Ok(value) => {
                        Packet::transferred(id, value.sequence, value.bytes, value.cleanup_warning)
                    }
                    Err(failure) => {
                        Packet::closed_with_recovery(id, Some(failure.code), failure.backup_path)
                    }
                })
            }
        }
    }

    fn resize(&self, params: Value) -> Result<Value, Code> {
        let resize: terminal::Resize =
            serde_json::from_value(params).map_err(|_| Code::InvalidParams)?;
        terminal::dimensions(resize.cols, resize.rows)?;
        let pty = self
            .announced(resize.channel)
            .ok()
            .filter(|p| !p.ended && !p.closing())
            .ok_or(Code::SessionGone)?;
        pty.input
            .try_send(Input::Resize(resize.cols, resize.rows))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => Code::Backpressure,
                mpsc::error::TrySendError::Closed(_) => Code::SessionGone,
            })?;
        Ok(json!({}))
    }

    fn output(
        &mut self,
        id: u32,
        event: Output,
        channels: &mut Channels,
        writer: &mut Writer,
    ) -> Result<(), Code> {
        let Some(pty) = self.ptys.get_mut(&id) else {
            return Ok(());
        };
        if pty.announced && pty.closing() {
            return writer.respond(self.desktop_close(id, channels)?);
        }
        let code = match event {
            Output::Opened => {
                let rid = pty.pending.take().expect("one open result");
                let mut response = Packet::response(rid, Ok(json!({"channel":id})));
                response.1 = Effect::Open(id);
                writer.respond(response)?;
                return writer.respond(Packet::credit(id, terminal::INPUT_CREDIT));
            }
            Output::Data(data) => match channels.queue(id, data) {
                Ok(()) => return Ok(()),
                Err(code) => code,
            },
            Output::Consumed(bytes) => return writer.respond(Packet::credit(id, bytes)),
            Output::End(code) => {
                if let Some(rid) = pty.pending.take() {
                    let code = code.unwrap_or_else(|| {
                        tracing::warn!(
                            stage = "open_completion",
                            "Remote terminal ended without an open result or an SSH error"
                        );
                        Code::TerminalFailed
                    });
                    self.finish_pty(id, Some(code));
                    channels.close(id)?;
                    return writer.respond(Packet::response(rid, Err(code)));
                }
                if let Some(code) = code {
                    code
                } else {
                    pty.end();
                    return Ok(());
                }
            }
        };
        self.finish_pty(id, Some(code));
        channels.close(id)?;
        writer.respond(Packet::closed(id, Some(code)))
    }

    fn finish_pty(&mut self, id: u32, code: Option<Code>) {
        if let Some(mut pty) = self.ptys.remove(&id) {
            pty.audit.finish(code);
        }
    }

    fn desktop_close(&mut self, id: u32, channels: &mut Channels) -> Result<Packet, Code> {
        self.finish_pty(id, Some(Code::Canceled));
        channels.desktop_close(id)?;
        Ok(Packet::closed(id, Some(Code::Canceled)))
    }

    fn finish_drained(&mut self, channels: &mut Channels, writer: &mut Writer) -> Result<(), Code> {
        while let Some((&id, _)) = self.downloads.iter().find(|(_, d)| !d.fence.live()) {
            self.end_download(id, Some(Code::SessionGone), channels, writer)?;
        }
        while let Some((&id, _)) = self.ptys.iter().find(|(_, p)| p.announced && p.closing()) {
            writer.respond(self.desktop_close(id, channels)?)?;
        }
        while let Some((&id, _)) = self.ptys.iter().find(|(_, pty)| !pty.share.live()) {
            self.output(id, Output::End(Some(Code::SessionGone)), channels, writer)?;
        }
        while let Some((&id, _)) = self.ptys.iter().find(|(id, pty)| {
            pty.ended
                && pty.announced
                && channels.drained(**id)
                && !writer
                    .writing
                    .as_ref()
                    .is_some_and(|w| matches!(w.packet.1, Effect::Data(writing) if writing == **id))
        }) {
            self.finish_pty(id, None);
            channels.close(id)?;
            writer.respond(Packet::closed(id, None))?;
        }
        Ok(())
    }
}

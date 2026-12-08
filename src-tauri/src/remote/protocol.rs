//! Transport-independent v1 desktop peer. Negotiation is not authentication.
use super::{
    auth_peer::Peer,
    flow::WINDOW,
    wire::{self, Control, Frame, ReadError, VERSION},
};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    future::{pending, poll_fn, Future},
    io,
    task::Poll,
    time::Duration,
};
use tokio::{
    io::{self as transport, AsyncRead, AsyncWrite, AsyncWriteExt},
    time::{sleep_until, timeout, timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;

pub(super) use super::{flow::Channels, wire::Code};

const MAX_CONTROLS: usize = 16;
const IO_DEADLINE: Duration = Duration::from_secs(5);
const FRAME_DEADLINE: Duration = Duration::from_secs(30);

// True means this chunk's capacity can be re-granted now; false means the
// downstream sink has accepted the chunk but still occupies that capacity.
type Sink<'a> = dyn FnMut(u32, Vec<u8>) -> Result<bool, Code> + Send + 'a;

#[derive(Clone, Copy)]
enum Effect {
    None,
    Data(u32),
    Grant(u32, u32),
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

    fn closed(id: u32, code: Option<Code>) -> Self {
        let mut value = json!({"type":"closed","channel":id});
        if let Some(code) = code {
            value["code"] = json!(code);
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
    tokio::select! {
        biased;
        _ = stop.cancelled() => {},
        _ = drive(stream, channels, receive, security) => {},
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
) {
    let guard = security.as_ref().map(Peer::guard);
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
            if let Err(code) = writer.select(ready, &mut channels) {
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
                    match dispatch(frame, &mut ready, &mut channels, receive, security.as_mut()).await
                        .and_then(|reply| reply.map_or(Ok(()), |packet| writer.respond(packet)))
                    {
                        Ok(()) => break,
                        Err(code) => break 'connection code,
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
                        Some(writing) => while_live(&live, writing.advance(&mut tx))
                            .await
                            .unwrap_or_else(|| Err(io::ErrorKind::Interrupted.into())),
                        None => pending().await,
                    }
                } => match result {
                    Ok(true) => {
                        let packet = writer.writing.take().expect("finished frame").packet;
                        if matches!(packet.1, Effect::Finish) { return; }
                        if let Effect::Grant(id, bytes) = packet.1 {
                            if channels.contains(id) {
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
                    if let Err(code) = channels.close(id)
                        .and_then(|()| writer.respond(Packet::closed(id, Some(Code::Backpressure))))
                    {
                        break 'connection code;
                    }
                }
            }
        }
    };
    // A write can be parked in the OS when the machine sleeps. Test the fence
    // on every poll, including a fatal writer finishing a partial frame.
    let _ = while_live(&live, writer.fatal(&mut tx, error)).await;
}

async fn dispatch(
    frame: Frame,
    ready: &mut bool,
    channels: &mut Channels,
    receive: &mut Sink<'_>,
    security: Option<&mut Peer>,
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
        Frame::Control(Control::Request { rid, op, .. }) => {
            if rid.is_empty() || rid.len() > 64 || op.is_empty() {
                return Err(Code::ProtocolError);
            }
            // N3 authenticates a peer but grants no operations or channels.
            let code = if security.is_some_and(|peer| peer.authenticated()) {
                Code::Unsupported
            } else {
                Code::Unauthenticated
            };
            Packet::json(json!({"type":"response","rid":rid,"error":{"code":code}}))
        }
        Frame::Control(Control::Ping) => Packet::json(json!({"type":"pong"})),
        Frame::Control(Control::Other) => Packet::error(Code::Unsupported),
        Frame::Control(Control::Credit { channel, bytes }) => {
            if bytes.get() > WINDOW {
                return Err(Code::ProtocolError);
            }
            if channels.provisioned() {
                channels.credit(channel.get(), bytes.get())?;
                return Ok(None);
            }
            Packet::error(Code::Unauthenticated)
        }
        Frame::Control(control @ (Control::Cancel { channel } | Control::Close { channel })) => {
            if channels.provisioned() {
                let id = channel.get();
                channels.close(id)?;
                let code = matches!(control, Control::Cancel { .. }).then_some(Code::Canceled);
                Packet::closed(id, code)
            } else {
                Packet::error(Code::Unauthenticated)
            }
        }
        Frame::Data(id, sequence, data) => {
            let len = data.len() as u32;
            channels.accept(id, sequence, len)?;
            if !receive(id, data)? {
                return Ok(None);
            }
            Packet(
                wire::control(json!({"type":"credit","channel":id,"bytes":len})),
                Effect::Grant(id, len),
            )
        }
    };
    Ok(Some(reply))
}

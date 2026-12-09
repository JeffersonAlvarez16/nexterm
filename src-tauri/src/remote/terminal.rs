//! One SSH channel per phone terminal; never inserted into the desktop PTY map.
use std::{sync::Arc, time::Duration};

use russh::ChannelMsg;
use serde::Deserialize;
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    ssh::{
        session::{open_ssh_channel, ssh_request, SSH_REQUEST_TIMEOUT},
        terminal::{request_phone_pty, request_phone_shell},
    },
    state::SharedSshHandle,
};

use super::{
    desktop::{ActiveRegistration, ApprovalRequest, Desktop, Fence},
    pairing::{Gate, Link},
    policy::Share,
    wire::{Code, MAX_CHUNK},
};

pub(super) enum Target {
    Ssh(SharedSshHandle),
    #[cfg(test)]
    Fixture(super::n3_tests::TestSsh),
}

impl Target {
    async fn open(
        &self,
        stop: &CancellationToken,
    ) -> Result<russh::Channel<russh::client::Msg>, Code> {
        match self {
            Self::Ssh(ssh) => open_ssh_channel(ssh, stop).await,
            #[cfg(test)]
            Self::Fixture(ssh) => ssh.open(stop).await,
        }
        .map_err(|error| terminal_failed("channel_open", error))
    }
}

fn terminal_failed(stage: &'static str, error: impl std::fmt::Display) -> Code {
    tracing::warn!(stage, error = %error, "Remote terminal SSH operation failed");
    Code::TerminalFailed
}

pub(super) const INPUT_CREDIT: u32 = MAX_CHUNK as u32;

#[derive(Deserialize)]
pub(super) struct Open {
    session: Uuid,
    cols: u32,
    rows: u32,
}

#[derive(Deserialize)]
pub(super) struct Resize {
    pub(super) channel: u32,
    pub(super) cols: u32,
    pub(super) rows: u32,
}

pub(super) fn dimensions(cols: u32, rows: u32) -> Result<(), Code> {
    if (1..=512).contains(&cols) && (1..=256).contains(&rows) {
        Ok(())
    } else {
        Err(Code::InvalidParams)
    }
}

pub(super) enum Input {
    Data(Vec<u8>),
    Resize(u32, u32),
}

pub(super) enum Output {
    Opened,
    Data(Vec<u8>),
    Consumed(u32),
    End(Option<Code>),
}

pub(super) struct Pty {
    pub(super) pending: Option<String>,
    pub(super) ended: bool,
    pub(super) announced: bool,
    pub(super) share: Share,
    pub(super) input: mpsc::Sender<Input>,
    stop: CancellationToken,
    device: Uuid,
    session_label: String,
    registration: Option<ActiveRegistration>,
}

impl Pty {
    pub(super) fn announce(&mut self, desktop: &Arc<Desktop>, id: u32) {
        self.announced = true;
        if !self.ended {
            self.registration = Some(desktop.track(
                self.device,
                self.session_label.clone(),
                id,
                Fence {
                    share: self.share.clone(),
                    stop: self.stop.clone(),
                },
            ));
        }
    }

    pub(super) fn end(&mut self) {
        self.ended = true;
        self.registration.take();
    }

    pub(super) fn closing(&self) -> bool {
        self.stop.is_cancelled()
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

pub(super) async fn start(
    gate: Arc<Gate>,
    device: Uuid,
    link: Arc<Link>,
    params: Open,
    id: u32,
    rid: String,
    output: mpsc::Sender<(u32, Output)>,
) -> Result<Pty, Code> {
    dimensions(params.cols, params.rows)?;
    let (share, ssh, session_label) = gate.policy.resolve(device, params.session).await?;
    let permit = link
        .work_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| Code::Backpressure)?;
    let (input, mut commands) = mpsc::channel(16);
    let stop = link.stop.child_token();
    let fence = Fence {
        share: share.clone(),
        stop: stop.clone(),
    };
    let approval = share.requires_approval().then(|| ApprovalRequest {
        device,
        session: params.session,
        session_label: session_label.clone(),
        request_id: rid.clone(),
        download_path: None,
        upload: None,
    });
    let pty = Pty {
        pending: Some(rid),
        input,
        stop,
        ended: false,
        announced: false,
        share: share.clone(),
        device,
        session_label,
        registration: None,
    };
    tokio::spawn(async move {
        // Keep the device slot until the late-open/close path has finished.
        let (_lease, _permit) = (link, permit);
        let result = async {
            if let Some(request) = approval {
                if !gate.live() || !fence.live() { return Err(Code::SessionGone); }
                gate.terminal_ui.ask(request, &fence, gate.approval_ttl()).await?;
            }
            if !gate.live() || !fence.live() {
                return Err(Code::SessionGone);
            }
            // Don't drop an in-flight channel-open future when the phone leaves:
            // own the late result, then close it without issuing a PTY/shell request.
            let mut channel = ssh.open(&share.session_stop).await?;
            let result = tokio::select! {
                biased;
                _ = fence.canceled() => Err(Code::SessionGone),
                result = async {
                    if !gate.live() { return Err(Code::SessionGone); }
                    let mut stage = "request_pty";
                    ssh_request(&share.session_stop, SSH_REQUEST_TIMEOUT, async {
                        request_phone_pty(&mut channel, params.cols, params.rows).await?;
                        stage = "request_shell";
                        request_phone_shell(&mut channel).await
                    })
                    .await
                    .map_err(|error| terminal_failed(stage, error))?;
                    emit(&output, id, Output::Opened).await?;
                    loop {
                        if !gate.live() || !fence.live() { return Err(Code::SessionGone); }
                        tokio::select! {
                            command = commands.recv() => match command {
                                Some(Input::Data(data)) => {
                                    channel.data(data.as_slice()).await
                                        .map_err(|error| terminal_failed("data", error))?;
                                    emit(&output, id, Output::Consumed(data.len() as u32)).await?;
                                }
                                Some(Input::Resize(cols, rows)) => channel.window_change(cols, rows, 0, 0).await
                                    .map_err(|error| terminal_failed("window_change", error))?,
                                None => return Ok(()),
                            },
                            msg = channel.wait() => match msg {
                                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                                    for chunk in data.chunks(MAX_CHUNK) {
                                        emit(&output, id, Output::Data(chunk.to_vec())).await?;
                                    }
                                }
                                Some(ChannelMsg::Eof | ChannelMsg::Close) | None => return Ok(()),
                                _ => {},
                            },
                        }
                    }
                } => result,
            };
            let _ = timeout(Duration::from_secs(1), channel.close()).await;
            result
        }.await;
        let _ = emit(&output, id, Output::End(result.err())).await;
    });
    Ok(pty)
}

async fn emit(output: &mpsc::Sender<(u32, Output)>, id: u32, event: Output) -> Result<(), Code> {
    output.send((id, event)).await.map_err(|_| Code::Canceled)
}

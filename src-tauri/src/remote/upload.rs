//! N6: one staged upload per owned SFTP subsystem on the existing SSH connection.
use russh_sftp::{
    client::{error::Error, RawSftpSession},
    protocol::{FileAttributes, OpenFlags, Packet, StatusCode, Version},
};
use serde::Deserialize;
use serde_json::Value;
use std::future::Future;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::ssh::{
    session::{ssh_request, SSH_REQUEST_TIMEOUT},
    sftp::{is_no_such_file, open_sftp_stream},
};

use super::{
    auth_peer::Peer,
    desktop::{ApprovalRequest, Fence, UploadApproval},
    pairing::Gate,
    sftp::file_kind,
    terminal::Target,
    wire::{Code, MAX_CHUNK},
};

const HARDLINK: &str = "hardlink@openssh.com";
const POSIX_RENAME: &str = "posix-rename@openssh.com";
const FSYNC: &str = "fsync@openssh.com";

#[derive(Deserialize)]
struct Params {
    session: Uuid,
    path: String,
    size: u64,
    #[serde(default)]
    overwrite: bool,
}

pub(super) struct Upload {
    pub(super) fence: Fence,
    pub(super) pending: Option<String>,
    pub(super) opened: Option<oneshot::Sender<()>>,
    pub(super) stopped: Option<Code>,
    pub(super) input: mpsc::Sender<Vec<u8>>,
}

impl Upload {
    pub(super) fn stop(&mut self, code: Code) {
        self.stopped.get_or_insert(code);
        self.fence.stop.cancel();
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.fence.stop.cancel();
    }
}

type Events = mpsc::Sender<(u32, Event)>;

pub(super) enum Event {
    Opened(u64, u32, oneshot::Sender<()>),
    Wrote(u64, u32),
    End(Result<Published, Code>),
}

pub(super) struct Published {
    pub(super) bytes: u64,
    pub(super) sequence: u64,
    pub(super) cleanup_warning: bool,
}

pub(super) async fn start(
    peer: &Peer,
    device: Uuid,
    params: Value,
    rid: String,
    id: u32,
    events: Events,
) -> Result<Upload, Code> {
    let params: Params = serde_json::from_value(params).map_err(|_| Code::InvalidParams)?;
    let (directory, name) = params.path.rsplit_once('/').ok_or(Code::InvalidParams)?;
    if !params.path.starts_with('/')
        || params.path.len() > 4096
        || params.path.contains('\0')
        || matches!(name, "" | "." | "..")
    {
        return Err(Code::InvalidParams);
    }
    let temporary = format!("{directory}/.nexterm-upload-{}", Uuid::new_v4());
    let (gate, stop) = peer.guard();
    let (share, target, session_label) = gate
        .policy
        .resolve(device, params.session, |s| s.sftp_write)
        .await?;
    let fence = Fence {
        share,
        stop: stop.child_token(),
    };
    let link = peer.lease();
    let permit = link
        .work_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| Code::Backpressure)?;
    let (input, receive) = mpsc::channel(16);
    let upload = Upload {
        fence: fence.clone(),
        pending: Some(rid.clone()),
        opened: None,
        stopped: None,
        input,
    };
    let request = (params.overwrite || fence.share.requires_approval()).then(|| ApprovalRequest {
        device,
        session: params.session,
        session_label,
        request_id: rid,
        download_path: None,
        upload: Some(UploadApproval {
            path: params.path.clone(),
            size: params.size.to_string(),
            overwrite: params.overwrite,
        }),
    });
    tokio::spawn(async move {
        let (_link, _permit) = (link, permit);
        let mut worker = Worker {
            params,
            temporary,
            gate,
            fence,
            id,
            events,
            receive,
        };
        let result = worker.run(target, request).await;
        let _ = worker.events.send((id, Event::End(result))).await;
    });
    Ok(upload)
}

struct Worker {
    params: Params,
    temporary: String,
    gate: std::sync::Arc<Gate>,
    fence: Fence,
    id: u32,
    events: Events,
    receive: mpsc::Receiver<Vec<u8>>,
}

impl Worker {
    fn policy(&self) -> Result<(), Code> {
        if !self.gate.live() || !self.fence.share.live() {
            return Err(Code::SessionGone);
        }
        Ok(())
    }

    fn active(&self) -> Result<(), Code> {
        self.policy()?;
        if self.fence.stop.is_cancelled() {
            return Err(Code::Canceled);
        }
        Ok(())
    }

    async fn run(
        &mut self,
        target: Target,
        request: Option<ApprovalRequest>,
    ) -> Result<Published, Code> {
        self.active()?;
        if let Some(request) = request {
            self.gate
                .terminal_ui
                .ask(request, &self.fence, self.gate.approval_ttl())
                .await?;
        }
        self.active()?;
        let sftp = match target {
            Target::Ssh(ssh) => ssh_request(&self.fence.stop, SSH_REQUEST_TIMEOUT, async {
                Ok(RawSftpSession::new(
                    open_sftp_stream(&ssh, &self.fence.stop).await?,
                ))
            })
            .await
            .map_err(|_| self.active().err().unwrap_or(Code::SftpFailed))?,
            #[cfg(test)]
            Target::Fixture(_) => {
                let (client, server) = tokio::io::duplex(64 * 1024);
                self.gate
                    .policy
                    .upload_fixture
                    .lock()
                    .unwrap()
                    .as_ref()
                    .filter(|(session, _)| *session == self.fence.share.local)
                    .ok_or(Code::SftpFailed)?
                    .1
                    .send(server)
                    .map_err(|_| Code::SftpFailed)?;
                RawSftpSession::new(client)
            }
        };
        let result = self.transfer(&sftp).await;
        let _ = sftp.close_session();
        result
    }

    async fn transfer(&mut self, sftp: &RawSftpSession) -> Result<Published, Code> {
        let version = sftp.init().await.map_err(|_| Code::SftpFailed)?;
        if version.version != russh_sftp::protocol::VERSION {
            return Err(Code::SftpFailed);
        }
        self.active()?;
        self.destination(sftp).await?;
        self.active()?;
        // Do not abort an in-flight open: own its late result and clean up.
        let handle = sftp
            .open(
                self.temporary.as_str(),
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                FileAttributes {
                    permissions: Some(0o600),
                    ..FileAttributes::empty()
                },
            )
            .await
            .map_err(|_| Code::SftpFailed)?
            .handle;
        let staged = self.stage(sftp, &version, &handle).await;
        let close = sftp.close(handle).await;
        let result = match (staged, close) {
            (Ok(sequence), Ok(_)) => self.publish(sftp, &version, sequence).await,
            (Err(code), _) => Err(self.active().err().unwrap_or(code)),
            (Ok(_), Err(_)) => Err(self.active().err().unwrap_or(Code::SftpFailed)),
        };
        // A rename moves the stage; hardlink and failed operations need unlink.
        if matches!(&result, Ok((_, false))) {
            return result.map(|(published, _)| published);
        }
        let cleanup_failed = sftp
            .remove(self.temporary.as_str())
            .await
            .is_err_and(|err| !is_no_such_file(&err));
        if cleanup_failed {
            tracing::warn!("Remote upload temporary-file cleanup failed");
        }
        result.map(|(mut published, _)| {
            published.cleanup_warning = cleanup_failed;
            published
        })
    }

    async fn stage(
        &mut self,
        sftp: &RawSftpSession,
        version: &Version,
        handle: &str,
    ) -> Result<u64, Code> {
        self.active()?;
        let initial = self.params.size.min(MAX_CHUNK as u64) as u32;
        let mut ungranted = self.params.size - u64::from(initial);
        let (ack, wait) = oneshot::channel();
        self.emit(Event::Opened(self.params.size, initial, ack))
            .await?;
        self.until_canceled(wait)
            .await?
            .map_err(|_| Code::Canceled)?;
        let (mut bytes, mut sequence) = (0, 0);
        while bytes < self.params.size {
            let chunk = tokio::select! {
                biased;
                _ = self.fence.canceled() => return Err(self.active().err().unwrap_or(Code::Canceled)),
                chunk = self.receive.recv() => chunk.ok_or(Code::Canceled)?,
            };
            let len = chunk.len() as u64;
            self.active()?;
            sftp.write(handle, bytes, chunk)
                .await
                .map_err(|_| Code::SftpFailed)?;
            bytes += len;
            sequence += 1;
            let grant = ungranted.min(len);
            ungranted -= grant;
            self.emit(Event::Wrote(bytes, grant as u32)).await?;
        }
        self.active()?;
        // Writes above are acknowledged. Flush explicitly when the server supports it.
        if has(version, FSYNC) {
            sftp.fsync(handle).await.map_err(|_| Code::SftpFailed)?;
        }
        Ok(sequence)
    }

    async fn until_canceled<T>(&self, future: impl Future<Output = T>) -> Result<T, Code> {
        tokio::select! {
            biased;
            _ = self.fence.canceled() => Err(self.active().err().unwrap_or(Code::Canceled)),
            value = future => Ok(value),
        }
    }

    async fn emit(&self, event: Event) -> Result<(), Code> {
        self.until_canceled(self.events.send((self.id, event)))
            .await?
            .map_err(|_| Code::Canceled)
    }

    async fn destination(&self, sftp: &RawSftpSession) -> Result<bool, Code> {
        match sftp.lstat(self.params.path.as_str()).await {
            Ok(_) if !self.params.overwrite => Err(Code::Exists),
            Ok(attrs) if file_kind(&attrs.attrs) == "file" => Ok(true),
            Ok(_) => Err(Code::NotAFile),
            Err(error) if is_no_such_file(&error) => Ok(false),
            Err(_) => Err(Code::SftpFailed),
        }
    }

    async fn publish(
        &self,
        sftp: &RawSftpSession,
        version: &Version,
        sequence: u64,
    ) -> Result<(Published, bool), Code> {
        self.active()?;
        let exists = self.destination(sftp).await?;
        self.active()?;
        let (from, to) = (self.temporary.as_str(), self.params.path.as_str());
        let hardlink = !self.params.overwrite && has(version, HARDLINK);
        // Once dispatched, await the commit result even if the phone cancels.
        let mut removed = false;
        let commit = if hardlink {
            sftp.hardlink(from, to).await.map(drop)
        } else if self.params.overwrite && has(version, POSIX_RENAME) {
            let mut data = Vec::with_capacity(8 + from.len() + to.len());
            for path in [from, to] {
                data.extend_from_slice(&(path.len() as u32).to_be_bytes());
                data.extend_from_slice(path.as_bytes());
            }
            match sftp.extended(POSIX_RENAME, data).await {
                Ok(Packet::Status(status)) if status.status_code == StatusCode::Ok => Ok(()),
                Ok(Packet::Status(status)) => Err(status.into()),
                Ok(_) => Err(Error::UnexpectedPacket),
                Err(error) => Err(error),
            }
        } else {
            if exists {
                match sftp.remove(to).await {
                    Ok(_) => removed = true,
                    Err(error) if is_no_such_file(&error) => {}
                    Err(error) => return Err(commit_failure(&error)),
                }
                // This fallback is two operations. A revoked scope must not
                // dispatch a new write, even if the deletion already succeeded.
                if self.policy().is_err() {
                    return Err(if removed {
                        Code::DestinationRemoved
                    } else {
                        Code::SessionGone
                    });
                }
            }
            sftp.rename(from, to).await.map(drop)
        };
        if let Err(error) = commit {
            let code = commit_failure(&error);
            if code == Code::OutcomeUnknown {
                return Err(code);
            }
            if !self.params.overwrite && matches!(self.destination(sftp).await, Err(Code::Exists)) {
                return Err(Code::Exists);
            }
            return Err(if removed {
                Code::DestinationRemoved
            } else {
                code
            });
        }
        Ok((
            Published {
                bytes: self.params.size,
                sequence,
                cleanup_warning: false,
            },
            hardlink,
        ))
    }
}

fn has(version: &Version, name: &str) -> bool {
    version.extensions.get(name).is_some_and(|v| v == "1")
}

fn commit_failure(error: &Error) -> Code {
    match error {
        Error::Status(status)
            if !matches!(
                status.status_code,
                StatusCode::NoConnection | StatusCode::ConnectionLost
            ) =>
        {
            Code::SftpFailed
        }
        _ => Code::OutcomeUnknown,
    }
}

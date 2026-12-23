//! N6: one staged upload per owned SFTP subsystem on the existing SSH connection.
use russh_sftp::{
    client::{error::Error, RawSftpSession},
    protocol::{FileAttributes, OpenFlags, Version},
};
use serde::Deserialize;
use serde_json::Value;
use std::future::Future;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::ssh::{
    session::{ssh_request, SSH_REQUEST_TIMEOUT},
    sftp::{is_no_such_file, open_sftp_stream, overwrite},
};

use super::{
    audit::{Event as AuditEvent, LocalResult, Outcome},
    auth_peer::Peer,
    desktop::Fence,
    pairing::Gate,
    sftp::file_kind,
    terminal::Target,
    wire::{Code, MAX_CHUNK},
};

const HARDLINK: &str = "hardlink@openssh.com";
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
    End(Result<Published, UploadFailure>),
}

pub(super) struct UploadFailure {
    pub(super) code: Code,
    pub(super) backup_path: Option<String>,
    preserve_stage: bool,
}

impl UploadFailure {
    fn identity_unknown(backup_path: Option<String>) -> Self {
        Self {
            code: Code::OutcomeUnknown,
            backup_path,
            preserve_stage: true,
        }
    }
}

impl From<Code> for UploadFailure {
    fn from(code: Code) -> Self {
        Self {
            code,
            backup_path: None,
            preserve_stage: false,
        }
    }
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
    let (_, name) = params.path.rsplit_once('/').ok_or(Code::InvalidParams)?;
    if !params.path.starts_with('/')
        || params.path.len() > 4096
        || params.path.contains('\0')
        || matches!(name, "" | "." | "..")
    {
        return Err(Code::InvalidParams);
    }
    let temporary = overwrite::sibling(&params.path, "upload");
    let (gate, stop) = peer.guard();
    let (share, target, _) = gate.policy.resolve(device, params.session).await?;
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
    let write = gate
        .policy
        .work
        .write(Some(fence.stop.clone()))
        .map_err(|_| Code::Canceled)?;
    let (input, receive) = mpsc::channel(16);
    let upload = Upload {
        fence: fence.clone(),
        pending: Some(rid),
        opened: None,
        stopped: None,
        input,
    };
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
            write,
        };
        let result = worker.run(target).await;
        drop(worker.write);
        // Publication may finish even after the phone disconnects.
        let outcome = match &result {
            Ok(published) if published.cleanup_warning => LocalResult::CleanupWarning.into(),
            Ok(_) => LocalResult::Ok.into(),
            Err(error) => Outcome::from(error.code),
        };
        worker.gate.audit.record(
            AuditEvent::Upload,
            Some(device),
            Some(worker.params.session),
            outcome,
        );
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
    write: crate::lifecycle::work::Write,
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

    async fn run(&mut self, target: Target) -> Result<Published, UploadFailure> {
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

    async fn transfer(&mut self, sftp: &RawSftpSession) -> Result<Published, UploadFailure> {
        let version = sftp.init().await.map_err(|_| Code::SftpFailed)?;
        if version.version != russh_sftp::protocol::VERSION {
            return Err(Code::SftpFailed.into());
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
        // Snapshot the acknowledged writes by handle before closing; the name
        // may already have been replaced or may change before publication.
        let stamp = sftp
            .fstat(&handle)
            .await
            .ok()
            .and_then(|reply| overwrite::FileStamp::from_attrs(&reply.attrs));
        let close = sftp.close(handle).await;
        let result = match (staged, close) {
            (Ok(sequence), Ok(_)) => self.publish(sftp, &version, stamp, sequence).await,
            (Err(code), _) => Err(self.active().err().unwrap_or(code).into()),
            (Ok(_), Err(_)) => Err(self.active().err().unwrap_or(Code::SftpFailed).into()),
        };
        // A rename moves the stage; hardlink and failed operations need unlink
        // only if the name can still be verified and no mismatch was observed.
        if matches!(&result, Ok((_, false))) || result.as_ref().is_err_and(|f| f.preserve_stage) {
            return result.map(|(published, _)| published);
        }
        let cleanup_failed = overwrite::cleanup_stage(sftp, &self.temporary, stamp).await;
        if cleanup_failed {
            tracing::warn!("Remote upload temporary-file cleanup failed");
        }
        result.map(|(mut published, _)| {
            published.cleanup_warning |= cleanup_failed;
            published
        })
    }

    async fn stage(
        &mut self,
        sftp: &RawSftpSession,
        version: &Version,
        handle: &russh_sftp::protocol::SftpHandle,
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

    async fn destination(&self, sftp: &RawSftpSession) -> Result<Option<FileAttributes>, Code> {
        match sftp.lstat(self.params.path.as_str()).await {
            Ok(_) if !self.params.overwrite => Err(Code::Exists),
            Ok(attrs) if file_kind(&attrs.attrs) == "file" => Ok(Some(attrs.attrs)),
            Ok(_) => Err(Code::NotAFile),
            Err(error) if is_no_such_file(&error) => Ok(None),
            Err(_) => Err(Code::SftpFailed),
        }
    }

    async fn publish(
        &self,
        sftp: &RawSftpSession,
        version: &Version,
        stamp: Option<overwrite::FileStamp>,
        sequence: u64,
    ) -> Result<(Published, bool), UploadFailure> {
        self.active()?;
        let original = self.destination(sftp).await?;
        self.active()?;
        let stamp = stamp
            .filter(|stamp| stamp.has_size(self.params.size))
            .ok_or_else(|| UploadFailure::identity_unknown(None))?;
        let (from, to) = (self.temporary.as_str(), self.params.path.as_str());
        let hardlink = !self.params.overwrite && has(version, HARDLINK);
        let rename = overwrite::RenameCapabilities::from(version);
        let atomic = self.params.overwrite && rename.posix;
        let mut published = Published {
            bytes: self.params.size,
            sequence,
            cleanup_warning: false,
        };
        if let Some(attrs) = original.filter(|_| !atomic) {
            let original = overwrite::FileStamp::from_attrs(&attrs).ok_or(Code::SftpFailed)?;
            let _publication = self.write.publish().map_err(|_| Code::Canceled)?;
            // A cancel or revocation during the backup rename still permits
            // recovery, but must stop publication before it is dispatched.
            return match overwrite::replace(sftp, from, stamp, to, original, rename, || {
                self.active()
            })
            .await
            {
                Ok(cleanup_failed) => {
                    published.cleanup_warning = cleanup_failed;
                    Ok((published, false))
                }
                Err(overwrite::SwapError::Rejected(error)) => Err(commit_failure(&error).into()),
                Err(overwrite::SwapError::Stopped(code)) => Err(code.into()),
                Err(overwrite::SwapError::Uncertain { backup }) => Err(UploadFailure {
                    code: Code::OutcomeUnknown,
                    backup_path: Some(backup),
                    preserve_stage: false,
                }),
                Err(overwrite::SwapError::Changed { backup, .. }) => {
                    Err(UploadFailure::identity_unknown(Some(backup)))
                }
            };
        }
        if !stamp.matches(sftp, from).await {
            return Err(UploadFailure::identity_unknown(None));
        }
        self.active()?;
        let _publication = self.write.publish().map_err(|_| Code::Canceled)?;
        // Once dispatched, await the commit result even if the phone cancels.
        let commit = if hardlink {
            sftp.hardlink(from, to).await.map(drop)
        } else if atomic {
            overwrite::posix_rename(sftp, from, to).await
        } else {
            sftp.rename(from, to).await.map(drop)
        };
        if let Err(error) = commit {
            let code = commit_failure(&error);
            if code != Code::OutcomeUnknown
                && !self.params.overwrite
                && matches!(self.destination(sftp).await, Err(Code::Exists))
            {
                return Err(Code::Exists.into());
            }
            return Err(code.into());
        }
        Ok((published, hardlink))
    }
}

fn has(version: &Version, name: &str) -> bool {
    version.extensions.get(name).is_some_and(|v| v == "1")
}

fn commit_failure(error: &Error) -> Code {
    if overwrite::uncertain(error) {
        Code::OutcomeUnknown
    } else {
        Code::SftpFailed
    }
}

//! Phone reads reuse the target SFTP connection; no desktop-local path is accepted.
use std::collections::BTreeMap;

use russh_sftp::{client::SftpSession, protocol::FileAttributes};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, oneshot},
};
use uuid::Uuid;

use crate::commands::sftp::session_sftp;

use super::{
    auth_peer::Peer,
    desktop::{ApprovalRequest, Fence},
    policy::Share,
    wire::{Code, MAX_CHUNK},
};

const PAGE_SIZE: usize = 32;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    List,
    Stat,
    Download,
}

#[derive(Deserialize)]
struct Params {
    session: Uuid,
    path: String,
    limit: Option<usize>,
    after: Option<String>,
}

fn valid_name(name: &str) -> bool {
    (1..=255).contains(&name.len()) && !name.contains(['/', '\0']) && !matches!(name, "." | "..")
}

pub(super) fn file_kind(attrs: &FileAttributes) -> &'static str {
    // POSIX type is a field, not independent flags (e.g. a socket is not a file).
    match attrs.permissions.unwrap_or_default() & 0o170000 {
        0o100000 => "file",
        0o040000 => "directory",
        0o120000 => "symlink",
        _ => "other",
    }
}

fn metadata(attrs: FileAttributes) -> Value {
    json!({"kind":file_kind(&attrs),"size":attrs.size,"modified":attrs.mtime})
}

async fn browse(sftp: &SftpSession, params: Params, kind: Kind) -> Result<Value, Code> {
    if matches!(kind, Kind::Stat) {
        return sftp
            .metadata(params.path)
            .await
            .map(metadata)
            .map_err(|_| Code::SftpFailed);
    }
    let limit = params.limit.unwrap_or(PAGE_SIZE);
    let listing = sftp
        .read_dir(params.path)
        .await
        .map_err(|_| Code::SftpFailed)?;
    let mut page = BTreeMap::new();
    for entry in listing {
        let name = entry.file_name();
        if valid_name(&name) && params.after.as_ref().is_none_or(|after| name > *after) {
            page.insert(name, entry.metadata());
            if page.len() > limit + 1 {
                page.pop_last();
            }
        }
    }
    let next = if page.len() > limit {
        page.pop_last();
        page.last_key_value().map(|(name, _)| name.clone())
    } else {
        None
    };
    let entries: Vec<_> = page
        .into_iter()
        .map(|(name, attrs)| {
            let mut entry = metadata(attrs);
            entry["name"] = json!(name);
            entry
        })
        .collect();
    Ok(json!({"entries":entries,"next":next}))
}

pub(super) enum Event {
    Metadata(String, Share, Result<Value, Code>),
    Opened(Option<u64>, oneshot::Sender<()>),
    Chunk(Vec<u8>, oneshot::Sender<()>),
    End(Result<(), Code>),
}

pub(super) struct Download {
    pub(super) fence: Fence,
    pub(super) pending: Option<String>,
    pub(super) bytes: u64,
    pub(super) sequence: u64,
    pub(super) written: Option<oneshot::Sender<()>>,
}

impl Download {
    pub(super) fn acknowledge(&mut self) {
        if let Some(written) = self.written.take() {
            let _ = written.send(());
        }
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        self.fence.stop.cancel();
    }
}

pub(super) async fn start(
    peer: &Peer,
    device: Uuid,
    kind: Kind,
    params: Value,
    rid: String,
    channel: Option<u32>,
    events: mpsc::Sender<(u32, Event)>,
) -> Result<Option<Download>, Code> {
    let params: Params = serde_json::from_value(params).map_err(|_| Code::InvalidParams)?;
    if !params.path.starts_with('/')
        || params.path.len() > 4096
        || params.path.contains('\0')
        || params.limit.is_some_and(|n| !(1..=PAGE_SIZE).contains(&n))
        || params
            .after
            .as_deref()
            .is_some_and(|name| !valid_name(name))
    {
        return Err(Code::InvalidParams);
    }
    let (gate, stop) = peer.guard();
    let (share, _, session_label) = gate
        .policy
        .resolve(device, params.session, |s| s.sftp)
        .await?;
    let link = peer.lease();
    let permit = link
        .work_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| Code::Backpressure)?;
    let fence = Fence {
        share,
        stop: stop.child_token(),
    };
    let download = channel.map(|_| Download {
        fence: fence.clone(),
        pending: Some(rid.clone()),
        bytes: 0,
        sequence: 0,
        written: None,
    });
    tokio::spawn(async move {
        let (_link, _permit) = (link, permit);
        let result = async {
            if !gate.live() || !fence.live() {
                return Err(Code::SessionGone);
            }
            if channel.is_some() && fence.share.requires_approval() {
                let request = ApprovalRequest {
                    device,
                    session: params.session,
                    session_label,
                    request_id: rid.clone(),
                    download_path: Some(params.path.clone()),
                    upload: None,
                };
                gate.terminal_ui
                    .ask(request, &fence, gate.approval_ttl())
                    .await?;
            }
            if !gate.live() || !fence.live() {
                return Err(Code::SessionGone);
            }
            let sftp = session_sftp(&gate.policy.sessions, fence.share.local)
                .await
                .map_err(|_| Code::SftpFailed)?;
            if !gate.live() || !fence.live() {
                return Err(Code::SessionGone);
            }
            if let Some(id) = channel {
                download_file(&sftp, params.path, &fence, id, &events).await?;
                Ok(Value::Null)
            } else {
                browse(&sftp, params, kind).await
            }
        }
        .await;
        let result = if fence.live() {
            result
        } else {
            Err(Code::SessionGone)
        };
        let event = if channel.is_some() {
            Event::End(result.map(drop))
        } else {
            Event::Metadata(rid, fence.share, result)
        };
        let _ = events.send((channel.unwrap_or(0), event)).await;
    });
    Ok(download)
}

async fn download_file(
    sftp: &SftpSession,
    path: String,
    fence: &Fence,
    id: u32,
    events: &mpsc::Sender<(u32, Event)>,
) -> Result<(), Code> {
    let attrs = sftp
        .metadata(path.as_str())
        .await
        .map_err(|_| Code::SftpFailed)?;
    if file_kind(&attrs) != "file" {
        return Err(Code::NotAFile);
    }
    if !fence.live() {
        return Err(Code::SessionGone);
    }
    // Own late open results: File's Drop closes the remote handle, even if the
    // phone left during the open. Never close the shared SFTP subsystem here.
    let mut file = sftp.open(path).await.map_err(|_| Code::SftpFailed)?;
    tokio::select! {
        biased;
        _ = fence.canceled() => Err(Code::SessionGone),
        result = async {
            let attrs = file.metadata().await.map_err(|_| Code::SftpFailed)?;
            if file_kind(&attrs) != "file" { return Err(Code::NotAFile); }
            let (written, wait) = oneshot::channel();
            events.send((id, Event::Opened(attrs.size, written))).await.map_err(|_| Code::Canceled)?;
            wait.await.map_err(|_| Code::Canceled)?;
            loop {
                let mut bytes = vec![0; MAX_CHUNK];
                let n = file.read(&mut bytes).await.map_err(|_| Code::SftpFailed)?;
                if n == 0 { break; }
                bytes.truncate(n);
                let (written, wait) = oneshot::channel();
                events.send((id, Event::Chunk(bytes, written))).await.map_err(|_| Code::Canceled)?;
                // Keep at most one payload chunk per transfer pending, even if a
                // fast SFTP source outpaces the socket or the phone grants no credit.
                wait.await.map_err(|_| Code::Canceled)?;
            }
            file.shutdown().await.map_err(|_| Code::SftpFailed)
        } => result,
    }
}

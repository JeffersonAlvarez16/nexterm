//! Epoch-local approvals and active phone PTYs. Nothing here is a phone credential.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use tokio::{
    sync::oneshot,
    time::{sleep_until, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{policy::Share, wire::Code};
use crate::error::AppError;

#[derive(Clone, Copy)]
pub(crate) enum ApprovalChange {
    Operation,
    Pairing,
}

pub(super) struct Desktop {
    changed: Box<dyn Fn(ApprovalChange) + Send + Sync>,
    pending: Mutex<BTreeMap<Uuid, Pending>>,
    active: Mutex<BTreeMap<Uuid, Active>>,
}

#[derive(Clone)]
pub(super) struct Fence {
    pub(super) share: Share,
    pub(super) stop: CancellationToken,
}

impl Fence {
    pub(super) fn live(&self) -> bool {
        !self.stop.is_cancelled() && self.share.live()
    }

    pub(super) async fn canceled(&self) {
        tokio::select! {
            _ = self.share.stop.cancelled() => {},
            _ = self.share.session_stop.cancelled() => {},
            _ = self.stop.cancelled() => {},
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApprovalRequest {
    pub(super) device: Uuid,
    pub(super) session: Uuid,
    pub(super) session_label: String,
    pub(super) request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) download_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) upload: Option<UploadApproval>,
}

#[derive(Clone, Serialize)]
pub(super) struct UploadApproval {
    pub(super) path: String,
    // Decimal text avoids rounding u64 values in the desktop WebView.
    pub(super) size: String,
    pub(super) overwrite: bool,
}

#[derive(Clone, Serialize)]
pub(super) struct ApprovalView {
    id: Uuid,
    #[serde(flatten)]
    request: ApprovalRequest,
}

struct Pending {
    view: ApprovalView,
    expires: Instant,
    fence: Fence,
    reply: oneshot::Sender<bool>,
}

impl Pending {
    fn live(&self) -> bool {
        Instant::now() < self.expires && self.fence.live() && !self.reply.is_closed()
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TerminalView {
    id: Uuid,
    device: Uuid,
    session_label: String,
    opened_at: u64,
    channel: u32,
}

struct Active {
    view: TerminalView,
    fence: Fence,
}

impl Desktop {
    pub(super) fn new(changed: impl Fn(ApprovalChange) + Send + Sync + 'static) -> Self {
        Self {
            changed: Box::new(changed),
            pending: Mutex::default(),
            active: Mutex::default(),
        }
    }

    pub(super) fn pairing_changed(&self) {
        (self.changed)(ApprovalChange::Pairing);
    }

    pub(super) async fn ask(
        &self,
        request: ApprovalRequest,
        fence: &Fence,
        ttl: Duration,
    ) -> Result<(), Code> {
        let expires = Instant::now() + ttl;
        let (reply, result) = oneshot::channel();
        let id = Uuid::new_v4();
        self.pending.lock().unwrap().insert(
            id,
            Pending {
                view: ApprovalView { id, request },
                expires,
                fence: fence.clone(),
                reply,
            },
        );
        let _registration = PendingRegistration { desktop: self, id };
        (self.changed)(ApprovalChange::Operation);
        tokio::select! {
            biased;
            _ = fence.canceled() => Err(Code::SessionGone),
            decision = result => match decision {
                Ok(true) => Ok(()),
                Ok(false) => Err(Code::ApprovalDenied),
                Err(_) => Err(Code::SessionGone),
            },
            _ = sleep_until(expires) => Err(Code::ApprovalTimeout),
        }
    }

    pub(super) fn approvals(&self) -> Vec<ApprovalView> {
        let pending = self.pending.lock().unwrap();
        let mut live: Vec<_> = pending.values().filter(|p| p.live()).collect();
        live.sort_by_key(|p| p.expires);
        live.into_iter().map(|p| p.view.clone()).collect()
    }

    pub(super) fn decide(&self, id: Uuid, approve: bool) -> Result<(), AppError> {
        let mut pending = self.pending.lock().unwrap();
        let stale = || AppError::Other("Terminal approval is no longer pending".into());
        if !pending.get(&id).is_some_and(Pending::live) {
            return Err(stale());
        }
        // Only this worker owns the receiver. Consume the desktop decision before
        // waking it; neither another request nor a replay can pick it up.
        pending
            .remove(&id)
            .unwrap()
            .reply
            .send(approve)
            .map_err(|_| stale())
    }

    pub(super) fn track(
        self: &Arc<Self>,
        device: Uuid,
        session_label: String,
        channel: u32,
        fence: Fence,
    ) -> ActiveRegistration {
        let id = Uuid::new_v4();
        let opened_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        self.active.lock().unwrap().insert(
            id,
            Active {
                view: TerminalView {
                    id,
                    device,
                    session_label,
                    opened_at,
                    channel,
                },
                fence,
            },
        );
        ActiveRegistration {
            desktop: self.clone(),
            id,
        }
    }

    pub(super) fn terminals(&self) -> Vec<TerminalView> {
        let mut live: Vec<_> = self
            .active
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.fence.live())
            .map(|p| p.view.clone())
            .collect();
        live.sort_by_key(|p| (p.opened_at, p.channel));
        live
    }

    pub(super) fn close(&self, id: Uuid) -> Result<(), AppError> {
        let mut active = self.active.lock().unwrap();
        if let Some(pty) = active.remove(&id).filter(|p| p.fence.live()) {
            pty.fence.stop.cancel();
            Ok(())
        } else {
            Err(AppError::Other("Phone terminal is no longer active".into()))
        }
    }
}

struct PendingRegistration<'a> {
    desktop: &'a Desktop,
    id: Uuid,
}

impl Drop for PendingRegistration<'_> {
    fn drop(&mut self) {
        self.desktop.pending.lock().unwrap().remove(&self.id);
        (self.desktop.changed)(ApprovalChange::Operation);
    }
}

pub(super) struct ActiveRegistration {
    desktop: Arc<Desktop>,
    id: Uuid,
}

impl Drop for ActiveRegistration {
    fn drop(&mut self) {
        self.desktop.active.lock().unwrap().remove(&self.id);
    }
}

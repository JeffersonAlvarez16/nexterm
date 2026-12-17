//! Epoch-local list of active phone PTYs and the pairing UI notification.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::policy::Share;
use crate::error::AppError;

pub(super) struct Desktop {
    pairing_changed: Box<dyn Fn() + Send + Sync>,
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
    pub(super) fn new(pairing_changed: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            pairing_changed: Box::new(pairing_changed),
            active: Mutex::default(),
        }
    }

    pub(super) fn pairing_changed(&self) {
        (self.pairing_changed)();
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

pub(super) struct ActiveRegistration {
    desktop: Arc<Desktop>,
    id: Uuid,
}

impl Drop for ActiveRegistration {
    fn drop(&mut self) {
        self.desktop.active.lock().unwrap().remove(&self.id);
    }
}

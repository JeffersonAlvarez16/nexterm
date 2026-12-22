//! Exit authorization, independent of Tauri callbacks. A request is reviewed
//! once, consumed before cleanup, and cannot exit until cleanup has settled.

use serde::Serialize;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Instant,
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ExitKind {
    Quit,
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Request {
    pub id: Uuid,
    pub kind: ExitKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Review,
    Draining,
    Ready,
    Leaving,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SaveReport {
    pub transfer_id: Uuid,
    pub outcome: &'static str,
    pub detail: Option<String>,
    pub backup_path: Option<String>,
    pub paths: Vec<String>,
}

#[derive(Clone, Serialize)]
pub(crate) struct Snapshot {
    pub request: Request,
    phase: Phase,
    pub reports: Vec<SaveReport>,
}

struct Active {
    snapshot: Snapshot,
    seen: bool,
    start: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fallback {
    None,
    Clean,
    Notify,
}

#[cfg(desktop)]
pub(crate) struct PreparedUpdate {
    pub update: std::sync::Arc<tauri_plugin_updater::Update>,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Gate {
    active: Mutex<Option<Active>>,
    external_editor: AtomicBool,
    native_notice: AtomicBool,
    #[cfg(desktop)]
    update: Mutex<Option<(Uuid, PreparedUpdate)>>,
}

impl Gate {
    pub(crate) fn request(&self, kind: ExitKind) -> Option<Request> {
        let mut active = self.active.lock().unwrap();
        if active.is_some() {
            return None;
        }
        let request = Request {
            id: Uuid::new_v4(),
            kind,
        };
        *active = Some(Active {
            snapshot: Snapshot {
                request,
                phase: Phase::Review,
                reports: Vec::new(),
            },
            seen: false,
            start: Instant::now(),
        });
        Some(request)
    }

    pub(crate) fn snapshot(&self) -> Option<Snapshot> {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .map(|active| active.snapshot.clone())
    }

    pub(crate) fn started(&self, id: Uuid) -> Option<Instant> {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .filter(|a| a.snapshot.request.id == id)
            .map(|a| a.start)
    }

    pub(crate) fn seen(&self, id: Uuid) -> bool {
        let mut active = self.active.lock().unwrap();
        let Some(active) = active.as_mut().filter(|a| a.snapshot.request.id == id) else {
            return false;
        };
        active.seen = true;
        true
    }

    pub(crate) fn answer(&self, id: Uuid, allow: bool) -> bool {
        let mut active = self.active.lock().unwrap();
        let Some(review) = active
            .as_mut()
            .filter(|a| a.snapshot.request.id == id && a.snapshot.phase == Phase::Review)
        else {
            return false;
        };
        if allow {
            review.snapshot.phase = Phase::Draining;
        } else {
            *active = None;
        }
        true
    }

    #[cfg(test)]
    fn drained(&self, id: Uuid) -> bool {
        self.ready(id, Vec::new())
    }

    pub(crate) fn ready(&self, id: Uuid, reports: Vec<SaveReport>) -> bool {
        let mut active = self.active.lock().unwrap();
        let Some(draining) = active
            .as_mut()
            .filter(|a| a.snapshot.request.id == id && a.snapshot.phase == Phase::Draining)
        else {
            return false;
        };
        draining.snapshot.phase = Phase::Ready;
        draining.snapshot.reports = reports;
        draining.seen = false;
        true
    }

    pub(crate) fn finish(&self, id: Uuid) -> Option<ExitKind> {
        let mut active = self.active.lock().unwrap();
        let ready = active
            .as_mut()
            .filter(|a| a.snapshot.request.id == id && a.snapshot.phase == Phase::Ready)?;
        ready.snapshot.phase = Phase::Leaving;
        Some(ready.snapshot.request.kind)
    }

    #[cfg(test)]
    fn permits_exit(&self) -> bool {
        self.permits_exit_kind(ExitKind::Quit)
    }

    pub(crate) fn permits_exit_kind(&self, kind: ExitKind) -> bool {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|a| a.snapshot.phase == Phase::Leaving && a.snapshot.request.kind == kind)
    }

    pub(crate) fn rejects_new_work(&self) -> bool {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|a| a.snapshot.phase != Phase::Review)
    }

    pub(crate) fn take_unseen_ready(&self, id: Uuid) -> Option<Snapshot> {
        let mut active = self.active.lock().unwrap();
        let ready = active.as_mut().filter(|a| {
            a.snapshot.request.id == id && a.snapshot.phase == Phase::Ready && !a.seen
        })?;
        ready.seen = true;
        Some(ready.snapshot.clone())
    }

    pub(crate) fn begin_notice(&self) -> bool {
        !self.native_notice.swap(true, Ordering::AcqRel)
    }
    pub(crate) fn end_notice(&self) {
        self.native_notice.store(false, Ordering::Release);
    }

    /// For a broken webview, only an ordinary quit with provably no work can
    /// proceed. Restart is never inferred from an unanswered request.
    pub(crate) fn fallback(&self, id: Uuid, clean: bool) -> Fallback {
        let mut active = self.active.lock().unwrap();
        let Some(review) = active.as_mut().filter(|a| {
            a.snapshot.request
                == (Request {
                    id,
                    kind: ExitKind::Quit,
                })
                && a.snapshot.phase == Phase::Review
        }) else {
            return Fallback::None;
        };
        if clean {
            review.snapshot.phase = Phase::Draining;
            Fallback::Clean
        } else if !review.seen {
            *active = None;
            Fallback::Notify
        } else {
            Fallback::None
        }
    }

    pub(crate) fn reset(&self, id: Uuid) {
        let mut active = self.active.lock().unwrap();
        if active.as_ref().is_some_and(|a| a.snapshot.request.id == id) {
            *active = None;
        }
    }

    pub(crate) fn set_external_editor(&self, present: bool) {
        self.external_editor.store(present, Ordering::Release);
    }
    pub(crate) fn has_external_editor(&self) -> bool {
        self.external_editor.load(Ordering::Acquire)
    }

    #[cfg(desktop)]
    pub(crate) fn set_update(&self, id: Uuid, update: PreparedUpdate) {
        *self.update.lock().unwrap() = Some((id, update));
    }

    #[cfg(desktop)]
    pub(crate) fn take_update(&self, id: Uuid) -> Option<PreparedUpdate> {
        let mut update = self.update.lock().unwrap();
        if update.as_ref().is_some_and(|(owner, _)| *owner == id) {
            update.take().map(|(_, value)| value)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;

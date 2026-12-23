//! Request-scoped exit authorization, independent of the Tauri callbacks.

use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

#[cfg(target_os = "macos")]
pub(crate) mod macos;

pub(crate) const FRONTEND_GRACE: Duration = Duration::from_secs(2);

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Phase {
    Review,
    Draining,
    Ready,
    Installing,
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
    pub phase: Phase,
    pub native: bool,
    pub reports: Vec<SaveReport>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RestartFailure {
    pub id: Uuid,
    pub message: String,
    pub archive_ids: Vec<Uuid>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExitState {
    pub snapshot: Option<Snapshot>,
    pub restart_failure: Option<RestartFailure>,
    pub sequence: u64,
    pub backend_work: bool,
    pub live_sessions: bool,
    #[serde(skip)]
    pub started: Option<Instant>,
}

struct Active {
    snapshot: Snapshot,
    /// Acknowledging Review or Ready renews that phase's lease, not consent.
    lease_since: Instant,
    start: Instant,
    invalidated_archives: Vec<Uuid>,
    #[cfg(desktop)]
    update: Option<PreparedUpdate>,
}

#[derive(Default)]
struct Inner {
    active: Option<Active>,
    failure: Option<(RestartFailure, bool)>,
    sequence: u64,
}

pub(crate) enum Timeout {
    Obsolete,
    Wait,
    Clean,
    Native(Snapshot),
}

#[cfg(desktop)]
pub(crate) struct PreparedUpdate {
    pub update: std::sync::Arc<tauri_plugin_updater::Update>,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Gate {
    inner: Mutex<Inner>,
    external_editor: AtomicBool,
    pub(crate) retry: tokio::sync::Notify,
}

impl Gate {
    fn start(inner: &mut Inner, kind: ExitKind, now: Instant) -> &mut Active {
        inner.active.insert(Active {
            snapshot: Snapshot {
                request: Request {
                    id: Uuid::new_v4(),
                    kind,
                },
                phase: Phase::Review,
                native: false,
                reports: Vec::new(),
            },
            lease_since: now,
            start: now,
            invalidated_archives: Vec::new(),
            #[cfg(desktop)]
            update: None,
        })
    }

    pub(crate) fn request_quit(&self) -> Option<Request> {
        let mut inner = self.inner.lock().unwrap();
        if inner.active.is_some() {
            return None;
        }
        Some(
            Self::start(&mut inner, ExitKind::Quit, Instant::now())
                .snapshot
                .request,
        )
    }

    #[cfg(desktop)]
    pub(crate) fn request_restart(&self, update: PreparedUpdate) -> Option<Request> {
        let mut inner = self.inner.lock().unwrap();
        if inner.active.is_some() {
            return None;
        }
        inner.failure = None;
        let active = Self::start(&mut inner, ExitKind::Restart, Instant::now());
        active.update = Some(update);
        Some(active.snapshot.request)
    }

    pub(crate) fn state(&self) -> ExitState {
        let mut inner = self.inner.lock().unwrap();
        inner.sequence += 1;
        ExitState {
            snapshot: inner.active.as_ref().map(|a| a.snapshot.clone()),
            restart_failure: inner.failure.as_ref().map(|(failure, _)| failure.clone()),
            sequence: inner.sequence,
            backend_work: false,
            live_sessions: false,
            started: inner.active.as_ref().map(|a| a.start),
        }
    }

    // Only the dimensions the receiving webview actually observed can renew
    // a lease. A delayed Review heartbeat cannot claim Ready or a native ID.
    pub(crate) fn heartbeat(&self, id: Uuid, phase: Phase, now: Instant) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(active) = inner.active.as_mut().filter(|active| {
            !active.snapshot.native
                && active.snapshot.request.id == id
                && active.snapshot.phase == phase
                && matches!(phase, Phase::Review | Phase::Ready)
        }) else {
            return false;
        };
        active.lease_since = now.max(active.lease_since);
        true
    }

    pub(crate) fn timeout(
        &self,
        id: Uuid,
        phase: Phase,
        now: Instant,
        seal_clean: impl FnOnce() -> bool,
    ) -> Timeout {
        let mut inner = self.inner.lock().unwrap();
        let Some(active) = inner.active.as_mut().filter(|active| {
            !active.snapshot.native
                && active.snapshot.request.id == id
                && active.snapshot.phase == phase
                && matches!(phase, Phase::Review | Phase::Ready)
        }) else {
            return Timeout::Obsolete;
        };
        if now.duration_since(active.lease_since) < FRONTEND_GRACE {
            return Timeout::Wait;
        }
        if phase == Phase::Review && active.snapshot.request.kind == ExitKind::Quit && seal_clean()
        {
            active.snapshot.phase = Phase::Leaving;
            return Timeout::Clean;
        }
        // A native dialog is now the only owner. Rotate the ID atomically,
        // retaining the original start time, prepared update and save reports.
        active.snapshot.native = true;
        active.snapshot.request.id = Uuid::new_v4();
        Timeout::Native(active.snapshot.clone())
    }

    pub(crate) fn answer(&self, id: Uuid, native: bool, allow: bool) -> Option<Instant> {
        let mut inner = self.inner.lock().unwrap();
        let active = inner.active.as_mut().filter(|active| {
            active.snapshot.request.id == id
                && active.snapshot.phase == Phase::Review
                && active.snapshot.native == native
        })?;
        let start = active.start;
        if allow {
            active.snapshot.phase = Phase::Draining;
        } else {
            inner.active = None;
        }
        Some(start)
    }

    pub(crate) fn ready(
        &self,
        id: Uuid,
        reports: Vec<SaveReport>,
        invalidated_archives: Vec<Uuid>,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(active) = inner.active.as_mut().filter(|active| {
            active.snapshot.request.id == id && active.snapshot.phase == Phase::Draining
        }) else {
            return false;
        };
        active.snapshot.phase = Phase::Ready;
        active.snapshot.reports = reports;
        active.invalidated_archives = invalidated_archives;
        active.lease_since = Instant::now();
        // The native owner keeps control through Ready; a reloaded frontend
        // must not pop a second dialog once the native review was accepted.
        true
    }

    pub(crate) fn finish(&self, id: Uuid, native: bool) -> Option<ExitKind> {
        let mut inner = self.inner.lock().unwrap();
        let active = inner.active.as_mut().filter(|active| {
            active.snapshot.request.id == id
                && active.snapshot.native == native
                && active.snapshot.phase == Phase::Ready
        })?;
        let kind = active.snapshot.request.kind;
        active.snapshot.phase = if kind == ExitKind::Restart {
            Phase::Installing
        } else {
            Phase::Leaving
        };
        Some(kind)
    }

    pub(crate) fn permits_exit_kind(&self, kind: ExitKind) -> bool {
        self.inner
            .lock()
            .unwrap()
            .active
            .as_ref()
            .is_some_and(|active| {
                active.snapshot.phase == Phase::Leaving && active.snapshot.request.kind == kind
            })
    }

    pub(crate) fn rejects_new_work(&self) -> bool {
        self.inner
            .lock()
            .unwrap()
            .active
            .as_ref()
            .is_some_and(|active| active.snapshot.phase != Phase::Review)
    }

    pub(crate) fn set_external_editor(&self, present: bool) {
        self.external_editor.store(present, Ordering::Release);
    }
    pub(crate) fn has_external_editor(&self) -> bool {
        self.external_editor.load(Ordering::Acquire)
    }

    #[cfg(desktop)]
    pub(crate) fn take_update(&self, id: Uuid) -> Option<PreparedUpdate> {
        self.inner
            .lock()
            .unwrap()
            .active
            .as_mut()
            .filter(|active| {
                active.snapshot.request.id == id && active.snapshot.phase == Phase::Installing
            })?
            .update
            .take()
    }

    #[cfg(desktop)]
    pub(crate) fn installed(&self, id: Uuid) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(active) = inner.active.as_mut().filter(|active| {
            active.snapshot.request.id == id && active.snapshot.phase == Phase::Installing
        }) else {
            return false;
        };
        active.snapshot.phase = Phase::Leaving;
        true
    }

    pub(crate) fn fail_restart(&self, id: Uuid, message: String, reopen: impl FnOnce()) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if !inner.active.as_ref().is_some_and(|active| {
            active.snapshot.request.id == id && active.snapshot.phase == Phase::Installing
        }) {
            return false;
        }
        reopen();
        let active = inner.active.take().unwrap();
        inner.failure = Some((
            RestartFailure {
                id,
                message,
                archive_ids: active.invalidated_archives,
            },
            false,
        ));
        true
    }

    pub(crate) fn failure_seen(&self, id: Uuid) {
        if let Some((_, seen)) = self
            .inner
            .lock()
            .unwrap()
            .failure
            .as_mut()
            .filter(|(failure, _)| failure.id == id)
        {
            *seen = true;
        }
    }

    pub(crate) fn take_unseen_failure(&self, id: Uuid) -> Option<RestartFailure> {
        let mut inner = self.inner.lock().unwrap();
        let (failure, seen) = inner
            .failure
            .as_mut()
            .filter(|(failure, seen)| failure.id == id && !seen)?;
        *seen = true;
        Some(failure.clone())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn terminate(&self, seal_clean: impl FnOnce() -> bool) -> Termination {
        let mut inner = self.inner.lock().unwrap();
        let authorized = inner
            .active
            .as_ref()
            .is_some_and(|active| active.snapshot.phase == Phase::Leaving);
        let clean = inner.active.is_none() && seal_clean();
        let decision = termination(authorized, clean);
        if clean {
            Self::start(&mut inner, ExitKind::Quit, Instant::now())
                .snapshot
                .phase = Phase::Leaving;
        }
        decision
    }
}

#[cfg(any(test, target_os = "macos"))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Termination {
    Now,
    Review,
}

#[cfg(any(test, target_os = "macos"))]
pub(crate) fn termination(authorized: bool, clean: bool) -> Termination {
    if authorized || clean {
        Termination::Now
    } else {
        Termination::Review
    }
}

#[cfg(test)]
mod tests;

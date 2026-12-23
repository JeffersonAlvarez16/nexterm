//! A slot is held until its last operation finishes, even if it was removed
//! from the catalog. This bounds memory throughout close and disconnect. A
//! command uses `try_lock` on its slot (`busy` instead of a queued edit).

use super::editor::{Document, Level, Rejection, Result};
use crate::{
    lifecycle::{work::ArchiveWork, SaveReport},
    state::{SessionId, SharedSshHandle},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::Instant,
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MAX_OPEN: u32 = 3;

#[derive(Clone)]
pub(crate) struct Store(Arc<Inner>);

struct Inner {
    permits: Arc<Semaphore>,
    catalog: Mutex<Catalog>,
    saves: Mutex<HashMap<String, Weak<AsyncMutex<()>>>>,
    reports: Mutex<VecDeque<(Instant, SaveReport)>>,
}

#[derive(Default)]
struct Catalog {
    closing: bool,
    slots: HashMap<Uuid, Arc<Slot>>,
}

pub(crate) struct Slot {
    pub id: Uuid,
    pub session_id: SessionId,
    pub ssh: SharedSshHandle,
    pub cancel: CancellationToken,
    doc: Arc<AsyncMutex<Option<Document>>>,
    exit_view: Mutex<Option<ArchiveWork>>,
    sealed: AtomicBool,
    _permit: OwnedSemaphorePermit,
}

impl Slot {
    pub(crate) fn operation(&self) -> Result<OwnedMutexGuard<Option<Document>>> {
        if self.cancel.is_cancelled() {
            return Err(Rejection::new("session_closed"));
        }
        let guard = self
            .doc
            .clone()
            .try_lock_owned()
            .map_err(|_| Rejection::new("busy"))?;
        if self.sealed.load(Ordering::Acquire) {
            return Err(Rejection::new("session_closed"));
        }
        Ok(guard)
    }

    /// Updated while the same document lease that produced this Level is held.
    pub(crate) fn record_exit_view(&self, level: &Level) {
        *self.exit_view.lock().unwrap() = Some(ArchiveWork {
            id: self.id,
            revision: level.revision,
            pending: !level.changes.is_empty(),
        });
    }
}

impl Default for Store {
    fn default() -> Self {
        Self(Arc::new(Inner {
            permits: Arc::new(Semaphore::new(MAX_OPEN as usize)),
            catalog: Mutex::default(),
            saves: Mutex::default(),
            reports: Mutex::default(),
        }))
    }
}

impl Store {
    pub(crate) fn reserve(
        &self,
        session_id: SessionId,
        ssh: SharedSshHandle,
        connection: &CancellationToken,
    ) -> Result<Arc<Slot>> {
        let mut catalog = self.0.catalog.lock().unwrap();
        if catalog.closing || connection.is_cancelled() {
            return Err(Rejection::new("session_closed"));
        }
        let permit = self
            .0
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| Rejection::new("busy"))?;
        let id = Uuid::new_v4();
        let cancel = connection.child_token();
        let slot = Arc::new(Slot {
            id,
            session_id,
            ssh,
            cancel: cancel.clone(),
            doc: Arc::default(),
            exit_view: Mutex::default(),
            sealed: AtomicBool::new(false),
            _permit: permit,
        });
        catalog.slots.insert(id, slot.clone());
        drop(catalog);
        let registry = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            cancel.cancelled().await;
            if let Some(inner) = registry.upgrade() {
                inner.catalog.lock().unwrap().slots.remove(&id);
            }
        });
        Ok(slot)
    }

    pub(crate) fn get(&self, id: Uuid) -> Result<Arc<Slot>> {
        let slot = self
            .0
            .catalog
            .lock()
            .unwrap()
            .slots
            .get(&id)
            .cloned()
            .ok_or_else(|| Rejection::new("not_found"))?;
        if slot.cancel.is_cancelled() {
            return Err(Rejection::new("session_closed"));
        }
        Ok(slot)
    }

    fn remove(&self, id: Uuid) -> Option<Arc<Slot>> {
        let slot = self.0.catalog.lock().unwrap().slots.remove(&id)?;
        slot.cancel.cancel();
        Some(slot)
    }

    pub(crate) fn close(&self, id: Uuid) {
        self.remove(id);
    }

    pub(crate) async fn close_and_wait(&self, id: Uuid) {
        if let Some(slot) = self.remove(id) {
            slot.doc.lock().await.take();
        }
    }

    pub(crate) async fn close_session(&self, session_id: SessionId) {
        let removed = {
            let mut catalog = self.0.catalog.lock().unwrap();
            let ids: Vec<_> = catalog
                .slots
                .values()
                .filter(|slot| slot.session_id == session_id)
                .map(|slot| slot.id)
                .collect();
            let slots: Vec<_> = ids
                .into_iter()
                .filter_map(|id| catalog.slots.remove(&id))
                .collect();
            for slot in &slots {
                slot.cancel.cancel();
            }
            slots
        };
        for slot in removed {
            let _work = slot.doc.lock().await;
        }
    }

    // Use canonical path as a conservative global key. Separate connections
    // to the same server cannot race; same paths on unrelated hosts may queue.
    pub(crate) fn save_lock(&self, canonical: &str) -> Arc<AsyncMutex<()>> {
        let mut saves = self.0.saves.lock().unwrap();
        saves.retain(|_, old| old.strong_count() != 0);
        if let Some(existing) = saves.get(canonical).and_then(Weak::upgrade) {
            return existing;
        }
        let lock = Arc::new(AsyncMutex::new(()));
        saves.insert(canonical.to_owned(), Arc::downgrade(&lock));
        lock
    }

    pub(crate) fn record_save(&self, report: SaveReport) {
        let mut reports = self.0.reports.lock().unwrap();
        if reports.len() == 16 {
            reports.pop_front();
        }
        reports.push_back((Instant::now(), report));
    }

    pub(crate) fn save_reports_since(&self, start: Instant) -> Vec<SaveReport> {
        self.0
            .reports
            .lock()
            .unwrap()
            .iter()
            .filter(|(when, _)| *when >= start)
            .map(|(_, report)| report.clone())
            .collect()
    }

    // A lease also covers open/save work whose slot has already been removed.
    pub(crate) fn is_idle(&self) -> bool {
        self.0.permits.available_permits() == MAX_OPEN as usize
    }

    pub(crate) fn accounts_for(&self, known: &[ArchiveWork]) -> bool {
        let catalog = self.0.catalog.lock().unwrap();
        catalog.slots.values().all(|slot| {
            slot.exit_view
                .lock()
                .unwrap()
                .is_some_and(|entry| known.contains(&entry))
        })
    }

    pub(crate) fn seal_if_accounted_and_clean(&self, known: &[ArchiveWork]) -> bool {
        let mut catalog = self.0.catalog.lock().unwrap();
        if self.0.permits.available_permits() + catalog.slots.len() != MAX_OPEN as usize {
            return false; // A removed archive still owns an operation.
        }
        let mut guards = Vec::new();
        for slot in catalog.slots.values() {
            let Ok(guard) = slot.doc.clone().try_lock_owned() else {
                return false;
            };
            if !slot
                .exit_view
                .lock()
                .unwrap()
                .is_some_and(|entry| !entry.pending && known.contains(&entry))
            {
                return false;
            }
            guards.push(guard);
        }
        // No operation can be admitted after comparing its revision, even
        // one that had acquired a slot reference before locking its document.
        for slot in catalog.slots.values() {
            slot.sealed.store(true, Ordering::Release);
        }
        catalog.closing = true;
        true
    }

    pub(crate) fn seal_if_idle(&self) -> bool {
        let mut catalog = self.0.catalog.lock().unwrap();
        if !self.is_idle() {
            return false;
        }
        catalog.closing = true;
        true
    }

    pub(crate) fn reopen_after_failed_update(&self) {
        self.0.catalog.lock().unwrap().closing = false;
    }

    pub(crate) fn begin_shutdown(&self) -> Vec<Uuid> {
        let mut catalog = self.0.catalog.lock().unwrap();
        catalog.closing = true;
        catalog
            .slots
            .drain()
            .map(|(id, slot)| {
                slot.cancel.cancel();
                id
            })
            .collect()
    }

    /// Cancel first, then await leases from all operations (also those whose
    /// archive was already closed). No IPC client needs to remain attached.
    pub(crate) async fn shutdown(&self) {
        self.begin_shutdown();
        let _permits = self.0.permits.acquire_many(MAX_OPEN).await;
    }
}

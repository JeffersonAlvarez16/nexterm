//! A slot is held until its last operation finishes, even if it was removed
//! from the catalog. This bounds memory throughout close and disconnect. A
//! command uses `try_lock` on its slot (`busy` instead of a queued edit).

use super::editor::{Document, Rejection, Result};
use crate::state::{SessionId, SharedSshHandle};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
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
    _permit: OwnedSemaphorePermit,
}

impl Slot {
    pub(crate) fn operation(&self) -> Result<OwnedMutexGuard<Option<Document>>> {
        if self.cancel.is_cancelled() {
            return Err(Rejection::new("session_closed"));
        }
        self.doc
            .clone()
            .try_lock_owned()
            .map_err(|_| Rejection::new("busy"))
    }
}

impl Default for Store {
    fn default() -> Self {
        Self(Arc::new(Inner {
            permits: Arc::new(Semaphore::new(MAX_OPEN as usize)),
            catalog: Mutex::default(),
            saves: Mutex::default(),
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

    /// Cancel first, then await leases from all operations (also those whose
    /// archive was already closed). No IPC client needs to remain attached.
    pub(crate) async fn shutdown(&self) {
        {
            let mut catalog = self.0.catalog.lock().unwrap();
            catalog.closing = true;
            for (_, slot) in catalog.slots.drain() {
                slot.cancel.cancel();
            }
        }
        let _permits = self.0.permits.acquire_many(MAX_OPEN).await;
    }
}

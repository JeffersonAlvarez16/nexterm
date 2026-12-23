//! Work that must be accounted for before leaving. Tracks actual writes
//! independently of the webview, and remembers editor identities across reloads.

use crate::{commands::sftp::TransferCompletion, error::AppError};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct ArchiveWork {
    pub id: Uuid,
    pub revision: u64,
    pub pending: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PageWork {
    pub instance: Uuid,
    pub sequence: u64,
    pub sessions: HashSet<Uuid>,
    pub archives: Vec<ArchiveWork>,
    pub archive_drafts: Vec<EditWork>,
    pub external: Vec<EditWork>,
    pub documents: Vec<EditWork>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct EditWork {
    pub id: String,
    pub dirty: bool,
    pub syncing: bool,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Editor {
    Archive,
    External,
    Document,
}

#[derive(Default)]
struct Inventory {
    page: Option<PageWork>,
    retired: HashSet<Uuid>,
    editors: HashMap<(Editor, String), (Uuid, EditWork)>,
}

impl Inventory {
    fn report(&mut self, page: PageWork) -> bool {
        if self.retired.contains(&page.instance) {
            return false;
        }
        if let Some(current) = &self.page {
            if current.instance == page.instance {
                if page.sequence <= current.sequence {
                    return page.sequence == current.sequence;
                }
            } else {
                self.retired.insert(current.instance);
            }
        }
        // Only the current owner can remove an omitted entry. Another page
        // must explicitly account for its ID; an empty reload proves nothing.
        self.editors.retain(|_, (owner, _)| *owner != page.instance);
        for (kind, entries) in [
            (Editor::Archive, &page.archive_drafts),
            (Editor::External, &page.external),
            (Editor::Document, &page.documents),
        ] {
            for entry in entries {
                let id = (kind, entry.id.clone());
                if kind == Editor::External || entry.dirty || entry.syncing {
                    self.editors.insert(id, (page.instance, entry.clone()));
                } else {
                    self.editors.remove(&id);
                }
            }
        }
        self.page = Some(page);
        true
    }

    fn unknown_editors(&self) -> bool {
        self.editors.values().any(|(owner, _)| {
            self.page
                .as_ref()
                .is_none_or(|page| *owner != page.instance)
        })
    }

    fn needs_review(&self) -> bool {
        self.unknown_editors()
            || self
                .editors
                .values()
                .any(|(_, entry)| entry.dirty || entry.syncing)
    }
}

#[derive(Default)]
struct Inner {
    sealed: bool,
    live: HashMap<Uuid, Writer>,
    inventory: Inventory,
}

struct Writer {
    cancel: Option<CancellationToken>,
    publishing: usize,
    completion: watch::Receiver<crate::commands::sftp::TransferOutcome>,
}

#[derive(Clone, Default)]
pub(crate) struct Work(Arc<Mutex<Inner>>);

impl Work {
    pub(crate) fn report(&self, page: PageWork) {
        self.0.lock().unwrap().inventory.report(page);
    }

    pub(crate) fn review(&self, accounted: impl FnOnce(Option<&PageWork>) -> bool) -> (bool, bool) {
        let inner = self.0.lock().unwrap();
        (
            inner.inventory.unknown_editors() || !accounted(inner.inventory.page.as_ref()),
            !inner.live.is_empty(),
        )
    }

    /// The gate validates the request first, then calls this while holding its
    /// lock. Inventory validation, admission closure and token cancellation
    /// are one operation with respect to all writer/renderer registrations.
    pub(crate) fn seal_auto(
        &self,
        proof: Option<PageWork>,
        certify: impl FnOnce(Option<&PageWork>) -> bool,
    ) -> bool {
        let mut inner = self.0.lock().unwrap();
        let page_proved = proof.is_some();
        if let Some(page) = proof {
            if !inner.inventory.report(page) {
                return false;
            }
        }
        if inner.sealed
            || !inner.live.is_empty()
            || inner.inventory.needs_review()
            || (!page_proved && !inner.inventory.editors.is_empty())
            || !certify(inner.inventory.page.as_ref())
        {
            return false;
        }
        inner.sealed = true;
        true
    }

    pub(crate) fn seal(&self) {
        let mut inner = self.0.lock().unwrap();
        inner.sealed = true;
        for writer in inner.live.values() {
            if writer.publishing == 0 {
                if let Some(cancel) = &writer.cancel {
                    cancel.cancel();
                }
            }
        }
    }

    pub(crate) fn reopen(&self) {
        self.0.lock().unwrap().sealed = false;
    }

    /// Take this before the first possible remote write. Staged transfers use
    /// their normal cancellation token, so any late OPEN, WRITE or rename is
    /// resolved and cleaned up by the existing protocol path; direct text
    /// writes are never interrupted. Retain the ticket through cleanup.
    pub(crate) fn write(&self, cancel: Option<CancellationToken>) -> Result<Write, AppError> {
        let mut inner = self.0.lock().unwrap();
        if inner.sealed {
            return Err(AppError::TransferCancelled);
        }
        let id = Uuid::new_v4();
        let (completion, receiver) = TransferCompletion::for_exit(id);
        inner.live.insert(
            id,
            Writer {
                cancel,
                publishing: 0,
                completion: receiver,
            },
        );
        Ok(Write {
            registry: self.clone(),
            id,
            _completion: completion,
        })
    }

    pub(crate) async fn drain(&self) {
        self.seal();
        let completions: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .live
            .values()
            .map(|writer| writer.completion.clone())
            .collect();
        for mut completion in completions {
            // Closing the completion means the owning write Future has ended,
            // including its close/cleanup/restore. Never wait with the lock held.
            let _ = completion.wait_for(Option::is_some).await;
        }
    }
}

pub(crate) struct Write {
    registry: Work,
    id: Uuid,
    _completion: TransferCompletion,
}

impl Write {
    pub(crate) fn sealed(&self) -> bool {
        self.registry.0.lock().unwrap().sealed
    }

    /// Linearize admission to the whole publish/restore section against exit.
    /// In particular do not cancel an overwrite after its first rename: some
    /// servers cannot prove that a restoring rename is safe.
    pub(crate) fn publish(&self) -> Result<Publication<'_>, AppError> {
        let mut inner = self.registry.0.lock().unwrap();
        if inner.sealed {
            return Err(AppError::TransferCancelled);
        }
        inner.live.get_mut(&self.id).unwrap().publishing += 1;
        Ok(Publication(self))
    }
}

pub(crate) struct Publication<'a>(&'a Write);

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        let mut inner = self.0.registry.0.lock().unwrap();
        let sealed = inner.sealed;
        let writer = inner.live.get_mut(&self.0.id).unwrap();
        writer.publishing -= 1;
        if sealed && writer.publishing == 0 {
            if let Some(cancel) = &writer.cancel {
                cancel.cancel();
            }
        }
    }
}

impl Drop for Write {
    fn drop(&mut self) {
        self.registry.0.lock().unwrap().live.remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(instance: Uuid, sequence: u64) -> PageWork {
        PageWork {
            instance,
            sequence,
            sessions: HashSet::new(),
            archives: vec![],
            archive_drafts: vec![],
            external: vec![],
            documents: vec![],
        }
    }

    #[test]
    fn partial_reload_keeps_old_editors_unknown_and_ignores_old_page_updates() {
        let work = Work::default();
        let mut old = page(Uuid::new_v4(), 1);
        old.external.push(EditWork {
            id: "external-lease".into(),
            dirty: false,
            syncing: true,
        });
        old.documents.push(EditWork {
            id: "ordinary-draft".into(),
            dirty: true,
            syncing: false,
        });
        work.report(old.clone());
        let mut next = page(Uuid::new_v4(), 1);
        next.sessions.insert(Uuid::new_v4());
        next.archives.push(ArchiveWork {
            id: Uuid::new_v4(),
            revision: 7,
            pending: false,
        });
        work.report(next.clone());
        assert_eq!(work.review(|_| true), (true, false));
        assert!(!work.seal_auto(Some(next.clone()), |_| true));
        old.sequence += 1;
        old.external.clear();
        old.documents.clear();
        work.report(old.clone());
        assert!(!work.seal_auto(Some(old), |_| true));
        // One accounted identity is not evidence about the other one.
        next.sequence += 1;
        next.external.push(EditWork {
            id: "external-lease".into(),
            dirty: false,
            syncing: false,
        });
        work.report(next.clone());
        assert_eq!(work.review(|_| true), (true, false));
        next.sequence += 1;
        next.documents.push(EditWork {
            id: "ordinary-draft".into(),
            dirty: false,
            syncing: false,
        });
        assert!(work.seal_auto(Some(next), |_| true));
    }

    #[tokio::test]
    async fn exit_drains_a_direct_editor_write_without_cancelling_it() {
        let work = Work::default();
        let write = work.write(None).unwrap();
        work.seal();
        assert!(work.write(None).is_err());
        let drain = work.drain();
        tokio::pin!(drain);
        assert!(tokio::time::timeout(std::time::Duration::ZERO, &mut drain)
            .await
            .is_err());
        drop(write);
        drain.await;
        work.reopen();
        assert!(work.write(None).is_ok());
    }
}

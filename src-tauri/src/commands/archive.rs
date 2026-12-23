//! IPC for the in-memory archive editor. Per-archive operations return `busy`;
//! saves additionally queue by canonical server path. Once launched, a transfer
//! task owns registration, cancellation and its outcome independently of IPC.

mod local;
#[cfg(test)]
pub(crate) mod tests;

use super::sftp::{register_transfer_in, session_sftp, unregister_transfer_in, TransferCompletion};
use crate::{
    archive::{
        editor::{
            ArchiveView, Document, Encoding, Level, Rejection, Result, SaveQuestions, TextView,
        },
        safe_relative_path,
        store::{Slot, Store},
        Budget, Limits,
    },
    error::AppError,
    lifecycle::SaveReport,
    ssh::sftp::{self, safe_replace},
    state::{
        AppState, SessionId, SessionState, SharedSessions, TransferDirection, TransferEvent,
        TransferId, TransferState,
    },
};
use russh_sftp::client::{error::Error as SftpError, SftpSession};
use serde::Serialize;
use std::{
    collections::HashSet,
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tauri::{ipc::Channel, AppHandle, State};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Extracted {
    written: usize,
    skipped: Vec<Skipped>,
}

#[derive(Debug, Serialize)]
struct Skipped {
    name: String,
    code: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SaveOutcome {
    Saved {
        path: String,
        backup_path: String,
        view: ArchiveView,
        #[serde(skip_serializing_if = "Option::is_none")]
        warning: Option<&'static str>,
    },
    RemoteChanged {
        can_confirm: bool,
        link_moved: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        backup_path: Option<String>,
    },
    MetadataChange {
        detail: String,
        change: safe_replace::MetadataChange,
    },
    Cancelled {
        #[serde(skip_serializing_if = "Option::is_none")]
        backup_path: Option<String>,
    },
    Failed {
        reason: &'static str,
        detail: String,
        paths: Vec<String>,
    },
    Uncertain {
        paths: Vec<String>,
        detail: String,
    },
}

struct Progress<F> {
    send: F,
    id: TransferId,
    cancel: CancellationToken,
}

impl<F: Fn(TransferEvent) -> bool> Progress<F> {
    fn send(&self, event: TransferEvent) {
        if !(self.send)(event) {
            self.cancel.cancel();
        }
    }

    fn started(&self, file_name: &str, total_bytes: u64, direction: TransferDirection) {
        self.send(TransferEvent::Started {
            transfer_id: self.id,
            file_name: file_name.to_owned(),
            total_bytes,
            direction,
        });
    }

    fn progress(&self, bytes_transferred: u64, total_bytes: u64) {
        self.send(TransferEvent::Progress {
            transfer_id: self.id,
            bytes_transferred,
            total_bytes,
        });
    }

    fn finish(&self, error: Option<String>) {
        let event = match error {
            None => TransferEvent::Completed {
                transfer_id: self.id,
            },
            Some(error) => TransferEvent::Failed {
                transfer_id: self.id,
                error,
            },
        };
        self.send(event);
    }
}

fn app_error(error: AppError) -> Rejection {
    match error {
        AppError::SessionNotFound(_) | AppError::NotConnected => Rejection::new("session_closed"),
        AppError::TransferCancelled => Rejection::new("cancelled"),
        AppError::Sftp(message) if message == "Transfer ID is already active" => {
            Rejection::new("busy")
        }
        other => Rejection::detail("io", other),
    }
}

fn sftp_error(error: SftpError) -> Rejection {
    if sftp::is_no_such_file(&error) {
        Rejection::new("not_found")
    } else {
        Rejection::detail("io", error)
    }
}

fn tracked_error(error: &Rejection) -> AppError {
    if error.code == "cancelled" {
        AppError::TransferCancelled
    } else {
        AppError::Sftp(
            error
                .detail
                .clone()
                .unwrap_or_else(|| error.code.to_owned()),
        )
    }
}

fn check(cancel: &CancellationToken, code: &'static str) -> Result<()> {
    if cancel.is_cancelled() {
        Err(Rejection::new(code))
    } else {
        Ok(())
    }
}

async fn owned<T: Send + 'static>(
    task: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    tokio::spawn(task)
        .await
        .map_err(|e| Rejection::detail("io", e))?
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|e| Rejection::detail("io", e))?
}

async fn local_operation<T: Send + 'static>(
    state: &AppState,
    id: Uuid,
    work: impl FnOnce(&mut Document, &CancellationToken) -> Result<T> + Send + 'static,
) -> Result<T> {
    document_operation(state, id, work, |_, _| {}).await
}

async fn local_edit(
    state: &AppState,
    id: Uuid,
    work: impl FnOnce(&mut Document, &CancellationToken) -> Result<Level> + Send + 'static,
) -> Result<Level> {
    document_operation(state, id, work, Slot::record_exit_view).await
}

async fn document_operation<T: Send + 'static>(
    state: &AppState,
    id: Uuid,
    work: impl FnOnce(&mut Document, &CancellationToken) -> Result<T> + Send + 'static,
    record: impl FnOnce(&Slot, &T) + Send + 'static,
) -> Result<T> {
    let slot = state.archives.get(id)?;
    let mut guard = slot.operation()?;
    blocking(move || {
        check(&slot.cancel, "session_closed")?;
        let doc = guard.as_mut().ok_or_else(|| Rejection::new("not_found"))?;
        let result = work(doc, &slot.cancel)?;
        record(&slot, &result);
        check(&slot.cancel, "session_closed")?;
        Ok(result)
    })
    .await
}

struct Registration {
    sessions: SharedSessions,
    session: Arc<SftpSession>,
    completion: TransferCompletion,
    session_id: SessionId,
}

impl Registration {
    async fn start(
        sessions: SharedSessions,
        slot: &Slot,
        id: TransferId,
        name: String,
        direction: TransferDirection,
        cancel: CancellationToken,
    ) -> Result<Self> {
        check(&slot.cancel, "session_closed")?;
        let session = session_sftp(&sessions, slot.session_id)
            .await
            .map_err(app_error)?;
        let (ssh, completion) = register_transfer_in(
            &sessions,
            slot.session_id,
            &session,
            TransferState {
                id,
                direction,
                file_name: name,
                total_bytes: 0,
                bytes_transferred: 0,
                cancel_token: cancel.clone(),
            },
        )
        .await
        .map_err(app_error)?;
        let registration = Self {
            sessions,
            session,
            completion,
            session_id: slot.session_id,
        };
        if !Arc::ptr_eq(&slot.ssh, &ssh) || slot.cancel.is_cancelled() {
            cancel.cancel();
            registration.finish(Err(AppError::TransferCancelled)).await;
            return Err(Rejection::new("session_closed"));
        }
        Ok(registration)
    }

    async fn finish(self, result: std::result::Result<TransferId, AppError>) {
        let _ = unregister_transfer_in(
            &self.sessions,
            self.session_id,
            &self.session,
            self.completion,
            result,
        )
        .await;
    }
}

async fn read_opening(
    session: &SftpSession,
    path: &str,
    progress: &Progress<impl Fn(TransferEvent) -> bool>,
) -> Result<(String, Vec<u8>)> {
    let work = async {
        let canonical = session.canonicalize(path).await.map_err(sftp_error)?;
        let attrs = session
            .symlink_metadata(&canonical)
            .await
            .map_err(sftp_error)?;
        if !attrs.is_regular() {
            return Err(Rejection::new("not_found"));
        }
        let size = attrs.size.ok_or_else(|| Rejection::new("io"))?;
        let limit = Limits::default().archive_bytes as u64;
        if size > limit {
            return Err(Rejection::new("archive_limit"));
        }
        let mut file = session.open(&canonical).await.map_err(sftp_error)?;
        let opened_attrs = file.metadata().await.map_err(sftp_error)?;
        if !opened_attrs.is_regular() || opened_attrs.size != Some(size) {
            return Err(Rejection::new("io"));
        }
        progress.started(
            path.rsplit('/').next().unwrap_or(path),
            size,
            TransferDirection::Download,
        );
        let mut bytes = Vec::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            check(&progress.cancel, "cancelled")?;
            let n = file
                .read(&mut buffer)
                .await
                .map_err(|err| Rejection::detail("io", err))?;
            if n == 0 {
                break;
            }
            if bytes.len() as u64 + n as u64 > limit {
                return Err(Rejection::new("archive_limit"));
            }
            if bytes.len() as u64 + n as u64 > size {
                return Err(Rejection::new("io"));
            }
            bytes.extend_from_slice(&buffer[..n]);
            progress.progress(bytes.len() as u64, size);
        }
        file.shutdown()
            .await
            .map_err(|err| Rejection::detail("io", err))?;
        if bytes.len() as u64 != size
            || session.canonicalize(path).await.map_err(sftp_error)? != canonical
        {
            return Err(Rejection::new("io"));
        }
        Ok((canonical, bytes))
    };
    tokio::select! {
        biased;
        _ = progress.cancel.cancelled() => Err(Rejection::new("cancelled")),
        result = work => result,
    }
}

async fn open_inner(
    store: Store,
    sessions: SharedSessions,
    session_id: SessionId,
    path: String,
    transfer_id: TransferId,
    on_progress: Channel<TransferEvent>,
) -> Result<ArchiveView> {
    let (ssh, connection) = {
        let sessions = sessions.lock().await;
        let session = sessions
            .get(&session_id)
            .filter(|s| s.state == SessionState::Connected)
            .ok_or_else(|| Rejection::new("session_closed"))?;
        (
            session
                .ssh_handle
                .clone()
                .ok_or_else(|| Rejection::new("session_closed"))?,
            session.cancel_token.clone(),
        )
    };
    let slot = store.reserve(session_id, ssh, &connection)?;
    let id = slot.id;
    let result = async {
        let mut guard = slot.operation()?;
        let cancel = slot.cancel.child_token();
        let progress = Progress {
            send: |event| on_progress.send(event).is_ok(),
            id: transfer_id,
            cancel: cancel.clone(),
        };
        let registration = Registration::start(
            sessions,
            &slot,
            transfer_id,
            path.rsplit('/').next().unwrap_or(&path).to_owned(),
            TransferDirection::Download,
            cancel.clone(),
        )
        .await?;
        let result = async {
            let remote = sftp::open_sftp(&slot.ssh, &cancel)
                .await
                .map_err(app_error)?;
            let (canonical, bytes) = read_opening(&remote, &path, &progress).await?;
            check(&cancel, "cancelled")?;
            let (doc, view) = blocking(move || {
                let doc = Document::open(id, path, canonical, bytes)?;
                let view = doc.view()?;
                Ok((doc, view))
            })
            .await?;
            check(&cancel, "cancelled")?;
            *guard = Some(doc);
            slot.record_exit_view(&view.level);
            Ok(view)
        }
        .await;
        registration
            .finish(result.as_ref().map(|_| transfer_id).map_err(tracked_error))
            .await;
        progress.finish(result.as_ref().err().map(|error| error.code.to_owned()));
        if cancel.is_cancelled() && result.is_ok() {
            return Err(Rejection::new("cancelled"));
        }
        result
    }
    .await;
    if result.is_err() {
        store.close(id);
    }
    result
}

#[tauri::command]
pub async fn archive_open(
    state: State<'_, AppState>,
    session_id: SessionId,
    path: String,
    transfer_id: TransferId,
    on_progress: Channel<TransferEvent>,
) -> Result<ArchiveView> {
    owned(open_inner(
        state.archives.clone(),
        state.sessions.clone(),
        session_id,
        path,
        transfer_id,
        on_progress,
    ))
    .await
}

#[tauri::command]
pub async fn archive_level(
    state: State<'_, AppState>,
    archive_id: Uuid,
    chain: Vec<String>,
) -> Result<Level> {
    local_operation(&state, archive_id, move |doc, _| doc.level(&chain)).await
}

#[tauri::command]
pub async fn archive_read_text(
    state: State<'_, AppState>,
    archive_id: Uuid,
    chain: Vec<String>,
    entry_id: String,
    encoding: Encoding,
) -> Result<TextView> {
    local_operation(&state, archive_id, move |doc, _| {
        doc.read_text(&chain, &entry_id, encoding)
    })
    .await
}

#[tauri::command]
pub async fn archive_write_text(
    state: State<'_, AppState>,
    archive_id: Uuid,
    chain: Vec<String>,
    entry_id: String,
    text: String,
    encoding: Encoding,
) -> Result<Level> {
    local_edit(&state, archive_id, move |doc, _| {
        doc.write_text(&chain, &entry_id, &text, encoding)
    })
    .await
}

#[tauri::command]
pub async fn archive_replace(
    state: State<'_, AppState>,
    archive_id: Uuid,
    chain: Vec<String>,
    entry_id: String,
    local_path: String,
) -> Result<Level> {
    local_edit(&state, archive_id, move |doc, _| {
        doc.replace(&chain, &entry_id, || local::read(Path::new(&local_path)))
    })
    .await
}

#[tauri::command]
pub async fn archive_add(
    state: State<'_, AppState>,
    archive_id: Uuid,
    chain: Vec<String>,
    folder: String,
    local_paths: Vec<String>,
    replace_existing: bool,
) -> Result<Level> {
    local_edit(&state, archive_id, move |doc, _| {
        let paths = local_paths
            .into_iter()
            .map(|path| {
                let path = PathBuf::from(path);
                Ok((local::basename(&path)?, path))
            })
            .collect::<Result<_>>()?;
        doc.add(&chain, &folder, paths, replace_existing, local::read)
    })
    .await
}

#[tauri::command]
pub async fn archive_delete(
    state: State<'_, AppState>,
    archive_id: Uuid,
    chain: Vec<String>,
    entry_ids: Vec<String>,
    folders: Vec<String>,
) -> Result<Level> {
    local_edit(&state, archive_id, move |doc, _| {
        doc.delete(&chain, &entry_ids, &folders)
    })
    .await
}

fn extract(
    doc: &Document,
    chain: &[String],
    entry_ids: &[String],
    folders: &[String],
    destination: &Path,
    overwrite: bool,
    cancel: &CancellationToken,
) -> Result<Extracted> {
    let mut budget = Budget::new(Limits::default());
    let selection = doc.select(chain, entry_ids, folders, &mut budget)?;
    let root = local::root(destination).map_err(|err| Rejection::detail("local_file", err))?;
    let mut result = Extracted {
        written: 0,
        skipped: Vec::new(),
    };
    let read = selection.reader()?;
    let mut used = HashSet::new();
    for entry in &selection.entries {
        check(cancel, "session_closed")?;
        let mut write = || -> std::result::Result<(), &'static str> {
            if let Some(error) = entry.ambiguity {
                return Err(error.code());
            }
            let path = safe_relative_path(&entry.raw, entry.utf8).map_err(|e| e.code())?;
            let spelling = path.to_string_lossy().to_lowercase();
            if !used.insert(spelling) {
                return Err("duplicate_name");
            }
            let data = if entry.directory {
                Arc::default()
            } else {
                read(entry, &mut budget).map_err(|e| e.code)?
            };
            local::extract(&root, &path, entry.directory, &data, overwrite)
                .map_err(|e| local::skip_code(&e))
        };
        match (write)() {
            Ok(()) if !entry.directory => result.written += 1,
            Ok(()) => {}
            Err(code) => result.skipped.push(Skipped {
                name: entry.name.clone(),
                code,
            }),
        }
    }
    Ok(result)
}

#[tauri::command]
pub async fn archive_extract(
    state: State<'_, AppState>,
    archive_id: Uuid,
    chain: Vec<String>,
    entry_ids: Vec<String>,
    folders: Vec<String>,
    destination: String,
    overwrite: bool,
) -> Result<Extracted> {
    local_operation(&state, archive_id, move |doc, cancel| {
        extract(
            doc,
            &chain,
            &entry_ids,
            &folders,
            Path::new(&destination),
            overwrite,
            cancel,
        )
    })
    .await
}

#[tauri::command]
pub async fn archive_revert(
    state: State<'_, AppState>,
    archive_id: Uuid,
    change_id: Uuid,
) -> Result<Level> {
    local_edit(&state, archive_id, move |doc, _| doc.revert(change_id)).await
}

#[tauri::command]
pub async fn archive_discard(state: State<'_, AppState>, archive_id: Uuid) -> Result<Level> {
    local_edit(&state, archive_id, |doc, _| doc.discard()).await
}

// Only the exact stored question, never the IPC flag alone, is an approval.
async fn replace_adapter(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    original: &Document,
    next: &Document,
    view: ArchiveView,
    confirmation: SaveQuestions,
    signed: bool,
    progress: &Progress<impl Fn(TransferEvent) -> bool + Sync>,
) -> (SaveOutcome, SaveQuestions) {
    let mut ack = 0_u64;
    let outcome = safe_replace::replace(
        stream,
        safe_replace::Replacement {
            path: &original.path,
            opened_canonical_path: Some(&original.canonical),
            opened: &original.opened,
            new: &next.opened,
            confirmations: safe_replace::Confirmations {
                allow_remote_change: confirmation.remote,
                allow_metadata_change: confirmation.metadata,
            },
        },
        |delta| {
            ack = ack.saturating_add(delta);
            progress.progress(ack, next.opened.len() as u64);
        },
        &progress.cancel,
    )
    .await;
    save_outcome(
        outcome,
        &original.canonical,
        view,
        confirmation.remote,
        signed,
    )
}

fn save_outcome(
    outcome: safe_replace::Outcome,
    canonical: &str,
    view: ArchiveView,
    approved_remote: Option<safe_replace::ContentHash>,
    signed: bool,
) -> (SaveOutcome, SaveQuestions) {
    let mut questions = SaveQuestions::default();
    let result = match outcome {
        safe_replace::Outcome::Saved { backup_path } => SaveOutcome::Saved {
            path: canonical.to_owned(),
            backup_path,
            view,
            warning: signed.then_some("signature_invalidated"),
        },
        safe_replace::Outcome::RemoteChanged {
            sha256,
            link_moved,
            backup_path,
            ..
        } => {
            questions.remote = sha256.filter(|_| !link_moved);
            SaveOutcome::RemoteChanged {
                can_confirm: questions.remote.is_some(),
                link_moved,
                backup_path,
            }
        }
        safe_replace::Outcome::MetadataNotPreserved {
            detail,
            change,
            can_confirm: true,
            ..
        } => {
            // The engine already matched the remote approval against this exact
            // snapshot. Carry it forward only with the new metadata question;
            // both still have to be confirmed on the next attempt.
            questions.remote = approved_remote;
            questions.metadata = Some(change);
            SaveOutcome::MetadataChange { detail, change }
        }
        safe_replace::Outcome::MetadataNotPreserved {
            path,
            detail,
            can_confirm: false,
            ..
        } => SaveOutcome::Failed {
            reason: "permission",
            detail,
            paths: vec![path],
        },
        safe_replace::Outcome::Cancelled { backup_path, .. } => {
            SaveOutcome::Cancelled { backup_path }
        }
        safe_replace::Outcome::Failed { path, kind, detail } => SaveOutcome::Failed {
            reason: if kind == safe_replace::FailureKind::PermissionOrSpace {
                "permission"
            } else {
                "io"
            },
            detail,
            paths: vec![path],
        },
        safe_replace::Outcome::Uncertain { paths, detail } => SaveOutcome::Uncertain {
            paths: [
                Some(paths.destination),
                paths.current_link_target,
                paths.temporary,
                paths.backup,
            ]
            .into_iter()
            .flatten()
            .collect(),
            detail,
        },
    };
    (result, questions)
}

async fn save_inner(
    store: Store,
    sessions: SharedSessions,
    archive_id: Uuid,
    approved: (bool, bool),
    transfer_id: TransferId,
    on_progress: Channel<TransferEvent>,
) -> Result<SaveOutcome> {
    let slot = store.get(archive_id)?;
    let mut guard = slot.operation()?;
    let doc = guard.as_mut().ok_or_else(|| Rejection::new("not_found"))?;
    let confirmation = doc.take_confirmation(approved);
    let original = doc.clone();
    let cancel = slot.cancel.child_token();
    let progress = Progress {
        send: |event| on_progress.send(event).is_ok(),
        id: transfer_id,
        cancel: cancel.clone(),
    };
    let registration = Registration::start(
        sessions,
        &slot,
        transfer_id,
        original.name().to_owned(),
        TransferDirection::Upload,
        cancel.clone(),
    )
    .await?;
    let result = async {
        let draft = original.clone();
        let (next, view, signed) = blocking(move || {
            let signed = draft.level(&[])?.signed;
            let mut next = draft;
            let rebuilt = next.build()?;
            let view = next.publish(rebuilt)?;
            Ok((next, view, signed))
        }).await?;
        progress.started(original.name(), next.opened.len() as u64, TransferDirection::Upload);
        let lock = store.save_lock(&original.canonical);
        let _locked = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(SaveOutcome::Cancelled { backup_path: None }),
            lock = lock.lock() => lock,
        };
        let stream = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(SaveOutcome::Cancelled { backup_path: None }),
            stream = tokio::time::timeout(Duration::from_secs(30), sftp::open_sftp_stream(&slot.ssh, &cancel)) => {
                match stream {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(AppError::TransferCancelled)) => return Ok(SaveOutcome::Cancelled { backup_path: None }),
                    Ok(Err(e)) => return Ok(SaveOutcome::Failed { reason: "io", detail: e.to_string(), paths: vec![original.canonical.clone()] }),
                    Err(e) => return Ok(SaveOutcome::Failed { reason: "io", detail: e.to_string(), paths: vec![original.canonical.clone()] }),
                }
            },
        };
        // Do not select over or abort this future. Once it has sent a request,
        // even closing the window must let the server save/cleanup settle.
        let (result, questions) = replace_adapter(stream, &original, &next, view, confirmation, signed, &progress).await;
        if !slot.cancel.is_cancelled() {
            if let SaveOutcome::Saved { view, .. } = &result {
                slot.record_exit_view(&view.level);
                *guard = Some(next);
            } else if let Some(doc) = guard.as_mut() {
                doc.remember_questions(questions);
            }
        }
        Ok(result)
    }.await;
    let transfer = match &result {
        Ok(SaveOutcome::Saved { .. }) => Ok(transfer_id),
        Ok(SaveOutcome::Cancelled { .. }) => Err(AppError::TransferCancelled),
        Ok(SaveOutcome::RemoteChanged { .. }) => Err(AppError::Sftp("remoteChanged".into())),
        Ok(SaveOutcome::MetadataChange { .. }) => Err(AppError::Sftp("metadataChange".into())),
        Ok(SaveOutcome::Failed { detail, .. } | SaveOutcome::Uncertain { detail, .. }) => {
            Err(AppError::Sftp(detail.clone()))
        }
        Err(error) => Err(tracked_error(error)),
    };
    let failure = transfer.as_ref().err().map(ToString::to_string);
    registration.finish(transfer).await;
    store.record_save(exit_report(transfer_id, &original.path, &result));
    progress.finish(failure);
    result
}

fn exit_report(id: TransferId, path: &str, result: &Result<SaveOutcome>) -> SaveReport {
    let (outcome, detail, backup_path, paths) = match result {
        Ok(SaveOutcome::Saved { backup_path, .. }) => {
            ("saved", None, Some(backup_path.clone()), vec![])
        }
        Ok(SaveOutcome::Cancelled { backup_path }) => {
            ("cancelled", None, backup_path.clone(), vec![])
        }
        Ok(SaveOutcome::RemoteChanged { backup_path, .. }) => (
            "remoteChanged",
            None,
            backup_path.clone(),
            vec![path.to_owned()],
        ),
        Ok(SaveOutcome::MetadataChange { detail, .. }) => (
            "metadataChange",
            Some(detail.clone()),
            None,
            vec![path.to_owned()],
        ),
        Ok(SaveOutcome::Failed { detail, paths, .. }) => {
            ("failed", Some(detail.clone()), None, paths.clone())
        }
        Ok(SaveOutcome::Uncertain { detail, paths }) => {
            ("uncertain", Some(detail.clone()), None, paths.clone())
        }
        Err(error) => (
            "failed",
            Some(
                error
                    .detail
                    .clone()
                    .unwrap_or_else(|| error.code.to_owned()),
            ),
            None,
            vec![path.to_owned()],
        ),
    };
    SaveReport {
        transfer_id: id,
        outcome,
        detail,
        backup_path,
        paths,
    }
}

#[tauri::command]
pub async fn archive_save(
    app: AppHandle,
    state: State<'_, AppState>,
    archive_id: Uuid,
    allow_remote_change: bool,
    allow_metadata_change: bool,
    transfer_id: TransferId,
    on_progress: Channel<TransferEvent>,
) -> Result<SaveOutcome> {
    let result = owned(save_inner(
        state.archives.clone(),
        state.sessions.clone(),
        archive_id,
        (allow_remote_change, allow_metadata_change),
        transfer_id,
        on_progress,
    ))
    .await;
    super::app::archive_save_completed(&app);
    result
}

#[tauri::command]
pub async fn archive_close(state: State<'_, AppState>, archive_id: Uuid) -> Result<()> {
    let store = state.archives.clone();
    owned(async move {
        store.close_and_wait(archive_id).await;
        Ok(())
    })
    .await
}

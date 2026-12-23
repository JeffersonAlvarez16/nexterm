// commands/sftp.rs — SFTP Tauri commands
//
// Handles: sftp_open, sftp_close, sftp_list_dir, sftp_stat, sftp_mkdir,
// sftp_delete, sftp_rename, sftp_upload, sftp_download, sftp_cancel_transfer,
// list_local_dir
//
// Design: The global sessions lock is held only long enough to extract an
// Arc<SftpSession> clone, then dropped BEFORE any SFTP I/O. This prevents
// transfers (upload/download) from blocking the entire app and eliminates the
// double-lock pattern that affected all SFTP operations.
//
// Transfer progress is streamed via Tauri Channel. The command returns
// the TransferId once the transfer completes (or fails/cancels).

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

use russh_sftp::client::SftpSession;
use tauri::ipc::{Channel, Response};
use tauri::State;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::AppError;
use crate::ssh::sftp::{self, listing};
use crate::state::{
    AppState, FileContent, FileEntry, FileType, SearchResult, SessionId, SharedSessions,
    SharedSshHandle, TransferDirection, TransferEvent, TransferId, TransferState,
};

fn open_with_selected_app(path: &Path, app_path: &str) -> Result<(), AppError> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("open")
            .arg("-a")
            .arg(app_path)
            .arg(path)
            .output()
            .map_err(|e| {
                AppError::Sftp(format!(
                    "Failed to open '{}' with selected app '{}': {e}",
                    path.display(),
                    app_path
                ))
            })?;

        if !output.status.success() {
            return Err(AppError::Sftp(format!(
                "Failed to open '{}' with selected app '{}': {}",
                path.display(),
                app_path,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }

        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        Command::new(app_path).arg(path).spawn().map_err(|e| {
            AppError::Sftp(format!(
                "Failed to open '{}' with selected app '{}': {e}",
                path.display(),
                app_path
            ))
        })?;
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    {
        Command::new(app_path).arg(path).spawn().map_err(|e| {
            AppError::Sftp(format!(
                "Failed to open '{}' with selected app '{}': {e}",
                path.display(),
                app_path
            ))
        })?;
        return Ok(());
    }

    #[allow(unreachable_code)]
    Err(AppError::Sftp(
        "Open With is not supported on this platform".to_string(),
    ))
}

#[tauri::command]
pub async fn choose_application(prompt: Option<String>) -> Result<Option<String>, AppError> {
    // `prompt` is only read by the macOS/Windows chooser blocks below; on other
    // platforms the function returns Ok(None) without using it.
    #[cfg_attr(
        all(not(target_os = "macos"), not(target_os = "windows")),
        allow(unused_variables)
    )]
    let prompt = prompt.unwrap_or_else(|| "Choose application".to_string());

    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "POSIX path of (choose application with prompt {})",
            apple_script_string(&prompt)
        );

        let output = Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()
            .map_err(|e| AppError::Sftp(format!("Failed to open application chooser: {e}")))?;

        if output.status.success() {
            let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if selected.is_empty() {
                return Ok(None);
            }
            return Ok(Some(selected));
        }

        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("User canceled") || stderr.contains("-128") {
            return Ok(None);
        }

        Err(AppError::Sftp(format!(
            "Failed to choose application: {}",
            stderr.trim()
        )))
    }

    #[cfg(target_os = "windows")]
    {
        let script = format!(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.OpenFileDialog
$dialog.Title = '{title}'
$dialog.Filter = 'Applications (*.exe)|*.exe|All files (*.*)|*.*'
$dialog.CheckFileExists = $true
$dialog.Multiselect = $false
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{
  [Console]::Out.Write($dialog.FileName)
}}
"#,
            title = powershell_single_quoted(&prompt)
        );

        let output = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &script])
            .output()
            .map_err(|e| AppError::Sftp(format!("Failed to open application chooser: {e}")))?;

        if output.status.success() {
            let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if selected.is_empty() {
                return Ok(None);
            }
            return Ok(Some(selected));
        }

        return Err(AppError::Sftp(format!(
            "Failed to choose application: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        Ok(None)
    }
}

#[cfg(target_os = "macos")]
fn apple_script_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(target_os = "windows")]
fn powershell_single_quoted(value: &str) -> String {
    value.replace("'", "''")
}

// ─── SFTP Session Lifecycle ─────────────────────────────

async fn ensure_sftp(
    state: &AppState,
    session_id: SessionId,
) -> Result<Arc<SftpSession>, AppError> {
    session_sftp(&state.sessions, session_id).await
}

/// Reuse one lazily opened subsystem per live connection without holding the
/// sessions map across SSH I/O. Shared by local IPC and the remote read adapter.
pub(crate) async fn session_sftp(
    sessions: &SharedSessions,
    session_id: SessionId,
) -> Result<Arc<SftpSession>, AppError> {
    let (ssh, cancel, opening) = {
        let sessions = sessions.lock().await;
        let session = sessions
            .get(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        if session.state != crate::state::SessionState::Connected {
            return Err(AppError::NotConnected);
        }
        if let Some(sftp) = &session.sftp {
            return Ok(sftp.session.clone());
        }
        let ssh = session.ssh_handle.clone().ok_or(AppError::NotConnected)?;
        let opening = ssh
            .sftp_open
            .lock()
            .unwrap()
            .get_or_insert_with(Arc::default)
            .clone();
        (ssh, session.cancel_token.clone(), opening)
    };

    let sftp = opening
        .get_or_try_init(|| sftp::open_sftp(&ssh, &cancel))
        .await?;
    let mut sessions = sessions.lock().await;
    let session = sessions
        .get_mut(&session_id)
        .ok_or(AppError::SessionNotFound(session_id))?;
    if session.state != crate::state::SessionState::Connected || cancel.is_cancelled() {
        return Err(AppError::NotConnected);
    }
    let slot = ssh.sftp_open.lock().unwrap();
    if !slot
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, &opening))
    {
        // Close (and possibly a new open) superseded this initialization.
        return Err(AppError::NotConnected);
    }
    if session.sftp.is_none() {
        session.sftp = Some(crate::state::SftpSessionHandle {
            session: sftp.clone(),
            active_transfers: Default::default(),
        });
        tracing::info!("SFTP subsystem opened for session {session_id}");
    }
    // Keep the reservation identity until close so other callers already
    // waiting on this same initialization can use the published session.
    Ok(sftp.clone())
}

// The active transfer record supplies the stop signal; this one-shot outcome
// lets cancel IPC wait for cleanup without retaining the sessions lock.
pub(crate) type TransferOutcome = Option<Result<(), String>>;
static TRANSFER_OUTCOMES: Mutex<BTreeMap<TransferId, watch::Receiver<TransferOutcome>>> =
    Mutex::new(BTreeMap::new());

pub(crate) struct TransferCompletion {
    id: TransferId,
    sender: watch::Sender<TransferOutcome>,
    registered: bool,
}

impl TransferCompletion {
    fn track(id: TransferId) -> Result<Self, AppError> {
        let mut outcomes = TRANSFER_OUTCOMES.lock().unwrap();
        if outcomes.contains_key(&id) {
            return Err(AppError::Sftp("Transfer ID is already active".into()));
        }
        let (sender, receiver) = watch::channel(None);
        outcomes.insert(id, receiver);
        Ok(Self {
            id,
            sender,
            registered: true,
        })
    }

    pub(crate) fn for_exit(id: TransferId) -> (Self, watch::Receiver<TransferOutcome>) {
        let (sender, receiver) = watch::channel(None);
        (
            Self {
                id,
                sender,
                registered: false,
            },
            receiver,
        )
    }

    fn mark_finished(&self, result: &Result<TransferId, AppError>) {
        let outcome = match result {
            Err(AppError::TransferCancelled) => Ok(()),
            Err(error) => Err(error.to_string()),
            Ok(_) => Err("Transfer already completed".into()),
        };
        self.sender.send_replace(Some(outcome));
    }
}

impl Drop for TransferCompletion {
    fn drop(&mut self) {
        if self.registered {
            TRANSFER_OUTCOMES.lock().unwrap().remove(&self.id);
        }
    }
}

async fn unregister_transfer(
    state: &AppState,
    session_id: SessionId,
    sftp_session: &Arc<SftpSession>,
    completion: TransferCompletion,
    result: Result<TransferId, AppError>,
) -> Result<TransferId, AppError> {
    unregister_transfer_in(
        &state.sessions,
        session_id,
        sftp_session,
        completion,
        result,
    )
    .await
}

pub(crate) async fn unregister_transfer_in(
    sessions: &SharedSessions,
    session_id: SessionId,
    sftp_session: &Arc<SftpSession>,
    completion: TransferCompletion,
    result: Result<TransferId, AppError>,
) -> Result<TransferId, AppError> {
    if let Some(sftp) = sessions
        .lock()
        .await
        .get_mut(&session_id)
        .and_then(|session| session.sftp.as_mut())
        .filter(|sftp| Arc::ptr_eq(&sftp.session, sftp_session))
    {
        sftp.active_transfers.remove(&completion.id);
    }
    completion.mark_finished(&result);
    result
}

/// Register only against the SFTP instance that will run this transfer.
async fn register_transfer(
    state: &AppState,
    session_id: SessionId,
    sftp_session: &Arc<SftpSession>,
    transfer: TransferState,
) -> Result<(SharedSshHandle, TransferCompletion), AppError> {
    register_transfer_in(&state.sessions, session_id, sftp_session, transfer).await
}

pub(crate) async fn register_transfer_in(
    sessions: &SharedSessions,
    session_id: SessionId,
    sftp_session: &Arc<SftpSession>,
    transfer: TransferState,
) -> Result<(SharedSshHandle, TransferCompletion), AppError> {
    let mut sessions = sessions.lock().await;
    let session = sessions
        .get_mut(&session_id)
        .ok_or(AppError::SessionNotFound(session_id))?;
    if session.state != crate::state::SessionState::Connected {
        return Err(AppError::NotConnected);
    }
    let ssh = session.ssh_handle.clone().ok_or(AppError::NotConnected)?;
    let sftp = session
        .sftp
        .as_mut()
        .filter(|sftp| Arc::ptr_eq(&sftp.session, sftp_session))
        .ok_or(AppError::NotConnected)?;
    let completion = TransferCompletion::track(transfer.id)?;
    sftp.active_transfers.insert(transfer.id, transfer);
    Ok((ssh, completion))
}

/// Open the SFTP subsystem on an existing SSH session.
/// Returns the remote home directory path.
#[tauri::command]
pub async fn sftp_open(
    state: State<'_, AppState>,
    session_id: SessionId,
) -> Result<String, AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    sftp::get_home_dir(&sftp_session).await
}

/// Close the SFTP subsystem.
#[tauri::command]
pub async fn sftp_close(state: State<'_, AppState>, session_id: SessionId) -> Result<(), AppError> {
    let (sftp, opening) = {
        let mut sessions = state.sessions.lock().await;
        let session = sessions
            .get_mut(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        let opening = session
            .ssh_handle
            .as_ref()
            .and_then(|ssh| ssh.sftp_open.lock().unwrap().take());
        for ((id, _), active) in LISTINGS.lock().unwrap().iter() {
            if *id == session_id {
                active.cancel.cancel();
            }
        }
        (session.sftp.take(), opening)
    };
    // Dropping an unpublished subsystem can close its stream, so do so
    // outside the sessions mutex as well.
    drop(opening);

    if let Some(sftp) = sftp {
        for transfer in sftp.active_transfers.values() {
            transfer.cancel_token.cancel();
        }
        let _ = sftp.session.close().await;
        tracing::info!("SFTP subsystem closed for session {session_id}");
    }
    Ok(())
}

// ─── File Operations ────────────────────────────────────
//
// All operations below use ensure_sftp() to clone the shared session.
// The sessions map is used only for lookup and publication, never for I/O.

type ListingKey = (SessionId, Uuid);
static LISTINGS: Mutex<BTreeMap<ListingKey, ListingControl>> = Mutex::new(BTreeMap::new());
const LISTING_BATCH_WINDOW: u32 = 4;
const LISTING_ACK_TIMEOUT: Duration = Duration::from_secs(10);

struct ListingControl {
    cancel: CancellationToken,
    ack: watch::Sender<u32>,
}

struct ListingRegistration(ListingKey);

impl Drop for ListingRegistration {
    fn drop(&mut self) {
        LISTINGS.lock().unwrap().remove(&self.0);
    }
}

// Desktop listing IPC only; keep FileEntry intact for stat and other consumers.
// The webview retains these tuples and reconstructs paths from the listed directory.
// Keep the optional kind codes in sync with CompactRemoteEntry in listingEntries.ts.
#[derive(serde::Serialize)]
struct CompactListingEntry(
    String,
    u64,
    Option<i64>,
    u32,
    #[serde(skip_serializing_if = "Option::is_none")] Option<u8>,
);

impl From<FileEntry> for CompactListingEntry {
    fn from(entry: FileEntry) -> Self {
        let kind = match (entry.file_type, entry.link_target.as_deref()) {
            (FileType::File, _) => None,
            (FileType::Directory, _) => Some(1),
            (FileType::Symlink, Some("directory")) => Some(2),
            (FileType::Symlink, Some("file")) => Some(3),
            (FileType::Symlink, Some("broken")) => Some(4),
            (FileType::Other, _) => Some(5),
            (FileType::Symlink, _) => Some(6),
        };
        Self(
            entry.name,
            entry.size,
            entry.modified,
            entry.permissions,
            kind,
        )
    }
}

#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ListingEvent {
    Ready,
    Batch {
        entries: Vec<CompactListingEntry>,
        #[serde(skip_serializing_if = "Option::is_none")]
        checkpoint: Option<u32>,
    },
}

struct ListingOutput {
    channel: Channel<Response>,
    cancel: CancellationToken,
    ack: watch::Receiver<u32>,
    started: Instant,
    first_batch: Option<Duration>,
    batches: u32,
    bytes: usize,
    entries: usize,
    serialize: Duration,
    wait: Duration,
}

impl ListingOutput {
    fn send(&mut self, event: ListingEvent) -> Result<(), AppError> {
        let start = Instant::now();
        let json = serde_json::to_string(&event)?;
        self.serialize += start.elapsed();
        self.bytes += json.len();
        self.channel
            .send(Response::new(json))
            .map_err(|_| AppError::Sftp("Could not send directory listing to the browser".into()))
    }

    async fn batch(&mut self, entries: Vec<FileEntry>, finish: bool) -> Result<(), AppError> {
        if self.cancel.is_cancelled() {
            return Err(AppError::TransferCancelled);
        }
        self.batches += 1;
        self.entries += entries.len();
        // Bound messages queued in Tauri and the webview. A final checkpoint
        // also guarantees that IPC completion cannot overtake the final batch.
        let checkpoint =
            (finish || self.batches.is_multiple_of(LISTING_BATCH_WINDOW)).then_some(self.batches);
        let entries = entries.into_iter().map(CompactListingEntry::from).collect();
        self.send(ListingEvent::Batch {
            entries,
            checkpoint,
        })?;
        if self.entries != 0 && self.first_batch.is_none() {
            self.first_batch = Some(self.started.elapsed());
        }
        if let Some(checkpoint) = checkpoint {
            let start = Instant::now();
            let result = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => Err(AppError::TransferCancelled),
                result = tokio::time::timeout(LISTING_ACK_TIMEOUT, self.ack.wait_for(|ack| *ack >= checkpoint)) => {
                    result.ok().and_then(Result::ok).map(|_| ())
                        .ok_or_else(|| AppError::Sftp("Directory listing browser acknowledgement timed out".into()))
                }
            };
            self.wait += start.elapsed();
            result?;
        }
        Ok(())
    }
}

impl listing::BatchSink for ListingOutput {
    async fn send_batch(&mut self, entries: Vec<FileEntry>) -> Result<(), AppError> {
        self.batch(entries, false).await
    }
}

/// Stream directory entries in bounded batches while the browser consumes them.
#[tauri::command]
pub async fn sftp_list_dir(
    state: State<'_, AppState>,
    session_id: SessionId,
    request_id: Uuid,
    path: String,
    on_entries: Channel<Response>,
) -> Result<(), AppError> {
    let key = (session_id, request_id);
    let (ssh, cancel, ack) = {
        let sessions = state.sessions.lock().await;
        let session = sessions
            .get(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        if session.state != crate::state::SessionState::Connected {
            return Err(AppError::NotConnected);
        }
        let ssh = session.ssh_handle.clone().ok_or(AppError::NotConnected)?;
        let cancel = session.cancel_token.child_token();
        let (ack_tx, ack_rx) = watch::channel(0);
        let mut active = LISTINGS.lock().unwrap();
        match active.entry(key) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(ListingControl {
                    cancel: cancel.clone(),
                    ack: ack_tx,
                });
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                return Err(AppError::Sftp(
                    "Directory listing request is already active".into(),
                ));
            }
        }
        (ssh, cancel, ack_rx)
    };
    let _registration = ListingRegistration(key);
    let started = Instant::now();
    let mut output = ListingOutput {
        channel: on_entries,
        cancel: cancel.clone(),
        ack,
        started,
        first_batch: None,
        batches: 0,
        bytes: 0,
        entries: 0,
        serialize: Duration::ZERO,
        wait: Duration::ZERO,
    };

    output.send(ListingEvent::Ready)?;
    tracing::info!(target: crate::SFTP_LISTING_LOG_TARGET, %request_id, "SFTP listing started");
    let result = async {
        let raw = listing::open(&ssh, &cancel).await;
        tracing::info!(target: crate::SFTP_LISTING_LOG_TARGET, %request_id, isolated = raw.is_ok(),
            open_ms = started.elapsed().as_millis() as u64, "SFTP listing channel ready");
        match raw {
            Ok(raw) => {
                listing::stream_raw(raw, &path, request_id, &cancel, &mut output).await?;
            }
            Err(_) if cancel.is_cancelled() => return Err(AppError::TransferCancelled),
            Err(_) => {
                // Use the shared subsystem if the dedicated open was refused,
                // or if an earlier CHANNEL_OPEN is still pending.
                let shared = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(AppError::TransferCancelled),
                    shared = ensure_sftp(&state, session_id) => shared?,
                };
                listing::stream_shared(shared, &path, request_id, &cancel, &mut output).await?;
            }
        }
        output.batch(Vec::new(), true).await
    }
    .await;
    tracing::info!(target: crate::SFTP_LISTING_LOG_TARGET, %request_id, successful = result.is_ok(),
        cancelled = cancel.is_cancelled(), entries = output.entries, batches = output.batches,
        json_bytes = output.bytes, serialize_ms = output.serialize.as_millis() as u64,
        first_batch_ms = ?output.first_batch.map(|duration| duration.as_millis()),
        ack_wait_ms = output.wait.as_millis() as u64, total_ms = started.elapsed().as_millis() as u64,
        "SFTP listing IPC phases");
    result
}

/// Acknowledge receipt of the current batch window.
#[tauri::command]
pub fn sftp_list_dir_ack(session_id: SessionId, request_id: Uuid, checkpoint: u32) {
    if let Some(active) = LISTINGS.lock().unwrap().get(&(session_id, request_id)) {
        active.ack.send_if_modified(|ack| {
            if checkpoint <= *ack {
                return false;
            }
            *ack = checkpoint;
            true
        });
    }
}

/// Stop a superseded directory listing without closing the shared SFTP session.
#[tauri::command]
pub fn sftp_cancel_list_dir(session_id: SessionId, request_id: Uuid) {
    if let Some(active) = LISTINGS.lock().unwrap().get(&(session_id, request_id)) {
        active.cancel.cancel();
    }
}

/// Get metadata for a remote file/directory.
#[tauri::command]
pub async fn sftp_stat(
    state: State<'_, AppState>,
    session_id: SessionId,
    path: String,
) -> Result<FileEntry, AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    sftp::stat(&sftp_session, &path).await
}

/// Create a remote directory.
#[tauri::command]
pub async fn sftp_mkdir(
    state: State<'_, AppState>,
    session_id: SessionId,
    path: String,
) -> Result<(), AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    sftp::mkdir(&sftp_session, &path).await
}

/// Delete a remote file or directory. If recursive is true, deletes
/// non-empty directories by removing contents first.
#[tauri::command]
pub async fn sftp_delete(
    state: State<'_, AppState>,
    session_id: SessionId,
    path: String,
    recursive: bool,
) -> Result<(), AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    sftp::delete(&sftp_session, &path, recursive).await
}

/// Rename a remote file or directory.
#[tauri::command]
pub async fn sftp_rename(
    state: State<'_, AppState>,
    session_id: SessionId,
    from: String,
    to: String,
) -> Result<(), AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    sftp::rename(&sftp_session, &from, &to).await
}

// ─── File Viewer ────────────────────────────────────────

/// Read a remote file for in-app preview.
///
/// Returns the file content decoded as text with metadata.
/// Rejects binary files and files larger than 50 MB.
///
/// Lock strategy: same as other file operations — ensure_sftp clones
/// the Arc<SftpSession>, drops the global lock, then runs SFTP I/O.
#[tauri::command]
pub async fn sftp_read_file(
    state: State<'_, AppState>,
    session_id: SessionId,
    remote_path: String,
    max_lines: Option<usize>,
) -> Result<FileContent, AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    sftp::read_file(&sftp_session, &remote_path, None, max_lines).await
}

// ─── File Write (in-app editor save) ───────────────────

/// Inner (testable) implementation for sftp_write_file.
/// Shared by the Tauri command and unit tests.
pub(crate) async fn sftp_write_file_inner(
    state: &AppState,
    session_id: SessionId,
    remote_path: String,
    content: String,
) -> Result<(), AppError> {
    let sftp_session = ensure_sftp(state, session_id).await?;
    let write = state.work.write(None)?;
    let _publish = write.publish()?;
    sftp::write_file(&sftp_session, &remote_path, &content).await
}

/// Write content to a remote file, creating or truncating it.
///
/// Used by the in-app file editor to save changes back to the server.
/// Content is expected to be valid UTF-8 text (the editor rejects binary
/// files at load time, so only text can be round-tripped through it).
///
/// Lock strategy: same as other sftp commands — ensure_sftp clones the
/// Arc<SftpSession>, drops the global lock, then runs SFTP I/O.
#[tauri::command]
pub async fn sftp_write_file(
    state: State<'_, AppState>,
    session_id: SessionId,
    remote_path: String,
    content: String,
) -> Result<(), AppError> {
    sftp_write_file_inner(&state, session_id, remote_path, content).await
}

// ─── Recursive File Search ──────────────────────────────

/// Search for files by name across subdirectories on the remote server.
///
/// Uses breadth-first traversal starting from `base_path`.
/// Matches filenames containing `query` (case-insensitive).
///
/// Lock strategy: same as other SFTP commands — ensure_sftp clones the
/// Arc<SftpSession>, drops the global lock, then runs SFTP I/O.
#[tauri::command]
pub async fn sftp_search(
    state: State<'_, AppState>,
    session_id: SessionId,
    base_path: String,
    query: String,
    max_depth: Option<u32>,
    max_results: Option<u32>,
) -> Result<Vec<SearchResult>, AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    let depth = max_depth.unwrap_or(5);
    let results_limit = max_results.unwrap_or(100);
    sftp::search_files(&sftp_session, &base_path, &query, depth, results_limit).await
}

// ─── File Transfers ─────────────────────────────────────

/// Upload a local file to the remote server with chunked progress.
///
/// Progress events are streamed via the Tauri Channel parameter.
/// The command completes when the transfer finishes (success/failure/cancel).
/// Returns the transfer ID.
///
/// Lock strategy (C1 fix): the global sessions lock is acquired once to
/// clone the Arc<SftpSession> and register the transfer, then dropped
/// BEFORE the actual file I/O begins. This allows terminal input,
/// disconnect, and other SFTP operations to proceed during transfers.
#[tauri::command]
pub async fn sftp_upload(
    state: State<'_, AppState>,
    session_id: SessionId,
    local_path: String,
    remote_path: String,
    on_progress: Channel<TransferEvent>,
) -> Result<TransferId, AppError> {
    let local = PathBuf::from(&local_path);

    // Validate local file exists
    if !local.exists() {
        return Err(AppError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Local file not found: {local_path}"),
        )));
    }

    // Get file metadata for transfer tracking
    let file_metadata = tokio::fs::metadata(&local).await.map_err(AppError::Io)?;
    let total_bytes = file_metadata.len();
    let file_name = local
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();

    // Hold admission through publication, restore and transfer cleanup.
    let cancel_token = CancellationToken::new();
    let write = state.work.write(Some(cancel_token.clone()))?;
    let transfer_id = Uuid::new_v4();

    let sftp_session = ensure_sftp(&state, session_id).await?;
    let (ssh, completion) = register_transfer(
        &state,
        session_id,
        &sftp_session,
        TransferState {
            id: transfer_id,
            direction: TransferDirection::Upload,
            file_name,
            total_bytes,
            bytes_transferred: 0,
            cancel_token: cancel_token.clone(),
        },
    )
    .await?;

    // Execute the transfer WITHOUT holding the global lock (C1 fix)
    // Pass the same transfer_id down so events and cancellation use ONE id
    let result = sftp::upload(
        &sftp_session,
        &ssh,
        &local,
        &remote_path,
        transfer_id,
        on_progress,
        cancel_token,
        &write,
    )
    .await;

    unregister_transfer(&state, session_id, &sftp_session, completion, result).await
}

/// Download a remote file to the local filesystem with chunked progress.
///
/// Progress events are streamed via the Tauri Channel parameter.
/// The command completes when the transfer finishes (success/failure/cancel).
/// Returns the transfer ID.
///
/// Lock strategy (C1 fix): same as sftp_upload — clone Arc, drop lock,
/// run I/O without holding the global sessions lock.
#[tauri::command]
pub async fn sftp_download(
    state: State<'_, AppState>,
    session_id: SessionId,
    remote_path: String,
    local_path: String,
    on_progress: Channel<TransferEvent>,
) -> Result<TransferId, AppError> {
    let local = PathBuf::from(&local_path);
    let file_name = remote_path
        .rsplit('/')
        .next()
        .unwrap_or("unknown")
        .to_string();

    // Create cancellation token
    let cancel_token = CancellationToken::new();
    let transfer_id = Uuid::new_v4();

    let sftp_session = ensure_sftp(&state, session_id).await?;
    let size_hint = sftp_session
        .metadata(&remote_path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to stat remote file: {e}")))?
        .size;
    let (ssh, completion) = register_transfer(
        &state,
        session_id,
        &sftp_session,
        TransferState {
            id: transfer_id,
            direction: TransferDirection::Download,
            file_name,
            total_bytes: size_hint.unwrap_or(0),
            bytes_transferred: 0,
            cancel_token: cancel_token.clone(),
        },
    )
    .await?;

    // Execute the transfer WITHOUT holding the global lock (C1 fix)
    // Pass the same transfer_id down so events and cancellation use ONE id
    let result = sftp::download(
        &sftp_session,
        &ssh,
        &remote_path,
        &local,
        size_hint,
        transfer_id,
        on_progress,
        cancel_token,
    )
    .await;

    unregister_transfer(&state, session_id, &sftp_session, completion, result).await
}

/// Recursively download a remote directory tree to the local filesystem.
///
/// Reports progress as ONE aggregate transfer (total bytes summed from a
/// pre-walk of the remote tree) so the UI shows a single entry in the
/// transfer overlay rather than one per file. Symlinks below the chosen local
/// root are rejected, and setup or transfer errors are reported on the channel.
///
/// Lock strategy: same as sftp_download — clone Arc, drop lock,
/// run I/O without holding the global sessions lock.
#[tauri::command]
pub async fn sftp_download_folder(
    state: State<'_, AppState>,
    session_id: SessionId,
    remote_path: String,
    local_path: String,
    on_progress: Channel<TransferEvent>,
    // Optional conflict policy: "skip" | "overwrite" (default "overwrite").
    // Existing callers that omit this parameter get the historic overwrite behavior.
    conflict_policy: Option<String>,
    plan_id: Option<Uuid>,
) -> Result<TransferId, AppError> {
    sftp_download_folder_inner(
        &state,
        session_id,
        remote_path,
        PathBuf::from(local_path),
        on_progress,
        conflict_policy.into(),
        plan_id,
    )
    .await
}

async fn sftp_download_folder_inner(
    state: &AppState,
    session_id: SessionId,
    remote_path: String,
    local: PathBuf,
    on_progress: Channel<TransferEvent>,
    policy: sftp::ConflictPolicy,
    plan_id: Option<Uuid>,
) -> Result<TransferId, AppError> {
    let folder_name = remote_path
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("folder")
        .to_string();

    let cancel_token = CancellationToken::new();
    let transfer_id = Uuid::new_v4();

    let (sftp_session, ssh, completion) = async {
        let sftp_session = ensure_sftp(state, session_id).await?;
        let (ssh, completion) = register_transfer(
            state,
            session_id,
            &sftp_session,
            TransferState {
                id: transfer_id,
                direction: TransferDirection::Download,
                file_name: folder_name,
                total_bytes: 0,
                bytes_transferred: 0,
                cancel_token: cancel_token.clone(),
            },
        )
        .await?;
        Ok((sftp_session, ssh, completion))
    }
    .await
    .inspect_err(|error| sftp::report_download_failure(error, transfer_id, &on_progress))?;

    let prepared =
        plan_id.and_then(|id| take_download_plan(id, &sftp_session, &remote_path, &local));
    let result = sftp::download_dir(
        &sftp_session,
        &ssh,
        &remote_path,
        &local,
        transfer_id,
        on_progress,
        cancel_token,
        policy,
        prepared,
    )
    .await;

    unregister_transfer(state, session_id, &sftp_session, completion, result).await
}

/// Recursively upload a local directory tree to the remote server.
///
/// Reports progress as ONE aggregate transfer (total bytes summed from a
/// pre-walk of the local tree) so the UI shows a single entry in the
/// transfer overlay rather than one per file.
///
/// Lock strategy: same as sftp_download_folder — clone Arc, drop lock,
/// run I/O without holding the global sessions lock.
#[tauri::command]
pub async fn sftp_upload_folder(
    state: State<'_, AppState>,
    session_id: SessionId,
    local_path: String,
    remote_path: String,
    on_progress: Channel<TransferEvent>,
    // Optional conflict policy: "skip" | "overwrite" (default "overwrite").
    conflict_policy: Option<String>,
) -> Result<TransferId, AppError> {
    let local = PathBuf::from(&local_path);
    let folder_name = local
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("folder")
        .to_string();

    let cancel_token = CancellationToken::new();
    let write = state.work.write(Some(cancel_token.clone()))?;
    let transfer_id = Uuid::new_v4();

    let sftp_session = ensure_sftp(&state, session_id).await?;
    let (ssh, completion) = register_transfer(
        &state,
        session_id,
        &sftp_session,
        TransferState {
            id: transfer_id,
            direction: TransferDirection::Upload,
            file_name: folder_name,
            total_bytes: 0,
            bytes_transferred: 0,
            cancel_token: cancel_token.clone(),
        },
    )
    .await?;

    let policy = sftp::ConflictPolicy::from(conflict_policy);

    let result = sftp::upload_dir(
        &sftp_session,
        &ssh,
        &local,
        &remote_path,
        transfer_id,
        on_progress,
        cancel_token,
        policy,
        &write,
    )
    .await;

    unregister_transfer(&state, session_id, &sftp_session, completion, result).await
}

/// Cancel an active file transfer and wait for its remote cleanup before acknowledging it.
#[tauri::command]
pub async fn sftp_cancel_transfer(
    state: State<'_, AppState>,
    session_id: SessionId,
    transfer_id: TransferId,
) -> Result<(), AppError> {
    cancel_transfer_inner(&state, session_id, transfer_id).await
}

pub(crate) async fn cancel_transfer_inner(
    state: &AppState,
    session_id: SessionId,
    transfer_id: TransferId,
) -> Result<(), AppError> {
    let mut outcome = {
        let sessions = state.sessions.lock().await;
        let handle = sessions
            .get(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        let sftp_handle = handle
            .sftp
            .as_ref()
            .ok_or_else(|| AppError::Sftp("SFTP session not available".into()))?;
        let transfer = sftp_handle
            .active_transfers
            .get(&transfer_id)
            .ok_or_else(|| AppError::Sftp(format!("Transfer not found: {transfer_id}")))?;
        let outcome = TRANSFER_OUTCOMES
            .lock()
            .unwrap()
            .get(&transfer_id)
            .cloned()
            .ok_or_else(|| AppError::Sftp("SFTP transfer cleanup could not be confirmed".into()))?;
        transfer.cancel_token.cancel();
        outcome
    };
    let status = outcome
        .wait_for(Option::is_some)
        .await
        .map_err(|_| AppError::Sftp("SFTP transfer cleanup could not be confirmed".into()))?;
    status
        .as_ref()
        .expect("watch predicate checked")
        .clone()
        .map_err(AppError::Sftp)?;
    tracing::info!("Cancelled transfer {transfer_id}");
    Ok(())
}

// ─── Open with External Application ─────────────────────

/// Download a remote file to a temp directory and open it with the system's
/// default application.
///
/// - Creates a "nexterm" subdirectory under the system temp dir
/// - Downloads the file via SFTP with chunked progress reporting
/// - Opens with the OS default handler (macOS: `open`, Windows: `start`,
///   Linux: `xdg-open`)
/// - The temp file persists until system cleanup or app restart
///
/// Progress events are streamed via Tauri Channel so the frontend can
/// display a progress bar during download.
///
/// Lock strategy: same as other SFTP commands — ensure_sftp clones the
/// Arc<SftpSession>, drops the global lock, then runs SFTP I/O.
#[tauri::command]
pub async fn sftp_open_external(
    state: State<'_, AppState>,
    session_id: SessionId,
    remote_path: String,
    file_name: String,
    on_progress: Channel<TransferEvent>,
) -> Result<(), AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;

    // 1. Create temp directory: <system_temp>/nexterm/
    let temp_dir = std::env::temp_dir().join("nexterm");
    tokio::fs::create_dir_all(&temp_dir)
        .await
        .map_err(AppError::Io)?;

    // 2. Build unique local path to avoid collisions between sessions
    //    Format: <temp>/nexterm/<uuid>_<filename>
    let unique_name = format!("{}_{}", Uuid::new_v4(), file_name);
    let local_path = temp_dir.join(&unique_name);

    // 3. Download with progress reporting
    sftp::download_to_path_with_progress(
        &sftp_session,
        &remote_path,
        &local_path,
        &file_name,
        &on_progress,
    )
    .await?;

    tracing::info!(
        "Downloaded '{}' to temp for external open: {}",
        remote_path,
        local_path.display()
    );

    // 4. Open with the OS default application (or "Open With" chooser on Windows)
    //
    // - macOS: `open <path>` — opens with the default app for the file type
    // - Linux: `xdg-open <path>` — same behavior
    // - Windows: `rundll32 shell32.dll,OpenAs_RunDLL <path>` — shows the
    //   "Open With" chooser dialog so the user can pick an application
    #[cfg(target_os = "windows")]
    {
        let path_str = local_path.to_string_lossy().to_string();
        std::process::Command::new("rundll32")
            .args(["shell32.dll,OpenAs_RunDLL", &path_str])
            .spawn()
            .map_err(|e| {
                AppError::Sftp(format!(
                    "Failed to open 'Open With' dialog for '{}': {e}",
                    local_path.display()
                ))
            })?;
    }

    #[cfg(not(target_os = "windows"))]
    {
        open::that(&local_path).map_err(|e| {
            AppError::Sftp(format!(
                "Failed to open '{}' with system app: {e}",
                local_path.display()
            ))
        })?;
    }

    Ok(())
}

#[tauri::command]
pub async fn sftp_open_with_app(
    state: State<'_, AppState>,
    session_id: SessionId,
    remote_path: String,
    file_name: String,
    app_path: String,
    on_progress: Channel<TransferEvent>,
) -> Result<String, AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;

    let temp_dir = std::env::temp_dir().join("nexterm");
    tokio::fs::create_dir_all(&temp_dir)
        .await
        .map_err(AppError::Io)?;

    let unique_name = format!("{}_{}", Uuid::new_v4(), file_name);
    let local_path = temp_dir.join(&unique_name);

    sftp::download_to_path_with_progress(
        &sftp_session,
        &remote_path,
        &local_path,
        &file_name,
        &on_progress,
    )
    .await?;

    open_with_selected_app(&local_path, &app_path)?;

    Ok(local_path.to_string_lossy().to_string())
}

// ─── Save As & Reveal in File Manager ───────────────────

/// Download a remote file to a user-chosen local path and reveal it in
/// the system file manager (Finder on macOS, Explorer on Windows, etc.).
///
/// The frontend is responsible for showing the save dialog and passing
/// the chosen path. This command just downloads + reveals.
///
/// Progress events are streamed via Tauri Channel.
///
/// Lock strategy: same as other SFTP commands — ensure_sftp clones the
/// Arc<SftpSession>, drops the global lock, then runs SFTP I/O.
#[tauri::command]
pub async fn sftp_save_and_reveal(
    state: State<'_, AppState>,
    session_id: SessionId,
    remote_path: String,
    local_path: String,
    file_name: String,
    on_progress: Channel<TransferEvent>,
) -> Result<(), AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    let local = PathBuf::from(&local_path);

    // Ensure parent directory exists
    if let Some(parent) = local.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(AppError::Io)?;
    }

    // Download with progress reporting
    sftp::download_to_path_with_progress(
        &sftp_session,
        &remote_path,
        &local,
        &file_name,
        &on_progress,
    )
    .await?;

    tracing::info!(
        "Downloaded '{}' to user-chosen path: {}",
        remote_path,
        local.display()
    );

    // Reveal the file in the system file manager
    // macOS: `open -R /path/to/file` selects it in Finder
    // Windows/Linux: open the parent directory
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(&local)
            .spawn()
            .map_err(|e| AppError::Sftp(format!("Failed to reveal file in Finder: {e}")))?;
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(parent) = local.parent() {
            open::that(parent)
                .map_err(|e| AppError::Sftp(format!("Failed to reveal file in Explorer: {e}")))?;
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(parent) = local.parent() {
            open::that(parent).map_err(|e| {
                AppError::Sftp(format!("Failed to reveal file in file manager: {e}"))
            })?;
        }
    }

    Ok(())
}

// ─── Local Filesystem Browsing ──────────────────────────

/// List local directory contents. Returns FileEntry[] compatible with
/// the remote SFTP listing format.
///
/// Cross-platform:
/// - Unix: includes permission bits, symlink detection
/// - Windows: omits Unix permissions (shows 0), simplified file types
/// - Includes hidden files (dotfiles on Unix, hidden attribute on Windows)
#[tauri::command]
pub async fn list_local_dir(path: String) -> Result<Vec<FileEntry>, AppError> {
    let dir_path = PathBuf::from(&path);

    // Validate path exists and is a directory
    let metadata = tokio::fs::metadata(&dir_path).await.map_err(AppError::Io)?;

    if !metadata.is_dir() {
        return Err(AppError::Io(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!("Not a directory: {path}"),
        )));
    }

    let mut entries = Vec::new();
    let mut read_dir = tokio::fs::read_dir(&dir_path).await.map_err(AppError::Io)?;

    while let Some(entry) = read_dir.next_entry().await.map_err(AppError::Io)? {
        let entry_name = entry.file_name().to_string_lossy().to_string();
        let entry_path = entry.path();
        let entry_path_str = entry_path.to_string_lossy().to_string();

        // Get metadata — follow symlinks first, fall back to symlink metadata
        let (meta, is_symlink) = match tokio::fs::metadata(&entry_path).await {
            Ok(m) => {
                // Check if it's a symlink by also checking symlink_metadata
                let is_sym = match tokio::fs::symlink_metadata(&entry_path).await {
                    Ok(sm) => sm.is_symlink(),
                    Err(_) => false,
                };
                (m, is_sym)
            }
            Err(_) => {
                // Broken symlink or permission denied — try symlink_metadata
                match tokio::fs::symlink_metadata(&entry_path).await {
                    Ok(sm) => {
                        let is_sym = sm.is_symlink();
                        (sm, is_sym)
                    }
                    Err(e) => {
                        tracing::warn!("Cannot read metadata for {entry_path_str}: {e}");
                        continue; // Skip entries we can't read
                    }
                }
            }
        };

        let file_type = if is_symlink {
            FileType::Symlink
        } else if meta.is_dir() {
            FileType::Directory
        } else if meta.is_file() {
            FileType::File
        } else {
            FileType::Other
        };

        // For symlinks, resolve target type using the followed metadata
        let link_target = if is_symlink {
            // `meta` was obtained via metadata() which follows symlinks,
            // so it reflects the target's type
            if meta.is_dir() {
                Some("directory".to_string())
            } else if meta.is_file() {
                Some("file".to_string())
            } else {
                // If we got here via symlink_metadata fallback, the symlink is broken
                Some("broken".to_string())
            }
        } else {
            None
        };

        let size = meta.len();

        // Modified time as Unix timestamp
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);

        // Accessed time as Unix timestamp
        let accessed = meta
            .accessed()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);

        // Platform-specific permission handling
        #[cfg(unix)]
        let (permissions, permissions_str, owner, group) = {
            use std::os::unix::fs::MetadataExt;
            let mode = meta.mode();
            let perms_str = crate::ssh::sftp::format_unix_permissions(mode, &file_type);
            (mode, perms_str, Some(meta.uid()), Some(meta.gid()))
        };

        #[cfg(not(unix))]
        let (permissions, permissions_str, owner, group) = {
            let perms: u32 = if meta.permissions().readonly() {
                0o444
            } else {
                0o644
            };
            let perms_str = if meta.is_dir() {
                if meta.permissions().readonly() {
                    "dr-xr-xr-x".to_string()
                } else {
                    "drwxr-xr-x".to_string()
                }
            } else if meta.permissions().readonly() {
                "-r--r--r--".to_string()
            } else {
                "-rw-r--r--".to_string()
            };
            (perms, perms_str, None::<u32>, None::<u32>)
        };

        entries.push(FileEntry {
            name: entry_name,
            path: entry_path_str,
            file_type,
            size,
            permissions,
            permissions_str,
            modified,
            accessed,
            owner,
            group,
            link_target,
        });
    }

    // Sort: directories first, then alphabetical
    entries.sort_by(|a, b| {
        let a_is_dir = matches!(a.file_type, FileType::Directory);
        let b_is_dir = matches!(b.file_type, FileType::Directory);
        b_is_dir
            .cmp(&a_is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(entries)
}

// ─── Open Local File with System Default App ────────────

/// Open a local file with the operating system's default application.
///
/// This is used when the user double-clicks a file in the LOCAL pane of the
/// SFTP browser. Local files should NOT go through SFTP — they should open
/// natively (e.g., TextEdit, VS Code, Preview, etc.).
#[tauri::command]
pub async fn open_local_file(path: String) -> Result<(), AppError> {
    let file_path = std::path::Path::new(&path);

    if !file_path.exists() {
        return Err(AppError::Sftp(format!("File does not exist: {}", path)));
    }

    open::that(&path)
        .map_err(|e| AppError::Sftp(format!("Failed to open '{}' with system app: {e}", path)))?;

    tracing::info!("Opened local file with system app: {}", path);
    Ok(())
}

#[tauri::command]
pub async fn open_local_file_with(path: String, app_path: String) -> Result<(), AppError> {
    let file_path = Path::new(&path);

    if !file_path.exists() {
        return Err(AppError::Sftp(format!("File does not exist: {}", path)));
    }

    open_with_selected_app(file_path, &app_path)?;

    tracing::info!("Opened local file with selected app: {}", path);
    Ok(())
}

// Local in-app text editing intentionally does not expose Rust read/write IPC
// for arbitrary local paths. Local files open with the OS handler instead;
// remote SFTP files remain editable through session-scoped SFTP commands.

// ─── Conflict Detection Commands ─────────────────────────

/// Check whether a remote path exists, distinguishing SSH_FX_NO_SUCH_FILE from
/// real errors (permissions, network, etc.).
///
/// Returns:
/// - `Ok(Some(FileEntry))` — path exists.
/// - `Ok(None)`            — path does not exist (SSH_FX_NO_SUCH_FILE).
/// - `Err(_)`              — any other error propagates — never silently
///                           treated as "not found".
///
/// Lock strategy: same as other SFTP commands.
#[tauri::command]
pub async fn sftp_remote_exists(
    state: State<'_, AppState>,
    session_id: SessionId,
    path: String,
) -> Result<Option<FileEntry>, AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    sftp::remote_exists(&sftp_session, &path).await
}

/// Stat a local file path.
///
/// Returns:
/// - `Ok(Some({size, modified}))` — file exists; size in bytes, modified as
///   Unix timestamp (seconds).
/// - `Ok(None)`                   — path does not exist.
/// - `Err(_)`                     — any other I/O error (permissions, etc.).
#[tauri::command]
pub async fn local_stat(path: String) -> Result<Option<sftp::LocalFileStat>, AppError> {
    sftp::local_stat_internal(std::path::Path::new(&path)).await
}

// Only cache a small number of transfer plans. Plans are short-lived, tied to
// the exact session instance and both paths, and never trusted from the UI.
const PLAN_TTL: Duration = Duration::from_secs(300);
const MAX_PLANS: usize = 8;
const MAX_PLAN_BYTES: usize = 8 * 1024 * 1024;

struct PreparedDownload {
    id: Uuid,
    session: Weak<SftpSession>,
    remote: String,
    local: PathBuf,
    prepared_at: Instant,
    plan: sftp::DownloadPlan,
}

static DOWNLOAD_PLANS: Mutex<VecDeque<PreparedDownload>> = Mutex::new(VecDeque::new());

fn expire_download_plans(plans: &mut VecDeque<PreparedDownload>) {
    plans.retain(|plan| plan.prepared_at.elapsed() < PLAN_TTL && plan.session.strong_count() > 0);
}

fn remember_download_plan(plan: PreparedDownload) {
    if plan.plan.approximate_size() > MAX_PLAN_BYTES {
        return;
    }
    let mut plans = DOWNLOAD_PLANS.lock().unwrap();
    expire_download_plans(&mut plans);
    plans.retain(|existing| existing.id != plan.id || !existing.session.ptr_eq(&plan.session));
    if plans.len() == MAX_PLANS {
        plans.pop_front();
    }
    plans.push_back(plan);
}

fn take_download_plan(
    id: Uuid,
    session: &Arc<SftpSession>,
    remote: &str,
    local: &Path,
) -> Option<sftp::DownloadPlan> {
    let mut plans = DOWNLOAD_PLANS.lock().unwrap();
    expire_download_plans(&mut plans);
    let owner = Arc::downgrade(session);
    let index = plans.iter().position(|plan| {
        plan.id == id && plan.session.ptr_eq(&owner) && plan.remote == remote && plan.local == local
    })?;
    plans.remove(index).map(|plan| plan.plan)
}

/// Pre-walk a remote directory and return every file that conflicts with an
/// existing local file at the corresponding destination path.
///
/// Used to show a single batch-conflict dialog before starting a folder download,
/// so the user can choose Skip All or Overwrite All up-front.
///
/// Lock strategy: same as other SFTP commands — ensure_sftp clones the
/// Arc<SftpSession>, drops the global lock, then runs SFTP I/O.
#[tauri::command]
pub async fn sftp_check_conflicts(
    state: State<'_, AppState>,
    session_id: SessionId,
    remote_path: String,
    local_path: String,
    plan_id: Option<Uuid>,
) -> Result<Vec<sftp::ConflictEntry>, AppError> {
    let sftp_session = ensure_sftp(&state, session_id).await?;
    let local = PathBuf::from(local_path);
    let (conflicts, plan) = sftp::check_conflicts(&sftp_session, &remote_path, &local).await?;
    if let Some(id) = plan_id {
        remember_download_plan(PreparedDownload {
            id,
            session: Arc::downgrade(&sftp_session),
            remote: remote_path,
            local,
            prepared_at: Instant::now(),
            plan,
        });
    }
    Ok(conflicts)
}

// ─── Tests ────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn listing_ipc_is_at_least_three_times_smaller_for_75k_files() {
        use super::*;
        use serde_json::{json, Value};
        use tauri::ipc::InvokeResponseBody;

        let cancel = CancellationToken::new();
        let (ack_tx, ack) = watch::channel(u32::MAX);
        let messages = Arc::new(Mutex::new(Vec::new()));
        let captured = messages.clone();
        let channel = Channel::new(move |body| {
            let InvokeResponseBody::Json(body) = body else {
                panic!("expected JSON event");
            };
            captured.lock().unwrap().push(body);
            Ok(())
        });
        let mut output = ListingOutput {
            channel,
            cancel,
            ack,
            started: Instant::now(),
            first_batch: None,
            batches: 0,
            bytes: 0,
            entries: 0,
            serialize: Duration::ZERO,
            wait: Duration::ZERO,
        };
        let make_file = |i| {
            let name = format!("FACTURA{i:05}.xml");
            FileEntry {
                path: format!("/home/example/BUZZSRI/errores/{name}"),
                name,
                file_type: FileType::File,
                size: 8192 + i,
                permissions: 0o100644,
                permissions_str: "-rw-r--r--".into(),
                modified: Some(1_700_000_000 + i as i64),
                accessed: Some(1_700_000_000),
                owner: Some(1000),
                group: Some(1000),
                link_target: None,
            }
        };
        const TOTAL: usize = 75_000;
        output.send(ListingEvent::Ready).unwrap();
        let mut before = r#"{"type":"ready"}"#.len();
        for (i, start) in (0..TOTAL).step_by(listing::BATCH_SIZE).enumerate() {
            let entries: Vec<_> = (start..(start + listing::BATCH_SIZE).min(TOTAL))
                .map(|index| make_file(index as u64))
                .collect();
            let mut legacy = json!({ "type": "batch", "entries": &entries });
            if (i + 1) % LISTING_BATCH_WINDOW as usize == 0 {
                legacy["checkpoint"] = json!(i + 1);
            }
            before += legacy.to_string().len();
            output.batch(entries, false).await.unwrap();
        }
        let final_checkpoint = output.batches + 1;
        before += json!({ "type": "batch", "entries": [], "checkpoint": final_checkpoint })
            .to_string()
            .len();
        output.batch(Vec::new(), true).await.unwrap();
        let messages = messages.lock().unwrap();
        let after: usize = messages.iter().map(String::len).sum();
        assert!(
            after * 3 <= before,
            "listing JSON bytes (old -> compact): {before} -> {after}"
        );
        assert_eq!((before, after), (17_625_611, 3_300_611));
        assert_eq!(output.bytes, after);
        assert_eq!(output.entries, TOTAL);
        let first: Value = serde_json::from_str(&messages[1]).unwrap();
        assert_eq!(
            first["entries"][0],
            json!(["FACTURA00000.xml", 8192, 1_700_000_000, 0o100644])
        );
        let final_event: Value = serde_json::from_str(messages.last().unwrap()).unwrap();
        assert_eq!(
            final_event,
            json!({ "type": "batch", "entries": [], "checkpoint": final_checkpoint })
        );
        drop(ack_tx);
    }

    #[test]
    fn listing_wire_kinds_preserve_directories_symlinks_and_other_entries() {
        use super::*;
        use serde_json::json;
        for (file_type, link_target, kind) in [
            (FileType::Directory, None, 1),
            (FileType::Symlink, Some("directory"), 2),
            (FileType::Symlink, Some("file"), 3),
            (FileType::Symlink, Some("broken"), 4),
            (FileType::Other, None, 5),
            (FileType::Symlink, None, 6),
        ] {
            let row = CompactListingEntry::from(FileEntry {
                name: "é\".txt".into(),
                path: "/parent/é\".txt".into(),
                file_type,
                size: 7,
                permissions: 0o755,
                permissions_str: "unused".into(),
                modified: None,
                accessed: None,
                owner: None,
                group: None,
                link_target: link_target.map(str::to_owned),
            });
            assert_eq!(
                serde_json::to_value(row).unwrap(),
                json!(["é\".txt", 7, null, 0o755, kind])
            );
        }
    }

    #[tokio::test]
    async fn listing_waits_for_browser_checkpoint_before_producing_more_batches() {
        use super::*;
        let (ack_tx, ack) = watch::channel(0);
        let cancel = CancellationToken::new();
        let channel = Channel::new(|_| Ok(()));
        let mut output = ListingOutput {
            channel,
            cancel: cancel.clone(),
            ack,
            started: Instant::now(),
            first_batch: None,
            batches: 0,
            bytes: 0,
            entries: 0,
            serialize: Duration::ZERO,
            wait: Duration::ZERO,
        };

        for _ in 1..LISTING_BATCH_WINDOW {
            output.batch(Vec::new(), false).await.unwrap();
        }
        {
            let mut batch = std::pin::pin!(output.batch(Vec::new(), false));
            assert!(futures_util::poll!(&mut batch).is_pending());
            ack_tx.send_replace(LISTING_BATCH_WINDOW);
            assert!(batch.await.is_ok());
        }

        let mut finish = std::pin::pin!(output.batch(Vec::new(), true));
        assert!(futures_util::poll!(&mut finish).is_pending());
        cancel.cancel();
        assert!(matches!(finish.await, Err(AppError::TransferCancelled)));
    }

    use std::collections::HashMap;
    use std::sync::Arc;

    use tokio::sync::Mutex;
    use uuid::Uuid;

    use crate::state::{AppState, SessionHandle, SessionState};

    fn make_empty_state() -> AppState {
        AppState {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            ..Default::default()
        }
    }

    fn make_disconnected_session(session_id: Uuid) -> SessionHandle {
        SessionHandle {
            id: session_id,
            profile: Default::default(),
            user_id: Uuid::nil(),
            username: "testuser".to_string(),
            state: SessionState::Disconnected,
            ssh_handle: None,
            bastion_handle: None,
            terminals: HashMap::new(),
            sftp: None,
            tunnels: HashMap::new(),
            keepalive_task: None,
            monitoring_task: None,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            remote_forward_registry: None,
        }
    }

    #[tokio::test]
    async fn cancel_ipc_acknowledges_only_after_transfer_cleanup() {
        use super::*;
        use russh_sftp::{protocol::StatusCode, server};

        struct Peer;
        impl server::Handler for Peer {
            type Error = StatusCode;
            fn unimplemented(&self) -> Self::Error {
                StatusCode::OpUnsupported
            }
        }
        let (client, peer) = tokio::io::duplex(1024);
        server::run(peer, Peer).await;
        let sftp = Arc::new(SftpSession::new(client).await.unwrap());
        let state = make_empty_state();
        let session_id = Uuid::new_v4();
        let transfer_id = Uuid::new_v4();
        let token = CancellationToken::new();
        let mut session = make_disconnected_session(session_id);
        session.sftp = Some(crate::state::SftpSessionHandle {
            session: sftp.clone(),
            active_transfers: [(
                transfer_id,
                TransferState {
                    id: transfer_id,
                    direction: TransferDirection::Upload,
                    file_name: "file".into(),
                    total_bytes: 42,
                    bytes_transferred: 0,
                    cancel_token: token.clone(),
                },
            )]
            .into(),
        });
        state.sessions.lock().await.insert(session_id, session);
        let completion = TransferCompletion::track(transfer_id).unwrap();
        let mut cancel = std::pin::pin!(cancel_transfer_inner(&state, session_id, transfer_id));
        tokio::select! {
            biased;
            result = &mut cancel => panic!("cancel acknowledged before cleanup: {result:?}"),
            _ = std::future::ready(()) => {}
        }
        assert!(token.is_cancelled());
        assert!(
            state.sessions.try_lock().is_ok(),
            "cancel held the sessions lock while waiting"
        );
        let result = unregister_transfer(
            &state,
            session_id,
            &sftp,
            completion,
            Err(AppError::TransferCancelled),
        )
        .await;
        assert!(matches!(result, Err(AppError::TransferCancelled)));
        cancel.await.unwrap();
        assert!(state.sessions.lock().await[&session_id]
            .sftp
            .as_ref()
            .unwrap()
            .active_transfers
            .is_empty());
    }

    #[tokio::test]
    async fn recursive_download_emits_one_failed_event_when_session_is_missing() {
        let state = make_empty_state();
        let session_id = Uuid::new_v4();
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("destination");
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let on_progress = tauri::ipc::Channel::new({
            let events = Arc::clone(&events);
            move |body| {
                let tauri::ipc::InvokeResponseBody::Json(body) = body else {
                    panic!("expected JSON event");
                };
                events
                    .lock()
                    .unwrap()
                    .push(serde_json::from_str::<serde_json::Value>(&body).unwrap());
                Ok(())
            }
        });
        let error = super::sftp_download_folder_inner(
            &state,
            session_id,
            "/remote/folder".to_string(),
            destination.clone(),
            on_progress,
            super::sftp::ConflictPolicy::Overwrite,
            None,
        )
        .await
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            format!("Session not found: {session_id}")
        );
        assert!(!destination.exists());
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        let transfer_id: Uuid =
            serde_json::from_value(events[0]["data"]["transferId"].clone()).unwrap();
        assert_eq!(
            events[0],
            serde_json::json!({
                "event": "failed",
                "data": { "transferId": transfer_id, "error": error.to_string() }
            })
        );
    }

    // ── sftp_write_file_inner error paths ─────────────────────────────────────

    #[tokio::test]
    async fn write_file_session_not_found() {
        let state = make_empty_state();
        let result = super::sftp_write_file_inner(
            &state,
            Uuid::new_v4(),
            "/tmp/test.txt".to_string(),
            "hello".to_string(),
        )
        .await;
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("Session not found"), "Unexpected error: {msg}");
    }

    #[tokio::test]
    async fn write_file_not_connected() {
        let session_id = Uuid::new_v4();
        let sessions = Arc::new(Mutex::new(HashMap::new()));
        {
            let mut guard = sessions.lock().await;
            guard.insert(session_id, make_disconnected_session(session_id));
        }
        let state = AppState {
            sessions,
            ..Default::default()
        };
        let result = super::sftp_write_file_inner(
            &state,
            session_id,
            "/tmp/test.txt".to_string(),
            "hello".to_string(),
        )
        .await;
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("Not connected"), "Unexpected error: {msg}");
    }
}

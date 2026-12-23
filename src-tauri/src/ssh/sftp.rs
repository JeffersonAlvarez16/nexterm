// ssh/sftp.rs — SFTP subsystem operations
//
// Wraps russh_sftp::client::SftpSession for file operations,
// directory listing, and chunked file transfers with progress.
//
// Key design decisions:
// - SFTP session is opened on-demand (first SFTP operation triggers it)
// - File operations map russh_sftp errors to AppError::Sftp
// - Bulk uploads/downloads pipeline bounded SFTP requests and throttle progress
// - Transfers support cancellation via CancellationToken + tokio::select!
// - Never buffers entire file in memory

use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{stream::FuturesUnordered, StreamExt};
use tauri::ipc::Channel;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::ssh::session::{ssh_request, with_ssh_read, SSH_REQUEST_TIMEOUT};
use crate::state::{
    FileContent, FileEntry, FileType, SearchResult, SharedSshHandle, TransferDirection,
    TransferEvent, TransferId,
};
use crate::{error::AppError, lifecycle::work::Write};

#[path = "sftp_bulk.rs"]
mod bulk;

#[path = "sftp_listing.rs"]
pub(crate) mod listing;

#[path = "sftp_overwrite.rs"]
pub(crate) mod overwrite;

#[cfg(test)]
#[path = "sftp_overwrite_tests.rs"]
mod overwrite_tests;

#[path = "sftp_safe_replace.rs"]
pub mod safe_replace;

#[cfg(test)]
#[path = "sftp_safe_replace_tests.rs"]
mod safe_replace_tests;

use bulk::BulkSession;
use overwrite::Files;
use russh_sftp::client::{
    error::Error as SftpError, fs::File as SftpFile, RawSftpSession, SftpSession,
};
use russh_sftp::protocol::{FileAttributes, OpenFlags};

const TRANSFER_CHUNK_SIZE: usize = 64 * 1024;
// Use russh-sftp's bounded WRITE queue; avoid an acknowledgement (and possible
// fsync) barrier on every chunk while still reporting progress during uploads.
const SEQUENTIAL_WRITE_BATCH: usize = 1024 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(125);
const UPLOAD_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

struct Progress<'a> {
    channel: &'a Channel<TransferEvent>,
    transfer_id: TransferId,
    total: u64,
    state: Mutex<ProgressState>,
}

#[derive(Default)]
struct ProgressState {
    bytes: u64,
    emitted: u64,
    last: Option<Instant>,
}

impl<'a> Progress<'a> {
    fn new(channel: &'a Channel<TransferEvent>, transfer_id: TransferId, total: u64) -> Self {
        Self {
            channel,
            transfer_id,
            total,
            state: Mutex::default(),
        }
    }

    fn add(&self, bytes: u64) {
        self.add_at(bytes, Instant::now());
    }

    fn add_at(&self, bytes: u64, now: Instant) {
        let mut state = self.state.lock().unwrap();
        state.bytes += bytes;
        if state
            .last
            .is_none_or(|last| now.duration_since(last) >= PROGRESS_INTERVAL)
        {
            self.emit(&mut state);
            state.last = Some(now);
        }
    }

    fn emit(&self, state: &mut ProgressState) {
        if state.emitted != state.bytes {
            let _ = self.channel.send(TransferEvent::Progress {
                transfer_id: self.transfer_id,
                bytes_transferred: state.bytes,
                total_bytes: self.total,
            });
            state.emitted = state.bytes;
        }
    }

    // Send the final cumulative count before the caller sends Completed/Failed.
    fn flush(&self) {
        self.emit(&mut self.state.lock().unwrap());
    }
}

async fn cancellable<T>(
    cancel: &CancellationToken,
    operation: impl std::future::Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AppError::TransferCancelled),
        result = operation => result,
    }
}

// ─── Open SFTP ──────────────────────────────────────────

async fn with_sftp_open<T, R>(
    ssh: &tokio::sync::RwLock<T>,
    cancel: &CancellationToken,
    limit: std::time::Duration,
    open: impl AsyncFnOnce(&T) -> Result<R, AppError>,
) -> Result<R, AppError> {
    with_ssh_read(ssh, cancel, limit, open).await
}

#[cfg(test)]
#[tokio::test]
async fn t4c_slow_sftp_channel_open_does_not_block_a_new_terminal() {
    use std::time::Duration;

    let ssh = tokio::sync::RwLock::new(());
    let cancel = CancellationToken::new();
    let mut opening = std::pin::pin!(with_sftp_open(
        &ssh,
        &cancel,
        Duration::from_secs(5),
        async |_| { std::future::pending::<Result<(), AppError>>().await }
    ));
    tokio::select! {
        biased;
        _ = &mut opening => panic!("slow SFTP channel unexpectedly opened"),
        _ = std::future::ready(()) => {}
    }
    let terminal = with_ssh_read(&ssh, &cancel, Duration::from_millis(60), async |_| Ok(42));
    assert_eq!(
        tokio::time::timeout(Duration::from_millis(300), terminal)
            .await
            .expect("SFTP blocked a concurrent terminal channel")
            .unwrap(),
        42
    );
}

pub(crate) async fn open_sftp_stream(
    ssh_handle: &SharedSshHandle,
    cancel: &CancellationToken,
) -> Result<impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static, AppError> {
    let channel = with_sftp_open(
        ssh_handle,
        cancel,
        SSH_REQUEST_TIMEOUT,
        async |ssh: &crate::state::SshHandle| {
            ssh.channel_open_session().await.map_err(AppError::Ssh)
        },
    )
    .await?;
    // The channel is independent of the session lock from here on.
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to request SFTP subsystem: {e}")))?;
    Ok(channel.into_stream())
}

/// Open a shared desktop SFTP subsystem on an existing SSH session.
pub async fn open_sftp(
    ssh_handle: &SharedSshHandle,
    cancel: &CancellationToken,
) -> Result<Arc<SftpSession>, AppError> {
    let sftp = ssh_request(cancel, SSH_REQUEST_TIMEOUT, async {
        SftpSession::new(open_sftp_stream(ssh_handle, cancel).await?)
            .await
            .map_err(|e| AppError::Sftp(format!("Failed to initialize SFTP session: {e}")))
    })
    .await?;

    // Set a longer timeout for operations (30 seconds)
    sftp.set_timeout(30);

    Ok(Arc::new(sftp))
}

/// Get the home directory (canonical path of ".")
pub async fn get_home_dir(sftp: &SftpSession) -> Result<String, AppError> {
    sftp.canonicalize(".")
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to get home directory: {e}")))
}

// ─── File Operations ────────────────────────────────────

/// Convert a russh_sftp DirEntry to our FileEntry type
fn dir_entry_to_file_entry(
    entry: &russh_sftp::client::fs::DirEntry,
    parent_path: &str,
) -> FileEntry {
    let name = entry.file_name();
    let metadata = entry.metadata();

    let file_type = match entry.file_type() {
        russh_sftp::protocol::FileType::Dir => FileType::Directory,
        russh_sftp::protocol::FileType::Symlink => FileType::Symlink,
        russh_sftp::protocol::FileType::File => FileType::File,
        _ => FileType::Other,
    };

    let path = if parent_path == "/" {
        format!("/{name}")
    } else {
        format!("{parent_path}/{name}")
    };

    let permissions = metadata.permissions.unwrap_or(0);
    let permissions_str = format_unix_permissions(permissions, &file_type);

    FileEntry {
        name,
        path,
        file_type,
        size: metadata.size.unwrap_or(0),
        permissions,
        permissions_str,
        modified: metadata.mtime.map(|t| t as i64),
        accessed: metadata.atime.map(|t| t as i64),
        owner: metadata.uid,
        group: metadata.gid,
        link_target: None,
    }
}

/// Convert FileAttributes (from metadata/stat) to our FileEntry type
fn attrs_to_file_entry(
    name: String,
    path: String,
    attrs: &russh_sftp::protocol::FileAttributes,
) -> FileEntry {
    let file_type = if attrs.is_dir() {
        FileType::Directory
    } else if attrs.is_symlink() {
        FileType::Symlink
    } else if attrs.is_regular() {
        FileType::File
    } else {
        FileType::Other
    };

    let permissions = attrs.permissions.unwrap_or(0);
    let permissions_str = format_unix_permissions(permissions, &file_type);

    FileEntry {
        name,
        path,
        file_type,
        size: attrs.size.unwrap_or(0),
        permissions,
        permissions_str,
        modified: attrs.mtime.map(|t| t as i64),
        accessed: attrs.atime.map(|t| t as i64),
        owner: attrs.uid,
        group: attrs.gid,
        link_target: None,
    }
}

/// Format Unix permission bits into human-readable string (e.g., "rwxr-xr-x")
pub fn format_unix_permissions(mode: u32, file_type: &FileType) -> String {
    let type_char = match file_type {
        FileType::Directory => 'd',
        FileType::Symlink => 'l',
        FileType::File => '-',
        FileType::Other => '?',
    };

    // Extract permission bits and special bits
    let perms = mode & 0o777;
    let setuid = mode & 0o4000 != 0;
    let setgid = mode & 0o2000 != 0;
    let sticky = mode & 0o1000 != 0;

    let mut s = String::with_capacity(10);
    s.push(type_char);

    // Owner
    s.push(if perms & 0o400 != 0 { 'r' } else { '-' });
    s.push(if perms & 0o200 != 0 { 'w' } else { '-' });
    s.push(match (perms & 0o100 != 0, setuid) {
        (true, true) => 's',
        (false, true) => 'S',
        (true, false) => 'x',
        (false, false) => '-',
    });

    // Group
    s.push(if perms & 0o040 != 0 { 'r' } else { '-' });
    s.push(if perms & 0o020 != 0 { 'w' } else { '-' });
    s.push(match (perms & 0o010 != 0, setgid) {
        (true, true) => 's',
        (false, true) => 'S',
        (true, false) => 'x',
        (false, false) => '-',
    });

    // Other
    s.push(if perms & 0o004 != 0 { 'r' } else { '-' });
    s.push(if perms & 0o002 != 0 { 'w' } else { '-' });
    s.push(match (perms & 0o001 != 0, sticky) {
        (true, true) => 't',
        (false, true) => 'T',
        (true, false) => 'x',
        (false, false) => '-',
    });

    s
}

/// List directory contents on the remote server.
/// Filters out "." and ".." entries.
/// For symlinks, resolves the target type via stat() (which follows symlinks).
pub async fn list_dir(sftp: &SftpSession, path: &str) -> Result<Vec<FileEntry>, AppError> {
    let read_dir = sftp
        .read_dir(path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to list directory '{path}': {e}")))?;

    let mut entries: Vec<FileEntry> = read_dir
        .filter(|entry| {
            let name = entry.file_name();
            name != "." && name != ".."
        })
        .map(|entry| dir_entry_to_file_entry(&entry, path))
        .collect();

    // Resolve symlink targets: stat() follows symlinks and returns the
    // target's attributes, so we can determine if it points to a directory.
    for entry in &mut entries {
        if entry.file_type == FileType::Symlink {
            match sftp.metadata(&entry.path).await {
                Ok(target_attrs) => {
                    if target_attrs.is_dir() {
                        entry.link_target = Some("directory".to_string());
                    } else {
                        entry.link_target = Some("file".to_string());
                    }
                }
                Err(_) => {
                    // stat() failed — broken symlink (dangling target)
                    entry.link_target = Some("broken".to_string());
                }
            }
        }
    }

    Ok(entries)
}

/// Get file/directory metadata (stat).
pub async fn stat(sftp: &SftpSession, path: &str) -> Result<FileEntry, AppError> {
    let metadata = sftp
        .metadata(path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to stat '{path}': {e}")))?;

    // Extract filename from path
    let name = path.rsplit('/').next().unwrap_or(path).to_string();

    Ok(attrs_to_file_entry(name, path.to_string(), &metadata))
}

/// Create a directory on the remote server.
pub async fn mkdir(sftp: &SftpSession, path: &str) -> Result<(), AppError> {
    sftp.create_dir(path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to create directory '{path}': {e}")))
}

/// Remove a file on the remote server.
pub async fn remove_file(sftp: &SftpSession, path: &str) -> Result<(), AppError> {
    sftp.remove_file(path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to remove file '{path}': {e}")))
}

/// Remove a directory on the remote server (must be empty).
pub async fn remove_dir(sftp: &SftpSession, path: &str) -> Result<(), AppError> {
    sftp.remove_dir(path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to remove directory '{path}': {e}")))
}

/// Recursively remove a directory and all its contents.
pub async fn remove_dir_recursive(sftp: &SftpSession, path: &str) -> Result<(), AppError> {
    // List all entries
    let entries = list_dir(sftp, path).await?;

    // Delete contents first (leaf-first)
    for entry in &entries {
        match entry.file_type {
            FileType::Directory => {
                // Recurse into subdirectory
                Box::pin(remove_dir_recursive(sftp, &entry.path)).await?;
            }
            _ => {
                // Remove file/symlink/other
                remove_file(sftp, &entry.path).await?;
            }
        }
    }

    // Now remove the empty directory
    remove_dir(sftp, path).await
}

/// Delete a file or directory. If recursive is true and the path is a directory,
/// delete it and all contents recursively.
pub async fn delete(sftp: &SftpSession, path: &str, recursive: bool) -> Result<(), AppError> {
    let metadata = sftp
        .metadata(path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to stat '{path}' for delete: {e}")))?;

    if metadata.is_dir() {
        if recursive {
            remove_dir_recursive(sftp, path).await
        } else {
            remove_dir(sftp, path).await
        }
    } else {
        remove_file(sftp, path).await
    }
}

/// Rename a file or directory.
pub async fn rename(sftp: &SftpSession, from: &str, to: &str) -> Result<(), AppError> {
    sftp.rename(from, to)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to rename '{from}' to '{to}': {e}")))
}

// ─── Read File (for file viewer) ────────────────────────

/// Maximum file size allowed for preview (15 MB).
const MAX_PREVIEW_SIZE: u64 = 15_728_640;

/// Maximum number of lines returned to the frontend.
const MAX_PREVIEW_LINES: usize = 50_000;

/// Size of the sample checked for null bytes (binary detection).
const BINARY_CHECK_SIZE: usize = 8 * 1024;

/// Read a remote file for in-app preview.
///
/// - Stats the file first; rejects files larger than `max_size`
/// - Reads in 64KB chunks (same as transfers) into a memory buffer
/// - Checks the first 8KB for null bytes to reject binary files
/// - Decodes as UTF-8; falls back to Latin-1 (lossy) if invalid
/// - If `max_lines` is provided, stops after that many lines (fast initial preview)
/// - Otherwise caps output at 50,000 lines
pub async fn read_file(
    sftp: &SftpSession,
    remote_path: &str,
    max_size: Option<u64>,
    max_lines: Option<usize>,
) -> Result<FileContent, AppError> {
    let limit = max_size.unwrap_or(MAX_PREVIEW_SIZE);
    let line_limit = max_lines.unwrap_or(MAX_PREVIEW_LINES);

    // 1. Stat the file to check size before reading
    let metadata = sftp
        .metadata(remote_path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to stat '{remote_path}': {e}")))?;

    let file_size = metadata.size.unwrap_or(0);
    if file_size > limit {
        return Err(AppError::Sftp(format!(
            "File too large ({file_size} bytes, limit {limit} bytes)"
        )));
    }

    // 2. Open file for reading
    let mut file = sftp
        .open_with_flags(remote_path, OpenFlags::READ)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to open '{remote_path}' for reading: {e}")))?;

    // 3. Read in 64KB chunks, decoding lines incrementally so we can
    //    stop early when max_lines is reached (avoids reading entire 10MB file
    //    just to show the first 1000 lines).
    let mut buffer = Vec::with_capacity((file_size as usize).min(512 * 1024));
    let mut chunk = vec![0u8; TRANSFER_CHUNK_SIZE];
    let mut line_count: usize = 0;
    let mut hit_line_limit = false;

    loop {
        let n = file
            .read(&mut chunk)
            .await
            .map_err(|e| AppError::Sftp(format!("Failed to read '{remote_path}': {e}")))?;
        if n == 0 {
            break;
        }

        // Count newlines in this chunk to check line limit early
        let newlines_in_chunk = chunk[..n].iter().filter(|&&b| b == b'\n').count();
        line_count += newlines_in_chunk;

        buffer.extend_from_slice(&chunk[..n]);

        // If we've accumulated enough lines, stop reading more data from the
        // network. We'll trim to the exact limit after decoding.
        if line_count >= line_limit {
            hit_line_limit = true;
            break;
        }
    }

    // 4. Binary detection — check first 8KB for null bytes
    let check_len = buffer.len().min(BINARY_CHECK_SIZE);
    if buffer[..check_len].contains(&0) {
        return Err(AppError::Sftp(
            "Binary file cannot be previewed".to_string(),
        ));
    }

    // 5. Decode: try UTF-8, fallback to Latin-1
    let (text, encoding) = match std::str::from_utf8(&buffer) {
        Ok(s) => (s.to_string(), "utf-8".to_string()),
        Err(_) => {
            // Latin-1: each byte maps directly to the same Unicode code point
            let decoded: String = buffer.iter().map(|&b| b as char).collect();
            (decoded, "latin-1".to_string())
        }
    };

    // 6. Cap at line_limit
    let all_lines: Vec<&str> = text.lines().collect();
    let total_lines = all_lines.len();
    let truncated = hit_line_limit || total_lines > line_limit;

    let content = if total_lines > line_limit {
        all_lines[..line_limit].join("\n")
    } else {
        text
    };

    // Extract file name from path
    let file_name = remote_path
        .rsplit('/')
        .next()
        .unwrap_or(remote_path)
        .to_string();

    Ok(FileContent {
        content,
        file_name,
        file_size,
        encoding,
        truncated,
        total_lines,
    })
}

// ─── Write File (for in-app editor) ─────────────────────

/// Write `content` to a remote file, creating or truncating it.
///
/// Opens the file with WRITE | CREATE | TRUNCATE flags, as before. Wait for
/// CLOSE so shutdown cannot abandon the server's handle. Writes the entire
/// content in one go — the editor enforces the 15 MB cap on load, so
/// round-tripped content is always within that bound.
pub async fn write_file(
    sftp: &SftpSession,
    remote_path: &str,
    content: &str,
) -> Result<(), AppError> {
    let mut file = sftp
        .open_with_flags(
            remote_path,
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        )
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to open '{remote_path}' for writing: {e}")))?;

    let result = async {
        file.write_all(content.as_bytes())
            .await
            .map_err(|e| AppError::Sftp(format!("Failed to write '{remote_path}': {e}")))?;
        file.flush()
            .await
            .map_err(|e| AppError::Sftp(format!("Failed to flush '{remote_path}': {e}")))
    }
    .await;
    // Keep the editor's result based on WRITE/flush, but do not merely queue
    // a best-effort CLOSE in Drop while the application is leaving.
    let _ = file.shutdown().await;
    result
}

// ─── Recursive File Search (BFS) ────────────────────────

/// Search for files/directories by name using breadth-first traversal.
///
/// - Starts from `base_path` and recurses into subdirectories
/// - Matches filenames containing `query` (case-insensitive)
/// - Stops at `max_depth` levels and `max_results` matches
/// - Silently skips directories that fail to list (permission denied, etc.)
pub async fn search_files(
    sftp: &SftpSession,
    base_path: &str,
    query: &str,
    max_depth: u32,
    max_results: u32,
) -> Result<Vec<SearchResult>, AppError> {
    let query_lower = query.to_lowercase();
    let mut results = Vec::new();

    // BFS queue: (directory_path, current_depth)
    let mut queue: std::collections::VecDeque<(String, u32)> = std::collections::VecDeque::new();
    queue.push_back((base_path.to_string(), 0));

    while let Some((dir_path, depth)) = queue.pop_front() {
        if results.len() >= max_results as usize {
            break;
        }

        // List directory contents — skip on error (permission denied, etc.)
        let entries = match list_dir(sftp, &dir_path).await {
            Ok(e) => e,
            Err(_) => continue,
        };

        for entry in &entries {
            if results.len() >= max_results as usize {
                break;
            }

            // Check if filename matches query
            if entry.name.to_lowercase().contains(&query_lower) {
                let relative = entry
                    .path
                    .strip_prefix(base_path)
                    .unwrap_or(&entry.path)
                    .trim_start_matches('/')
                    .to_string();

                let file_type_str = match entry.file_type {
                    FileType::Directory => "directory",
                    _ => "file",
                };

                results.push(SearchResult {
                    path: entry.path.clone(),
                    file_name: entry.name.clone(),
                    file_type: file_type_str.to_string(),
                    size: entry.size,
                    relative_path: relative,
                });
            }

            // Enqueue subdirectories for further traversal
            if entry.file_type == FileType::Directory && depth < max_depth {
                queue.push_back((entry.path.clone(), depth + 1));
            }
        }
    }

    Ok(results)
}

// ─── File Transfers ────────────────────────────────────

const EXCLUSIVE_WRITE: OpenFlags = OpenFlags::CREATE
    .union(OpenFlags::EXCLUDE)
    .union(OpenFlags::WRITE);

const UPLOAD_FLAGS: OpenFlags = OpenFlags::CREATE
    .union(OpenFlags::TRUNCATE)
    .union(OpenFlags::WRITE);

enum TransferFile<'a> {
    Sequential(Box<SftpFile>),
    Pipeline(&'a BulkSession, russh_sftp::protocol::SftpHandle),
}

fn check_transfer_cancelled(cancel: &CancellationToken) -> Result<(), AppError> {
    if cancel.is_cancelled() {
        Err(AppError::TransferCancelled)
    } else {
        Ok(())
    }
}

impl<'a> TransferFile<'a> {
    async fn open(
        sftp: &SftpSession,
        bulk: Option<&'a BulkSession>,
        path: &str,
        flags: OpenFlags,
        cancel: &CancellationToken,
    ) -> Result<Self, AppError> {
        Self::open_with_attrs(sftp, bulk, path, flags, FileAttributes::empty(), cancel).await
    }

    async fn open_with_attrs(
        sftp: &SftpSession,
        bulk: Option<&'a BulkSession>,
        path: &str,
        flags: OpenFlags,
        attrs: FileAttributes,
        cancel: &CancellationToken,
    ) -> Result<Self, AppError> {
        check_transfer_cancelled(cancel)?;
        // Once OPEN has been sent, collect its reply even on cancellation:
        // if the server created a handle, the caller must still close it.
        match bulk {
            Some(session) => session
                .open_with_attrs(path, flags, attrs)
                .await
                .map(|handle| Self::Pipeline(session, handle)),
            None => sftp
                .open_with_flags_and_attributes(path, flags, attrs)
                .await
                .map(|file| Self::Sequential(Box::new(file))),
        }
        .map_err(|e| AppError::Sftp(format!("Failed to open remote file '{path}': {e}")))
    }

    async fn download(
        &mut self,
        local: &mut tokio::fs::File,
        size_hint: Option<u64>,
        progress: &Progress<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), AppError> {
        match self {
            Self::Pipeline(session, handle) => {
                session
                    .download(handle, local, size_hint, cancel, |n| progress.add(n))
                    .await
            }
            Self::Sequential(remote) => {
                let mut buf = vec![0; TRANSFER_CHUNK_SIZE];
                loop {
                    let n = cancellable(cancel, async {
                        remote.read(&mut buf).await.map_err(|e| {
                            AppError::Sftp(format!("Failed to read from remote file: {e}"))
                        })
                    })
                    .await?;
                    if n == 0 {
                        return Ok(());
                    }
                    local.write_all(&buf[..n]).await.map_err(AppError::Io)?;
                    progress.add(n as u64);
                }
            }
        }
    }

    async fn upload(
        &mut self,
        mut local: tokio::fs::File,
        progress: &Progress<'_>,
        cancel: &CancellationToken,
    ) -> Result<u64, AppError> {
        match self {
            Self::Pipeline(session, handle) => {
                session
                    .upload(handle, local, cancel, |n| progress.add(n))
                    .await
            }
            Self::Sequential(remote) => {
                let mut buf = vec![0; TRANSFER_CHUNK_SIZE];
                let mut confirmed = 0;
                let mut queued = 0;
                loop {
                    let n = cancellable(cancel, async {
                        local.read(&mut buf).await.map_err(AppError::Io)
                    })
                    .await?;
                    if n == 0 || queued >= SEQUENTIAL_WRITE_BATCH {
                        remote.flush().await.map_err(|error| {
                            AppError::Sftp(format!("Failed to write to remote file: {error}"))
                        })?;
                        if queued != 0 {
                            confirmed += queued as u64;
                            progress.add(queued as u64);
                            queued = 0;
                        }
                        if n == 0 {
                            return Ok(confirmed);
                        }
                    }
                    let mut chunk = &buf[..n];
                    while !chunk.is_empty() {
                        check_transfer_cancelled(cancel)?;
                        // russh-sftp may return once it queues the WRITE, not
                        // when the server replies. Credit bytes only at flush.
                        let written = remote.write(chunk).await.map_err(|e| {
                            AppError::Sftp(format!("Failed to write to remote file: {e}"))
                        })?;
                        if written == 0 {
                            return Err(AppError::Io(io::ErrorKind::WriteZero.into()));
                        }
                        queued += written;
                        chunk = &chunk[written..];
                    }
                }
            }
        }
    }

    async fn stamp(&mut self, writes_confirmed: bool) -> Option<overwrite::FileStamp> {
        // Snapshot the handle, not its possibly reassigned pathname. This is
        // deliberately before CLOSE; LSTAT will verify the pathname after it.
        let attrs = match self {
            Self::Sequential(remote) => {
                // If the upload failed or was cancelled, some queued writes may
                // still have replies pending. Never stamp a stage we could not
                // drain, not even for cleanup.
                if !writes_confirmed {
                    remote.flush().await.ok()?;
                }
                remote.metadata().await
            }
            Self::Pipeline(session, handle) => session.fstat(handle).await,
        };
        overwrite::FileStamp::from_attrs(&attrs.ok()?)
    }

    async fn finish_after(
        self,
        result: Result<(), AppError>,
        writing: bool,
        cancel: &CancellationToken,
    ) -> Result<(), AppError> {
        let sync = writing && result.is_ok() && !cancel.is_cancelled();
        // Never race CLOSE against cancellation. Once CLOSE is sent, its
        // response determines whether we can acknowledge cancellation.
        let closed = match self {
            Self::Pipeline(session, handle) => session
                .finish(handle, sync)
                .await
                .map_err(|e| AppError::Sftp(format!("Failed to finish remote file: {e}"))),
            Self::Sequential(mut remote) => remote
                .shutdown()
                .await
                .map_err(|e| AppError::Sftp(format!("Failed to close remote file: {e}"))),
        };
        match result {
            Ok(()) => {
                closed?;
                check_transfer_cancelled(cancel)
            }
            Err(AppError::TransferCancelled) => closed.and(Err(AppError::TransferCancelled)),
            Err(error) => {
                if let Err(close_error) = closed {
                    tracing::debug!("SFTP cleanup also failed: {close_error}");
                }
                Err(error)
            }
        }
    }
}

async fn upload_open_file(
    mut remote: TransferFile<'_>,
    local: tokio::fs::File,
    progress: &Progress<'_>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let result = remote.upload(local, progress, cancel).await.map(drop);
    remote.finish_after(result, true, cancel).await
}

enum UploadPaths<'a> {
    Shared(&'a SftpSession),
    Raw(&'a RawSftpSession),
}

impl Files for UploadPaths<'_> {
    async fn rename(&self, from: &str, to: &str) -> Result<(), SftpError> {
        match self {
            Self::Shared(sftp) => Files::rename(*sftp, from, to).await,
            Self::Raw(sftp) => Files::rename(*sftp, from, to).await,
        }
    }

    async fn remove(&self, path: &str) -> Result<(), SftpError> {
        match self {
            Self::Shared(sftp) => Files::remove(*sftp, path).await,
            Self::Raw(sftp) => Files::remove(*sftp, path).await,
        }
    }

    async fn lstat(&self, path: &str) -> Result<FileAttributes, SftpError> {
        match self {
            Self::Shared(sftp) => Files::lstat(*sftp, path).await,
            Self::Raw(sftp) => Files::lstat(*sftp, path).await,
        }
    }
}

/// russh-sftp's high-level session hides VERSION and cannot send POSIX RENAME.
/// Probe lazily once per shared SFTP session, reusing the negotiated channel
/// for operations that need it. A completed failed probe is also cached.
#[derive(Default)]
pub(crate) struct UploadChannelCache(tokio::sync::OnceCell<Option<BulkSession>>);

struct UploadBackend<'a, Open> {
    cache: &'a UploadChannelCache,
    open: Open,
    exit_write: Option<&'a Write>,
}

impl<Open, Opened> UploadBackend<'_, Open>
where
    Open: Fn(CancellationToken) -> Opened,
    Opened: std::future::Future<Output = Result<Option<BulkSession>, AppError>>,
{
    async fn bulk(&self, cancel: &CancellationToken) -> Result<Option<&BulkSession>, AppError> {
        cancellable(cancel, async {
            self.cache
                .0
                .get_or_try_init(|| async {
                    match tokio::time::timeout(UPLOAD_PROBE_TIMEOUT, (self.open)(cancel.clone()))
                        .await
                    {
                        Ok(result) => result,
                        Err(_) => {
                            tracing::debug!("Upload SFTP capability probe timed out");
                            Ok(None)
                        }
                    }
                })
                .await
                .map(Option::as_ref)
        })
        .await
    }

    async fn upload(
        &self,
        sftp: &SftpSession,
        path: &str,
        local: tokio::fs::File,
        size: u64,
        progress: &Progress<'_>,
        cancel: &CancellationToken,
    ) -> Result<UploadOutcome, AppError> {
        check_transfer_cancelled(cancel)?;
        // Small new files never wait on the optional subsystem, even while
        // another upload is negotiating it. Still check again before publish.
        let absent =
            size <= TRANSFER_CHUNK_SIZE as u64 && upload_destination(sftp, path).await?.is_none();
        let bulk = if absent {
            None
        } else {
            self.bulk(cancel).await?
        };
        upload_to_destination(
            sftp,
            bulk,
            path,
            local,
            progress,
            cancel,
            absent,
            self.exit_write,
        )
        .await
    }
}

const RENAME_UNAVAILABLE: &str = "SFTP rename capabilities are unavailable; upload to a different name or reconnect to retry negotiation";

#[derive(Debug, PartialEq, Eq)]
enum UploadOutcome {
    Uploaded,
    RenameUnavailable,
}

impl UploadOutcome {
    fn into_result(self, path: &str) -> Result<(), AppError> {
        match self {
            Self::Uploaded => Ok(()),
            Self::RenameUnavailable => Err(AppError::Sftp(format!(
                "Cannot safely overwrite '{path}': {RENAME_UNAVAILABLE}"
            ))),
        }
    }
}

async fn upload_destination(
    paths: &impl Files,
    path: &str,
) -> Result<Option<FileAttributes>, AppError> {
    match paths.lstat(path).await {
        Ok(attrs) if attrs.file_type().is_file() => Ok(Some(attrs)),
        Ok(_) => Err(AppError::Sftp(format!(
            "Upload destination '{path}' is not a regular file"
        ))),
        Err(error) if is_no_such_file(&error) => Ok(None),
        Err(error) => Err(AppError::Sftp(format!(
            "Failed to inspect upload destination '{path}': {error}"
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
async fn upload_to_destination(
    sftp: &SftpSession,
    bulk: Option<&BulkSession>,
    remote_path: &str,
    local: tokio::fs::File,
    progress: &Progress<'_>,
    cancel: &CancellationToken,
    known_absent_on_shared: bool,
    exit_write: Option<&Write>,
) -> Result<UploadOutcome, AppError> {
    // Inspect and mutate names on the same subsystem that opened the stage.
    let paths = bulk.map_or(UploadPaths::Shared(sftp), |bulk| {
        UploadPaths::Raw(bulk.raw())
    });
    let destination = || upload_destination(&paths, remote_path);
    check_transfer_cancelled(cancel)?;
    let existed = !known_absent_on_shared && destination().await?.is_some();
    let rename = bulk.map(BulkSession::rename_capabilities);
    if existed && rename.is_none() {
        return Ok(UploadOutcome::RenameUnavailable);
    }
    let _slot = match bulk {
        Some(bulk) => Some(bulk.reserve_upload(cancel).await?),
        None => None,
    };
    let stage = overwrite::sibling(remote_path, "upload");
    let flags = EXCLUSIVE_WRITE;
    let attrs = FileAttributes {
        // Do not give a replacement wider access than the old inode.
        permissions: existed.then_some(0o600),
        ..FileAttributes::empty()
    };
    let mut remote =
        TransferFile::open_with_attrs(sftp, bulk, &stage, flags, attrs, cancel).await?;
    let written = remote.upload(local, progress, cancel).await;
    let stamp = remote.stamp(written.is_ok()).await;
    let mut keep_stage = false;
    let result = async {
        let bytes = written.as_ref().copied().unwrap_or_default();
        remote.finish_after(written.map(drop), true, cancel).await?;
        let original = destination().await?;
        check_transfer_cancelled(cancel)?;
        if original.is_some() && !existed {
            return Err(AppError::Sftp(format!(
                "Upload destination '{remote_path}' appeared during transfer"
            )));
        }
        let Some(stamp) = stamp.filter(|stamp| stamp.has_size(bytes)) else {
            keep_stage = true;
            return Err(AppError::Sftp(format!(
                "Could not verify the temporary file '{stage}' for upload to '{remote_path}'"
            )));
        };
        let atomic = rename.is_some_and(|rename| rename.posix);
        if original.is_none() || atomic {
            if !stamp.matches(&paths, &stage).await {
                keep_stage = true;
                return Err(AppError::Sftp(format!(
                    "Upload outcome uncertain for '{remote_path}': temporary file '{stage}' changed or could not be verified"
                )));
            }
            check_transfer_cancelled(cancel)?;
            let _publish = exit_write.map(Write::publish).transpose()?;
            if let Some(bulk) = bulk.filter(|_| atomic && original.is_some()) {
                return overwrite::posix_rename(bulk.raw(), &stage, remote_path)
                    .await
                    .map_err(|error| {
                        if overwrite::uncertain(&error) {
                            keep_stage = true;
                            AppError::Sftp(format!(
                                "Upload outcome uncertain for '{remote_path}': {error}"
                            ))
                        } else {
                            AppError::Sftp(format!(
                                "Failed to replace remote file '{remote_path}': {error}"
                            ))
                        }
                    });
            }
            return paths.rename(&stage, remote_path).await.map_err(|error| {
                AppError::Sftp(format!("Failed to rename '{stage}' to '{remote_path}': {error}"))
            });
        }
        let original = original
            .as_ref()
            .and_then(overwrite::FileStamp::from_attrs)
            .ok_or_else(|| {
                AppError::Sftp(format!(
                    "Could not verify the original file '{remote_path}' before replacement"
                ))
            })?;
        let rename = rename.expect("existing destination requires known rename capabilities");
        let _publish = exit_write.map(Write::publish).transpose()?;
        match overwrite::replace(&paths, &stage, stamp, remote_path, original, rename, || {
            check_transfer_cancelled(cancel)
        })
        .await
        {
            Ok(cleanup_failed) => {
                if cleanup_failed {
                    tracing::warn!("SFTP replacement published but backup cleanup failed");
                }
                Ok(())
            }
            Err(overwrite::SwapError::Stopped(error)) => Err(error),
            Err(overwrite::SwapError::Rejected(error)) => Err(AppError::Sftp(format!(
                "Failed to replace remote file '{remote_path}': {error}"
            ))),
            Err(overwrite::SwapError::Uncertain { backup }) => Err(AppError::Sftp(format!(
                "Upload outcome uncertain for '{remote_path}'; check the recovery backup '{backup}' before retrying"
            ))),
            Err(overwrite::SwapError::Changed { backup, entry }) => {
                keep_stage = true;
                Err(AppError::Sftp(format!(
                    "Upload outcome uncertain for '{remote_path}': {entry} changed or could not be verified; check the recovery backup '{backup}' before retrying"
                )))
            }
        }
    }
    .await;
    if result.is_err() && !keep_stage && overwrite::cleanup_stage(&paths, &stage, stamp).await {
        tracing::warn!("SFTP upload temporary-file cleanup failed");
    }
    result.map(|()| UploadOutcome::Uploaded)
}

async fn download_open_file(
    mut remote: TransferFile<'_>,
    local_path: &Path,
    size_hint: Option<u64>,
    progress: &Progress<'_>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let create = async {
        check_transfer_cancelled(cancel)?;
        tokio::fs::File::create(local_path)
            .await
            .map_err(AppError::Io)
    }
    .await;
    let mut local = match create {
        Ok(file) => file,
        Err(error) => return remote.finish_after(Err(error), false, cancel).await,
    };
    let copy = remote
        .download(&mut local, size_hint, progress, cancel)
        .await;
    let remove_partial = matches!(copy, Err(AppError::TransferCancelled | AppError::Sftp(_)));
    let flushed = local.flush().await.map_err(AppError::Io);
    drop(local);

    let result = remote.finish_after(copy.and(flushed), false, cancel).await;
    if remove_partial || matches!(result, Err(AppError::TransferCancelled)) {
        let _ = tokio::fs::remove_file(local_path).await;
    }
    result
}

/// Upload a local file with bounded buffering, progress, and cancellation.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn upload(
    sftp: &SftpSession,
    ssh: &SharedSshHandle,
    local_path: &Path,
    remote_path: &str,
    transfer_id: TransferId,
    on_progress: Channel<TransferEvent>,
    cancel_token: CancellationToken,
    exit_write: &Write,
) -> Result<TransferId, AppError> {
    let local = tokio::fs::File::open(local_path)
        .await
        .map_err(AppError::Io)?;
    let total_bytes = local.metadata().await.map_err(AppError::Io)?.len();
    let file_name = local_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();
    let _ = on_progress.send(TransferEvent::Started {
        transfer_id,
        file_name,
        total_bytes,
        direction: TransferDirection::Upload,
    });
    let progress = Progress::new(&on_progress, transfer_id, total_bytes);
    let result = async {
        let opening = ssh.sftp_opening(sftp).ok_or(AppError::NotConnected)?;
        let backend = UploadBackend {
            cache: &opening.upload,
            exit_write: Some(exit_write),
            open: |cancel| async move { BulkSession::try_open(ssh, &cancel).await },
        };
        backend
            .upload(
                sftp,
                remote_path,
                local,
                total_bytes,
                &progress,
                &cancel_token,
            )
            .await?
            .into_result(remote_path)
    }
    .await;
    progress.flush();
    finish_transfer(result, transfer_id, &on_progress)
}

/// Download a remote file with bounded buffering, progress, and cancellation.
#[allow(clippy::too_many_arguments)]
pub async fn download(
    sftp: &SftpSession,
    ssh: &SharedSshHandle,
    remote_path: &str,
    local_path: &Path,
    size_hint: Option<u64>,
    transfer_id: TransferId,
    on_progress: Channel<TransferEvent>,
    cancel_token: CancellationToken,
) -> Result<TransferId, AppError> {
    let total_bytes = size_hint.unwrap_or(0);
    let file_name = remote_path
        .rsplit('/')
        .next()
        .unwrap_or("unknown")
        .to_string();
    let _ = on_progress.send(TransferEvent::Started {
        transfer_id,
        file_name,
        total_bytes,
        direction: TransferDirection::Download,
    });
    let progress = Progress::new(&on_progress, transfer_id, total_bytes);
    let result = async {
        let bulk = if size_hint.is_none_or(|size| size > TRANSFER_CHUNK_SIZE as u64) {
            BulkSession::try_open(ssh, &cancel_token).await?
        } else {
            None
        };
        let remote = TransferFile::open(
            sftp,
            bulk.as_ref(),
            remote_path,
            OpenFlags::READ,
            &cancel_token,
        )
        .await?;
        download_open_file(remote, local_path, size_hint, &progress, &cancel_token).await
    }
    .await;
    progress.flush();
    finish_transfer(result, transfer_id, &on_progress)
}

// ─── Simple Download (for open-external) ────────────────

/// Download a remote file to a local path without progress reporting.
///
/// Used internally where progress UI is not needed.
/// Reads in 64KB chunks, never buffers entire file in memory.
pub async fn download_to_path(
    sftp: &SftpSession,
    remote_path: &str,
    local_path: &Path,
) -> Result<(), AppError> {
    // Open remote file for reading
    let mut remote_file = sftp
        .open(remote_path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to open remote file '{remote_path}': {e}")))?;

    // Create local file (create or truncate)
    let mut local_file = tokio::fs::File::create(local_path)
        .await
        .map_err(AppError::Io)?;

    let mut buf = vec![0u8; TRANSFER_CHUNK_SIZE];

    loop {
        let n = remote_file.read(&mut buf).await.map_err(|e| {
            AppError::Sftp(format!("Failed to read remote file '{remote_path}': {e}"))
        })?;
        if n == 0 {
            break;
        }
        local_file
            .write_all(&buf[..n])
            .await
            .map_err(AppError::Io)?;
    }

    local_file.flush().await.map_err(AppError::Io)?;

    Ok(())
}

// ─── Download with Progress (for open-external, save-and-reveal) ────

/// Download a remote file to a local path with progress reporting via Channel.
///
/// Used by `sftp_open_external` and `sftp_save_and_reveal` for downloads
/// where the frontend needs to display a progress bar. Unlike the full
/// `download()` function, this does NOT support cancellation or register
/// in the transfer store — it's a fire-and-forget download with UI feedback.
///
/// Sends Started, Progress, and Completed/Failed events through the channel.
/// Reads in 64KB chunks, never buffers entire file in memory.
pub async fn download_to_path_with_progress(
    sftp: &SftpSession,
    remote_path: &str,
    local_path: &Path,
    file_name: &str,
    on_progress: &Channel<TransferEvent>,
) -> Result<(), AppError> {
    // Get remote file size for progress reporting
    let remote_metadata = sftp
        .metadata(remote_path)
        .await
        .map_err(|e| AppError::Sftp(format!("Failed to stat remote file '{remote_path}': {e}")))?;
    let total_bytes = remote_metadata.size.unwrap_or(0);

    // Use a sentinel transfer ID (not tracked in transfer store)
    let transfer_id = uuid::Uuid::new_v4();

    // Send Started event
    let _ = on_progress.send(TransferEvent::Started {
        transfer_id,
        file_name: file_name.to_string(),
        total_bytes,
        direction: TransferDirection::Download,
    });

    // Open remote file for reading
    let mut remote_file = sftp.open(remote_path).await.map_err(|e| {
        let error_msg = format!("Failed to open remote file '{remote_path}': {e}");
        let _ = on_progress.send(TransferEvent::Failed {
            transfer_id,
            error: error_msg.clone(),
        });
        AppError::Sftp(error_msg)
    })?;

    // Create local file (create or truncate)
    let mut local_file = tokio::fs::File::create(local_path).await.map_err(|e| {
        let _ = on_progress.send(TransferEvent::Failed {
            transfer_id,
            error: format!("Failed to create local file: {e}"),
        });
        AppError::Io(e)
    })?;

    let progress = Progress::new(on_progress, transfer_id, total_bytes);
    let mut buf = vec![0u8; TRANSFER_CHUNK_SIZE];

    loop {
        let n = remote_file.read(&mut buf).await.map_err(|e| {
            progress.flush();
            let error_msg = format!("Failed to read remote file '{remote_path}': {e}");
            let _ = on_progress.send(TransferEvent::Failed {
                transfer_id,
                error: error_msg.clone(),
            });
            AppError::Sftp(error_msg)
        })?;
        if n == 0 {
            break;
        }
        local_file.write_all(&buf[..n]).await.map_err(|e| {
            progress.flush();
            let _ = on_progress.send(TransferEvent::Failed {
                transfer_id,
                error: format!("Failed to write local file: {e}"),
            });
            AppError::Io(e)
        })?;

        progress.add(n as u64);
    }

    progress.flush();
    local_file.flush().await.map_err(AppError::Io)?;

    // Send Completed event
    let _ = on_progress.send(TransferEvent::Completed { transfer_id });

    Ok(())
}

// ─── Recursive Folder Download ──────────────────────────

/// Returns true iff `name` is a safe single local path component — i.e. it
/// cannot be used to escape the download root. Rejects empty, "." / "..",
/// names containing '/' or '\\', absolute paths, and OS path prefixes.
/// `entry.name` comes from the (untrusted) remote server, so every name
/// must pass this before being joined onto a local path.
fn is_safe_component(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    if name.contains('/') || name.contains('\\') {
        return false;
    }
    // Must be exactly one normal path component equal to the original name
    // (rejects absolute paths, Windows drive prefixes, etc.).
    let mut comps = std::path::Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(c)), None) => c.to_str() == Some(name),
        _ => false,
    }
}

/// A server-derived snapshot. All destination entries are relative to the root.
pub(crate) struct DownloadPlan {
    dirs: Vec<PathBuf>,
    files: Vec<(String, PathBuf, u64)>,
    total_bytes: u64,
}

impl DownloadPlan {
    pub(crate) fn approximate_size(&self) -> usize {
        self.dirs.capacity() * std::mem::size_of::<PathBuf>()
            + self.files.capacity() * std::mem::size_of::<(String, PathBuf, u64)>()
            + self.dirs.iter().map(PathBuf::capacity).sum::<usize>()
            + self
                .files
                .iter()
                .map(|(remote, local, _)| remote.capacity() + local.capacity())
                .sum::<usize>()
    }
}

/// Collect regular entries, with directories ordered parent before child.
async fn walk_remote_dir(sftp: &SftpSession, remote_root: &str) -> Result<DownloadPlan, AppError> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut total_bytes = 0;
    let mut stack = vec![(remote_root.to_string(), PathBuf::new())];

    while let Some((rdir, ldir)) = stack.pop() {
        dirs.push(ldir.clone());
        let entries = list_dir(sftp, &rdir).await?;
        for entry in entries {
            // Silently skip "." and ".." — normally filtered by list_dir, but
            // guard here as well for defense-in-depth.
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            // Reject any name that cannot be safely used as a local path component.
            // A malicious SFTP server could supply names like "../../../.ssh/authorized_keys"
            // or "/etc/cron.d/evil" to escape the chosen download directory.
            if !is_safe_component(&entry.name) {
                tracing::warn!("Skipping unsafe entry name from server: {:?}", entry.name);
                continue;
            }
            let local_child = ldir.join(&entry.name);
            match entry.file_type {
                FileType::Directory => {
                    stack.push((entry.path.clone(), local_child));
                }
                FileType::File => {
                    total_bytes += entry.size;
                    files.push((entry.path.clone(), local_child, entry.size));
                }
                FileType::Symlink | FileType::Other => {
                    tracing::warn!(
                        "Skipping non-regular entry during folder download: {}",
                        entry.path
                    );
                }
            }
        }
    }

    Ok(DownloadPlan {
        dirs,
        files,
        total_bytes,
    })
}

pub(crate) async fn prepare_download_root(path: &Path) -> io::Result<PathBuf> {
    let path = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    tokio::fs::create_dir_all(path).await?;
    // Only the user-selected root may follow a link. The downloaded paths
    // are relative to this resolved root, not to the original alias.
    tokio::fs::canonicalize(path).await
}

fn symlink_download_error(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("Refusing to follow local symlink '{}'", path.display()),
    )
}

fn reject_download_link(path: &Path, metadata: &std::fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        // Includes NTFS junctions and mount points, not just symbolic links.
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(symlink_download_error(path));
        }
    }
    if metadata.is_symlink() {
        return Err(symlink_download_error(path));
    }
    Ok(())
}

async fn download_entry_metadata(path: &Path) -> io::Result<Option<std::fs::Metadata>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) => {
            reject_download_link(path, &metadata)?;
            Ok(Some(metadata))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

async fn download_directory(root: &Path, relative: &Path, create: bool) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid download path",
            ));
        };
        path.push(name);
        if create {
            // Create one component at a time so no unchecked ancestor is followed.
            match tokio::fs::create_dir(&path).await {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        let metadata = tokio::fs::symlink_metadata(&path).await?;
        reject_download_link(&path, &metadata)?;
        if !metadata.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("Not a directory: '{}'", path.display()),
            ));
        }
    }
    Ok(path)
}

pub(crate) async fn create_download_dir(root: &Path, relative: &Path) -> io::Result<()> {
    download_directory(root, relative, true).await.map(|_| ())
}

async fn download_file_path(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let (Some(parent), Some(name)) = (relative.parent(), relative.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid download file path",
        ));
    };
    let mut path = download_directory(root, parent, false).await?;
    path.push(name);
    Ok(path)
}

pub(crate) async fn download_file_exists(root: &Path, relative: &Path) -> io::Result<bool> {
    let path = download_file_path(root, relative).await?;
    Ok(download_entry_metadata(&path).await?.is_some())
}

pub(crate) async fn open_download_file(
    root: &Path,
    relative: &Path,
) -> io::Result<tokio::fs::File> {
    let path = download_file_path(root, relative).await?;
    download_entry_metadata(&path).await?;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(not(windows))]
    options.truncate(true);

    let file = tokio::fs::OpenOptions::from(options).open(&path).await;
    #[cfg(unix)]
    let file = file.map_err(|error| {
        if error.raw_os_error() == Some(libc::ELOOP) {
            symlink_download_error(&path)
        } else {
            error
        }
    });
    let file = file?;
    #[cfg(windows)]
    {
        // Win32 opens the reparse point itself; verify the handle before truncating.
        reject_download_link(&path, &file.metadata().await?)?;
        file.set_len(0).await?;
    }
    Ok(file)
}

async fn flush_download_file(
    file: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> Result<(), AppError> {
    file.flush().await.map_err(AppError::Io)
}

fn download_io_error(operation: &str, path: &Path, error: io::Error) -> AppError {
    AppError::Io(io::Error::new(
        error.kind(),
        format!("Failed to {operation} '{}': {error}", path.display()),
    ))
}

pub(crate) fn report_download_failure(
    error: &AppError,
    transfer_id: TransferId,
    on_progress: &Channel<TransferEvent>,
) {
    let _ = on_progress.send(TransferEvent::Failed {
        transfer_id,
        error: error.to_string(),
    });
}

fn finish_transfer(
    result: Result<(), AppError>,
    transfer_id: TransferId,
    on_progress: &Channel<TransferEvent>,
) -> Result<TransferId, AppError> {
    result.inspect_err(|error| report_download_failure(error, transfer_id, on_progress))?;
    let _ = on_progress.send(TransferEvent::Completed { transfer_id });
    Ok(transfer_id)
}

/// Recursively download a remote directory tree to a local path.
///
/// Reports aggregate progress and exactly one terminal event. The chosen root
/// may be a symlink; symlink directories and files below it are rejected.
/// Partial files are left on disk on failure or cancellation.
///
/// `Overwrite` (the default) truncates an existing file. `Skip` leaves an
/// existing file untouched and counts its size toward aggregate progress.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_dir(
    sftp: &SftpSession,
    ssh: &SharedSshHandle,
    remote_path: &str,
    local_path: &Path,
    transfer_id: TransferId,
    on_progress: Channel<TransferEvent>,
    cancel_token: CancellationToken,
    conflict_policy: ConflictPolicy,
    prepared: Option<DownloadPlan>,
) -> Result<TransferId, AppError> {
    let result = async {
        let plan = match prepared {
            Some(plan) => plan,
            None => cancellable(&cancel_token, walk_remote_dir(sftp, remote_path)).await?,
        };
        let folder_name = remote_path
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or("folder")
            .to_string();
        let _ = on_progress.send(TransferEvent::Started {
            transfer_id,
            file_name: folder_name,
            total_bytes: plan.total_bytes,
            direction: TransferDirection::Download,
        });
        let progress = Progress::new(&on_progress, transfer_id, plan.total_bytes);
        let result = async {
            let (new_root, root) = cancellable(&cancel_token, async {
                let new_root = tokio::fs::symlink_metadata(local_path)
                    .await
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
                let root = prepare_download_root(local_path)
                    .await
                    .map_err(|e| download_io_error("prepare local directory", local_path, e))?;
                for dir in &plan.dirs {
                    create_download_dir(&root, dir).await.map_err(|e| {
                        download_io_error("create local directory", &root.join(dir), e)
                    })?;
                }
                Ok((new_root, root))
            })
            .await?;
            let bulk = if plan.files.is_empty() {
                None
            } else {
                BulkSession::try_open(ssh, &cancel_token).await?
            };
            let parallel = (new_root || conflict_policy == ConflictPolicy::Skip)
                && distinct_parallel_paths(
                    plan.files
                        .iter()
                        .map(|(_, path, _)| path.to_str().unwrap_or("")),
                );
            let concurrency = folder_concurrency(bulk.as_ref(), parallel);
            let (root, bulk, progress) = (&root, bulk.as_ref(), &progress);
            run_folder_files(
                plan.files,
                concurrency,
                &cancel_token,
                move |(remote_path, relative, size), stop| async move {
                    if conflict_policy == ConflictPolicy::Skip
                        && download_file_exists(root, &relative).await.map_err(|e| {
                            download_io_error("check local file", &root.join(&relative), e)
                        })?
                    {
                        progress.add(size);
                        return Ok(());
                    }

                    let mut remote =
                        TransferFile::open(sftp, bulk, &remote_path, OpenFlags::READ, &stop)
                            .await?;
                    let copy = async {
                        check_transfer_cancelled(&stop)?;
                        let mut local = open_download_file(root, &relative).await.map_err(|e| {
                            download_io_error("create local file", &root.join(&relative), e)
                        })?;
                        let result = remote
                            .download(&mut local, Some(size), progress, &stop)
                            .await;
                        result.and(flush_download_file(&mut local).await)
                    }
                    .await;
                    remote.finish_after(copy, false, &stop).await
                },
            )
            .await
        }
        .await;
        progress.flush();
        result
    }
    .await;
    finish_transfer(result, transfer_id, &on_progress)
}

async fn run_folder_files<I, F, Work>(
    files: I,
    concurrency: usize,
    cancel: &CancellationToken,
    mut run: F,
) -> Result<(), AppError>
where
    I: IntoIterator,
    F: FnMut(I::Item, CancellationToken) -> Work,
    Work: std::future::Future<Output = Result<(), AppError>>,
{
    let stop = cancel.child_token();
    let mut files = files.into_iter();
    let mut pending = FuturesUnordered::new();
    let mut failure = None;
    loop {
        while !stop.is_cancelled() && pending.len() < concurrency {
            let Some(file) = files.next() else { break };
            pending.push(run(file, stop.clone()));
        }
        match pending.next().await {
            None => return failure.map_or_else(|| check_transfer_cancelled(cancel), Err),
            Some(Ok(())) => {}
            Some(Err(error)) => {
                // Do not drop sibling jobs: propagate a cooperative stop and
                // wait for their in-flight requests and CLOSE acknowledgments.
                stop.cancel();
                if failure.is_none() || matches!(failure, Some(AppError::TransferCancelled)) {
                    failure = Some(error);
                } else if !matches!(error, AppError::TransferCancelled) {
                    tracing::debug!("Sibling SFTP transfer failed during cleanup: {error}");
                }
            }
        }
    }
}

fn folder_concurrency(bulk: Option<&BulkSession>, parallel: bool) -> usize {
    if parallel {
        bulk.map_or(1, BulkSession::parallel_files)
    } else {
        1
    }
}

// Pre-existing hard link aliases must not be overwritten concurrently. Even
// when only creating new files, reject ambiguous names on case-insensitive volumes.
fn distinct_parallel_paths<'a>(paths: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    for path in paths {
        if path.is_empty()
            || !path.is_ascii()
            || path
                .split(&['/', '\\'][..])
                .any(|name| name.ends_with(['.', ' ']))
            || !seen.insert(path.to_ascii_lowercase())
        {
            return false;
        }
    }
    true
}

// ─── Recursive Folder Upload ────────────────────────────

/// Join a remote directory path with a single child component, collapsing the
/// duplicate separator when the parent already ends with '/' (e.g. the root "/").
fn remote_join(parent: &str, name: &str) -> String {
    if parent.ends_with('/') {
        format!("{parent}{name}")
    } else {
        format!("{parent}/{name}")
    }
}

/// Whether a file must be left untouched at the destination.
///
/// `Skip` only applies when something already exists at the destination path;
/// `Overwrite` always transfers.
fn should_skip_existing(policy: ConflictPolicy, destination_exists: bool) -> bool {
    policy == ConflictPolicy::Skip && destination_exists
}

/// Create a remote directory, treating "already exists" as success.
///
/// Mirrors `create_dir_all` on the download side, which succeeds when the local
/// directory is already present. SFTP servers report an existing path with
/// several different status codes, so existence is confirmed with a stat instead
/// of matching on the failure itself.
async fn ensure_remote_dir(sftp: &SftpSession, path: &str) -> Result<bool, AppError> {
    let create_err = match sftp.create_dir(path).await {
        Ok(()) => return Ok(true),
        Err(e) => e,
    };

    match remote_exists(sftp, path).await {
        Ok(Some(entry)) if entry.file_type == FileType::Directory => Ok(false),
        _ => Err(AppError::Sftp(format!(
            "Failed to create remote directory '{path}': {create_err}"
        ))),
    }
}

/// Walk a local directory tree and collect every dir/file pair to mirror remotely.
///
/// Returns `(dirs, files, total_bytes)` where:
/// - `dirs` is parent-before-child ordered, so sequential mkdir calls work
/// - `files` lists `(local_path, remote_path, size)` for every regular file
/// - `total_bytes` is the sum of file sizes — used as the aggregate progress denominator
///
/// Symlinks and other non-regular entries are skipped to avoid loops and ambiguity,
/// as on the download side. Names that are not valid UTF-8 or that cannot be used as
/// a single remote path component are skipped with a warning.
async fn walk_local_dir(
    local_root: &Path,
    remote_root: &str,
) -> Result<(Vec<String>, Vec<(std::path::PathBuf, String, u64)>, u64), AppError> {
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<(std::path::PathBuf, String, u64)> = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut stack: Vec<(std::path::PathBuf, String)> =
        vec![(local_root.to_path_buf(), remote_root.to_string())];

    while let Some((ldir, rdir)) = stack.pop() {
        dirs.push(rdir.clone());
        let mut read_dir = tokio::fs::read_dir(&ldir).await.map_err(AppError::Io)?;
        while let Some(entry) = read_dir.next_entry().await.map_err(AppError::Io)? {
            let name = match entry.file_name().into_string() {
                Ok(name) => name,
                Err(raw) => {
                    tracing::warn!("Skipping non-UTF-8 local entry name: {:?}", raw);
                    continue;
                }
            };
            if !is_safe_component(&name) {
                tracing::warn!("Skipping unsafe local entry name: {:?}", name);
                continue;
            }

            let metadata = entry.metadata().await.map_err(AppError::Io)?;
            let file_type = metadata.file_type();
            let remote_child = remote_join(&rdir, &name);

            if file_type.is_symlink() || (!file_type.is_dir() && !file_type.is_file()) {
                tracing::warn!(
                    "Skipping non-regular entry during folder upload: {}",
                    entry.path().display()
                );
            } else if file_type.is_dir() {
                stack.push((entry.path(), remote_child));
            } else {
                total_bytes += metadata.len();
                files.push((entry.path(), remote_child, metadata.len()));
            }
        }
    }

    Ok((dirs, files, total_bytes))
}

/// Recursively upload a local directory tree to a remote path.
///
/// Symmetric counterpart of `download_dir`: pre-walks the local tree to compute
/// total bytes, emits a `Started` event with the folder name, then accumulates
/// `bytes_transferred` across every file and emits `Progress` events as chunks land.
/// Cancellation is honored both between files and inside chunk loops.
///
/// Remote directories are created parent-first, and an already-existing directory is
/// not an error. Overwrite stages each file before publication; Skip retains
/// the existing direct-upload behavior for new files.
///
/// `conflict_policy` controls what happens when a remote file already exists at the
/// target path:
/// - `Overwrite` (default, None) — stage and replace regular files. If rename
///   capabilities are unavailable, continue with new files and list refused
///   replacements in the terminal failure event.
/// - `Skip` — leave the existing remote file; advance the progress counter
///   synthetically so the overall progress still reaches 100 %.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn upload_dir(
    sftp: &SftpSession,
    ssh: &SharedSshHandle,
    local_path: &Path,
    remote_path: &str,
    transfer_id: TransferId,
    on_progress: Channel<TransferEvent>,
    cancel_token: CancellationToken,
    conflict_policy: ConflictPolicy,
    exit_write: &Write,
) -> Result<TransferId, AppError> {
    let Some(opening) = ssh.sftp_opening(sftp) else {
        return finish_transfer(Err(AppError::NotConnected), transfer_id, &on_progress);
    };
    let backend = UploadBackend {
        cache: &opening.upload,
        exit_write: Some(exit_write),
        open: |cancel| async move { BulkSession::try_open(ssh, &cancel).await },
    };
    upload_dir_using(
        sftp,
        &backend,
        local_path,
        remote_path,
        transfer_id,
        on_progress,
        cancel_token,
        conflict_policy,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn upload_dir_using<Open, Opened>(
    sftp: &SftpSession,
    backend: &UploadBackend<'_, Open>,
    local_path: &Path,
    remote_path: &str,
    transfer_id: TransferId,
    on_progress: Channel<TransferEvent>,
    cancel_token: CancellationToken,
    conflict_policy: ConflictPolicy,
) -> Result<TransferId, AppError>
where
    Open: Fn(CancellationToken) -> Opened,
    Opened: std::future::Future<Output = Result<Option<BulkSession>, AppError>>,
{
    let result = async {
        let (dirs, files, total_bytes) =
            cancellable(&cancel_token, walk_local_dir(local_path, remote_path)).await?;
        let file_name = local_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("folder")
            .to_string();
        let _ = on_progress.send(TransferEvent::Started {
            transfer_id,
            file_name,
            total_bytes,
            direction: TransferDirection::Upload,
        });
        let progress = Progress::new(&on_progress, transfer_id, total_bytes);
        let result = async {
            // The first mkdir reveals whether there may already be aliases at
            // the destination. Preserve sequential overwrite order when merging.
            let new_root = cancellable(&cancel_token, async {
                let mut new_root = false;
                for (index, directory) in dirs.iter().enumerate() {
                    let _publish = backend.exit_write.map(Write::publish).transpose()?;
                    let created = ensure_remote_dir(sftp, directory).await?;
                    if index == 0 {
                        new_root = created;
                    }
                }
                Ok(new_root)
            })
            .await?;
            let bulk = if files
                .iter()
                .any(|(_, _, size)| *size > TRANSFER_CHUNK_SIZE as u64)
            {
                backend.bulk(&cancel_token).await?
            } else {
                None
            };
            let parallel = (new_root || conflict_policy == ConflictPolicy::Skip)
                && distinct_parallel_paths(files.iter().map(|(_, path, _)| path.as_str()));
            let concurrency = folder_concurrency(bulk, parallel);
            let refusals = Mutex::new(Vec::new());
            let (progress, refused) = (&progress, &refusals);
            let result = run_folder_files(
                files,
                concurrency,
                &cancel_token,
                move |(local_path, remote_path, size), stop| async move {
                    if backend.exit_write.is_some_and(Write::sealed) {
                        return Ok(());
                    }
                    if conflict_policy == ConflictPolicy::Skip
                        && should_skip_existing(
                            conflict_policy,
                            remote_exists(sftp, &remote_path).await?.is_some(),
                        )
                    {
                        progress.add(size);
                        return Ok(());
                    }
                    let local = tokio::fs::File::open(local_path)
                        .await
                        .map_err(AppError::Io)?;
                    if conflict_policy == ConflictPolicy::Overwrite {
                        match backend
                            .upload(sftp, &remote_path, local, size, progress, &stop)
                            .await
                        {
                            Ok(UploadOutcome::RenameUnavailable) => {
                                refused.lock().unwrap().push(remote_path)
                            }
                            Ok(UploadOutcome::Uploaded) => {}
                            // Exit already stops admitting files. Do not let a
                            // refused sibling cancel one inside its rename pair.
                            Err(AppError::TransferCancelled)
                                if backend.exit_write.is_some_and(Write::sealed) => {}
                            Err(error) => return Err(error),
                        }
                        Ok(())
                    } else {
                        let _slot = match bulk {
                            Some(bulk) => Some(bulk.reserve_upload(&stop).await?),
                            None => None,
                        };
                        let Ok(_publish) = backend.exit_write.map(Write::publish).transpose()
                        else {
                            return Ok(());
                        };
                        let remote =
                            TransferFile::open(sftp, bulk, &remote_path, UPLOAD_FLAGS, &stop)
                                .await?;
                        upload_open_file(remote, local, progress, &stop).await
                    }
                },
            )
            .await;
            let mut refusals = refusals.into_inner().unwrap();
            if refusals.is_empty() || matches!(result, Err(AppError::TransferCancelled)) {
                return result;
            }
            refusals.sort_unstable();
            let paths = refusals.join(", ");
            let mut message = format!("Cannot safely overwrite: {paths}. {RENAME_UNAVAILABLE}");
            if let Err(error) = result {
                message.push_str(&format!(". Folder transfer stopped: {error}"));
            }
            Err(AppError::Sftp(message))
        }
        .await;
        progress.flush();
        result
    }
    .await;
    finish_transfer(result, transfer_id, &on_progress)
}

// ─── Conflict Policy ────────────────────────────────────

/// Controls what `download_dir` / `upload_dir` do when a file already exists at
/// the destination path for a given transferred file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    /// Silently overwrite the existing local file (the historic default behavior).
    Overwrite,
    /// Skip the file — leave the existing local file untouched and advance the
    /// progress counter so the overall transfer still reaches 100 %.
    Skip,
}

impl From<Option<String>> for ConflictPolicy {
    /// Parse from the optional string sent by the Tauri command.
    ///
    /// `None` and any unrecognised value default to `Overwrite` for
    /// backward-compatibility (existing callers pass `None`).
    fn from(value: Option<String>) -> Self {
        match value.as_deref() {
            Some("skip") => ConflictPolicy::Skip,
            _ => ConflictPolicy::Overwrite,
        }
    }
}

// ─── Remote Existence Check ─────────────────────────────

/// Returns `true` ONLY when `e` is the SSH_FX_NO_SUCH_FILE status (code 2).
///
/// This is the sole classification gate for ENOENT discrimination.  Keeping it
/// as a named pure function makes it independently testable: a future refactor
/// that widens the match (e.g. `Err(_) => Ok(None)`) would break the guard
/// tests before it could reintroduce the data-loss footgun.
///
/// # Critical invariant
/// Permission errors, network failures, timeouts, and any status code other
/// than `NoSuchFile` MUST return `false` so callers propagate them as `Err`.
pub fn is_no_such_file(e: &russh_sftp::client::error::Error) -> bool {
    use russh_sftp::protocol::StatusCode;
    if let russh_sftp::client::error::Error::Status(ref s) = e {
        s.status_code == StatusCode::NoSuchFile
    } else {
        false
    }
}

/// Check whether a remote path exists, discriminating ENOENT from real errors.
///
/// Returns:
/// - `Ok(Some(entry))` — path exists; entry contains stat metadata.
/// - `Ok(None)` — the server returned SSH_FX_NO_SUCH_FILE (NoSuchFile).
/// - `Err(_)` — any other error (permission denied, network, etc.)
///   propagates so callers cannot silently swallow failures.
///
/// # ENOENT discrimination (critical)
/// `sftp.metadata()` on a missing path returns
/// `russh_sftp::client::error::Error::Status(s)` with
/// `s.status_code == StatusCode::NoSuchFile`.  Only that specific code maps to
/// `Ok(None)`.  All other error variants propagate as `Err(AppError::Sftp(_))`
/// so callers cannot accidentally treat a permission error or network failure as
/// "file not found" and silently overwrite.
pub async fn remote_exists(sftp: &SftpSession, path: &str) -> Result<Option<FileEntry>, AppError> {
    match sftp.metadata(path).await {
        Ok(attrs) => {
            let name = path.rsplit('/').next().unwrap_or(path).to_string();
            Ok(Some(attrs_to_file_entry(name, path.to_string(), &attrs)))
        }
        Err(e) => {
            // Only SSH_FX_NO_SUCH_FILE (code 2) → Ok(None).
            // All other variants (PermissionDenied, Failure, Timeout, IO, …)
            // propagate as Err so callers are not misled.
            if is_no_such_file(&e) {
                return Ok(None);
            }
            Err(AppError::Sftp(format!(
                "Failed to stat remote path '{path}': {e}"
            )))
        }
    }
}

// ─── Local File Stat ─────────────────────────────────────

/// Metadata returned by `local_stat_internal`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalFileStat {
    pub size: u64,
    /// Unix timestamp (seconds since epoch).
    pub modified: i64,
}

/// Internal async helper — testable without Tauri state.
///
/// Returns:
/// - `Ok(Some(stat))` — path exists on the local filesystem.
/// - `Ok(None)`       — path does not exist (`ErrorKind::NotFound`).
/// - `Err(_)`         — any other I/O error (permission, etc.) propagates.
pub async fn local_stat_internal(
    path: &std::path::Path,
) -> Result<Option<LocalFileStat>, AppError> {
    use std::time::UNIX_EPOCH;

    match tokio::fs::metadata(path).await {
        Ok(meta) => {
            let size = meta.len();
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            Ok(Some(LocalFileStat { size, modified }))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(AppError::Io(e)),
    }
}

// ─── Conflict Pre-scan (folder download) ─────────────────

/// Metadata for a single conflicting file returned by `check_conflicts`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictEntry {
    pub remote_path: String,
    pub local_path: String,
    pub incoming_size: u64,
    pub existing_size: u64,
    pub existing_modified: i64,
}

/// Pre-walk a remote directory and return every file that already exists at the
/// corresponding local path.
///
/// This is used to show a count-based folder conflict dialog BEFORE starting the
/// transfer, so the user can choose Skip All or Overwrite All up-front without
/// per-file interruptions.
pub(crate) async fn check_conflicts(
    sftp: &SftpSession,
    remote_path: &str,
    local_path: &Path,
) -> Result<(Vec<ConflictEntry>, DownloadPlan), AppError> {
    let plan = walk_remote_dir(sftp, remote_path).await?;
    let mut conflicts = Vec::new();
    for (remote_file, relative, incoming_size) in &plan.files {
        let local_file = local_path.join(relative);
        if let Some(stat) = local_stat_internal(&local_file).await? {
            conflicts.push(ConflictEntry {
                remote_path: remote_file.clone(),
                local_path: local_file.to_string_lossy().into_owned(),
                incoming_size: *incoming_size,
                existing_size: stat.size,
                existing_modified: stat.modified,
            });
        }
    }
    Ok((conflicts, plan))
}

// ─── Tests ──────────────────────────────────────────────

#[cfg(test)]
#[path = "sftp_listing_tests.rs"]
mod listing_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn folder_error_waits_for_sibling_cleanup_and_does_not_start_remaining_files() {
        let started = tokio::sync::Notify::new();
        let closed = std::cell::Cell::new(false);
        let cancel = CancellationToken::new();
        let result = run_folder_files([0, 1, 2], 2, &cancel, |file, stop| {
            let (started, closed) = (&started, &closed);
            async move {
                match file {
                    0 => {
                        started.notify_one();
                        stop.cancelled().await;
                        tokio::task::yield_now().await;
                        closed.set(true);
                        Err(AppError::TransferCancelled)
                    }
                    1 => {
                        started.notified().await;
                        Err(AppError::Sftp("first file failed".into()))
                    }
                    _ => panic!("folder started more files after failure"),
                }
            }
        })
        .await;
        assert!(matches!(result, Err(AppError::Sftp(ref error)) if error == "first file failed"));
        assert!(closed.get(), "folder returned before its sibling closed");
        assert!(
            !cancel.is_cancelled(),
            "one failed child cancelled the caller's token"
        );
    }
    use russh_sftp::protocol::StatusCode;

    #[test]
    fn transfer_progress_coalesces_chunks_and_preserves_latest_count() {
        use std::time::{Duration, Instant};
        let id = uuid::Uuid::new_v4();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let channel = Channel::new({
            let events = events.clone();
            move |body| {
                let tauri::ipc::InvokeResponseBody::Json(body) = body else {
                    panic!("expected JSON event")
                };
                events
                    .lock()
                    .unwrap()
                    .push(serde_json::from_str::<serde_json::Value>(&body).unwrap());
                Ok(())
            }
        });
        let start = Instant::now();
        let progress = Progress::new(&channel, id, 100);
        for ms in [0, 1, 124, 125, 126] {
            progress.add_at(10, start + Duration::from_millis(ms));
        }
        progress.flush();
        progress.flush();
        let events = events.lock().unwrap();
        assert_eq!(*events, [10, 40, 50].map(|bytes| serde_json::json!({
            "event": "progress", "data": { "transferId": id, "bytesTransferred": bytes, "totalBytes": 100 }
        })));
    }

    #[test]
    fn format_permissions_file() {
        let perms = format_unix_permissions(0o644, &FileType::File);
        assert_eq!(perms, "-rw-r--r--");
    }

    #[test]
    fn format_permissions_directory() {
        let perms = format_unix_permissions(0o755, &FileType::Directory);
        assert_eq!(perms, "drwxr-xr-x");
    }

    #[test]
    fn format_permissions_symlink() {
        let perms = format_unix_permissions(0o777, &FileType::Symlink);
        assert_eq!(perms, "lrwxrwxrwx");
    }

    #[test]
    fn format_permissions_no_access() {
        let perms = format_unix_permissions(0o000, &FileType::File);
        assert_eq!(perms, "----------");
    }

    #[test]
    fn format_permissions_executable() {
        let perms = format_unix_permissions(0o755, &FileType::File);
        assert_eq!(perms, "-rwxr-xr-x");
    }

    #[test]
    fn format_permissions_with_extra_bits() {
        // Regular file mode (0o100755) — no special bits
        let perms = format_unix_permissions(0o100755, &FileType::File);
        assert_eq!(perms, "-rwxr-xr-x");
    }

    #[test]
    fn format_permissions_setuid() {
        let perms = format_unix_permissions(0o4755, &FileType::File);
        assert_eq!(perms, "-rwsr-xr-x");
    }

    #[test]
    fn format_permissions_setgid() {
        let perms = format_unix_permissions(0o2755, &FileType::Directory);
        assert_eq!(perms, "drwxr-sr-x");
    }

    #[test]
    fn format_permissions_sticky() {
        let perms = format_unix_permissions(0o1777, &FileType::Directory);
        assert_eq!(perms, "drwxrwxrwt");
    }

    #[test]
    fn format_permissions_setuid_no_exec() {
        let perms = format_unix_permissions(0o4644, &FileType::File);
        assert_eq!(perms, "-rwSr--r--");
    }

    #[test]
    fn format_permissions_sticky_no_exec() {
        let perms = format_unix_permissions(0o1666, &FileType::Directory);
        assert_eq!(perms, "drw-rw-rwT");
    }

    // ── is_safe_component tests ──────────────────────────────────────────────

    #[test]
    fn is_safe_component_accepts_normal_names() {
        assert!(is_safe_component("file.txt"));
        assert!(is_safe_component("normal_name-1"));
        assert!(is_safe_component("a.tar.gz"));
        assert!(is_safe_component(".hidden"));
        assert!(is_safe_component("..."));
    }

    #[test]
    fn is_safe_component_rejects_dot_entries() {
        assert!(!is_safe_component(""));
        assert!(!is_safe_component("."));
        assert!(!is_safe_component(".."));
    }

    #[test]
    fn is_safe_component_rejects_traversal() {
        assert!(!is_safe_component("../etc"));
        assert!(!is_safe_component("../../.ssh/authorized_keys"));
        assert!(!is_safe_component("..\\..\\x"));
    }

    #[test]
    fn is_safe_component_rejects_absolute() {
        assert!(!is_safe_component("/etc/passwd"));
    }

    #[test]
    fn is_safe_component_rejects_separators() {
        assert!(!is_safe_component("a/b"));
        assert!(!is_safe_component("a\\b"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn recursive_download_rejects_link_directory_components() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        tokio::fs::create_dir(root.path().join("nested"))
            .await
            .unwrap();
        let link = root.path().join("nested/link");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();

        for relative in ["nested/link", "nested/link/child"] {
            let result = create_download_dir(root.path(), Path::new(relative)).await;
            assert_rejected_download_link(result, &link);
            assert!(tokio::fs::symlink_metadata(&link)
                .await
                .unwrap()
                .is_symlink());
            assert!(!outside.path().join("child").exists());
        }
        let result = open_download_file(root.path(), Path::new("nested/link/file")).await;
        assert_rejected_download_link(result, &link);
        assert!(!outside.path().join("file").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn recursive_download_rejects_overwrite_through_file_links() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let existing = outside.path().join("existing");
        tokio::fs::write(&existing, b"unchanged").await.unwrap();
        let missing = outside.path().join("missing");

        for (name, target) in [("existing", &existing), ("dangling", &missing)] {
            let link = root.path().join(name);
            std::os::unix::fs::symlink(target, &link).unwrap();
            let result = open_download_file(root.path(), Path::new(name)).await;
            assert_rejected_download_link(result, &link);
            assert_eq!(tokio::fs::read(&existing).await.unwrap(), b"unchanged");
            assert!(!missing.exists());
            assert!(tokio::fs::symlink_metadata(&link)
                .await
                .unwrap()
                .is_symlink());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn recursive_download_rejects_file_links_under_skip_policy() {
        let root = tempfile::tempdir().unwrap();
        let existing = root.path().join("existing");
        tokio::fs::write(&existing, b"unchanged").await.unwrap();
        let missing = root.path().join("missing");

        for (name, target) in [("existing-link", &existing), ("dangling-link", &missing)] {
            let link = root.path().join(name);
            std::os::unix::fs::symlink(target, &link).unwrap();
            let result = download_file_exists(root.path(), Path::new(name)).await;
            assert_rejected_download_link(result, &link);
            assert_eq!(tokio::fs::read(&existing).await.unwrap(), b"unchanged");
            assert!(!missing.exists());
            assert!(tokio::fs::symlink_metadata(&link)
                .await
                .unwrap()
                .is_symlink());
        }
    }

    #[cfg(unix)]
    fn assert_rejected_download_link<T: std::fmt::Debug>(result: std::io::Result<T>, link: &Path) {
        let error = result.expect_err("recursive download must reject a local symlink");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(
            error.to_string(),
            format!("Refusing to follow local symlink '{}'", link.display()),
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn recursive_download_accepts_selected_root_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("destination");
        tokio::fs::create_dir(&destination).await.unwrap();
        let alias = temp.path().join("selected");
        std::os::unix::fs::symlink(&destination, &alias).unwrap();

        let root = prepare_download_root(&alias).await.unwrap();
        assert_eq!(root, tokio::fs::canonicalize(&destination).await.unwrap());
        create_download_dir(&root, Path::new("subdir"))
            .await
            .unwrap();
        let mut file = open_download_file(&root, Path::new("subdir/file"))
            .await
            .unwrap();
        file.write_all(b"downloaded").await.unwrap();
        file.flush().await.unwrap();
        assert_eq!(
            tokio::fs::read(destination.join("subdir/file"))
                .await
                .unwrap(),
            b"downloaded",
        );
    }

    #[tokio::test]
    async fn recursive_download_preserves_regular_file_overwrite_and_skip() {
        let temp = tempfile::tempdir().unwrap();
        let root = prepare_download_root(&temp.path().join("new/nested"))
            .await
            .unwrap();
        create_download_dir(&root, Path::new("subdir"))
            .await
            .unwrap();
        let relative = Path::new("subdir/file");
        assert!(!download_file_exists(&root, relative).await.unwrap());
        tokio::fs::write(root.join(relative), b"original")
            .await
            .unwrap();

        assert!(download_file_exists(&root, relative).await.unwrap());
        assert_eq!(
            tokio::fs::read(root.join(relative)).await.unwrap(),
            b"original"
        );

        let mut file = open_download_file(&root, relative).await.unwrap();
        file.write_all(b"new").await.unwrap();
        file.flush().await.unwrap();
        assert_eq!(tokio::fs::read(root.join(relative)).await.unwrap(), b"new");
    }

    #[tokio::test]
    async fn recursive_download_emits_one_failed_event_on_flush_error() {
        struct FailFlush;

        impl tokio::io::AsyncWrite for FailFlush {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                _: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                unreachable!()
            }

            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Err(std::io::Error::other("test flush failed")))
            }

            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                unreachable!()
            }
        }

        let transfer_id = uuid::Uuid::new_v4();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let on_progress = Channel::new({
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

        let result = flush_download_file(&mut FailFlush).await;
        let error = finish_transfer(result, transfer_id, &on_progress).unwrap_err();
        assert!(matches!(&error, AppError::Io(_)));
        assert_eq!(error.to_string(), "I/O error: test flush failed");
        assert_eq!(
            *events.lock().unwrap(),
            [serde_json::json!({
                "event": "failed",
                "data": { "transferId": transfer_id, "error": "I/O error: test flush failed" }
            })],
        );
    }

    // ── conflict_policy tests ────────────────────────────────────────────────

    #[test]
    fn conflict_policy_default_is_overwrite() {
        // None (absent) maps to overwrite — backward-compat for existing callers.
        let policy: ConflictPolicy = None::<String>.into();
        assert_eq!(policy, ConflictPolicy::Overwrite);
    }

    #[test]
    fn conflict_policy_skip_parses() {
        let policy: ConflictPolicy = Some("skip".to_string()).into();
        assert_eq!(policy, ConflictPolicy::Skip);
    }

    #[test]
    fn conflict_policy_overwrite_parses() {
        let policy: ConflictPolicy = Some("overwrite".to_string()).into();
        assert_eq!(policy, ConflictPolicy::Overwrite);
    }

    #[test]
    fn conflict_policy_unknown_falls_back_to_overwrite() {
        // Unknown value → safe backward-compat default (overwrite).
        let policy: ConflictPolicy = Some("unknown_value".to_string()).into();
        assert_eq!(policy, ConflictPolicy::Overwrite);
    }

    // ── should_skip_existing tests ───────────────────────────────────────────

    #[test]
    fn should_skip_existing_only_when_skip_and_present() {
        assert!(should_skip_existing(ConflictPolicy::Skip, true));
    }

    #[test]
    fn should_skip_existing_transfers_missing_destination() {
        assert!(!should_skip_existing(ConflictPolicy::Skip, false));
    }

    #[test]
    fn should_skip_existing_never_skips_under_overwrite() {
        assert!(!should_skip_existing(ConflictPolicy::Overwrite, true));
        assert!(!should_skip_existing(ConflictPolicy::Overwrite, false));
    }

    // ── remote_join tests ────────────────────────────────────────────────────

    #[test]
    fn remote_join_adds_separator() {
        assert_eq!(remote_join("/home/user", "docs"), "/home/user/docs");
    }

    #[test]
    fn remote_join_does_not_duplicate_separator() {
        assert_eq!(remote_join("/", "docs"), "/docs");
        assert_eq!(remote_join("/home/user/", "docs"), "/home/user/docs");
    }

    // ── is_no_such_file tests ────────────────────────────────────────────────
    // Guard: a future refactor that widens is_no_such_file (e.g. Err(_) => Ok(None))
    // would silently reintroduce the data-loss footgun; these tests prevent that.

    fn make_status_error(code: StatusCode) -> russh_sftp::client::error::Error {
        russh_sftp::client::error::Error::Status(russh_sftp::protocol::Status {
            id: 0,
            status_code: code,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    #[test]
    fn is_no_such_file_returns_true_for_no_such_file() {
        let e = make_status_error(StatusCode::NoSuchFile);
        assert!(is_no_such_file(&e));
    }

    #[test]
    fn is_no_such_file_returns_false_for_permission_denied() {
        let e = make_status_error(StatusCode::PermissionDenied);
        assert!(!is_no_such_file(&e));
    }

    #[test]
    fn is_no_such_file_returns_false_for_failure() {
        let e = make_status_error(StatusCode::Failure);
        assert!(!is_no_such_file(&e));
    }

    #[test]
    fn is_no_such_file_returns_false_for_timeout() {
        let e = russh_sftp::client::error::Error::Timeout;
        assert!(!is_no_such_file(&e));
    }

    #[test]
    fn is_no_such_file_returns_false_for_io_error() {
        let e = russh_sftp::client::error::Error::IO("connection reset".to_string());
        assert!(!is_no_such_file(&e));
    }

    // ── local_stat_result tests ──────────────────────────────────────────────

    #[tokio::test]
    async fn local_stat_missing_file_returns_none() {
        // A path that definitely does not exist
        let result = local_stat_internal(std::path::Path::new(
            "/tmp/nexterm_test_definitely_missing_87654321.bin",
        ))
        .await;
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());
    }

    #[tokio::test]
    async fn local_stat_existing_file_returns_some() {
        // Write a temp file and verify local_stat returns Some
        let tmp = tempfile::NamedTempFile::new().expect("temp file");
        let path = tmp.path().to_path_buf();
        tokio::fs::write(&path, b"hello").await.unwrap();
        let result = local_stat_internal(&path).await;
        assert!(result.is_ok());
        let stat = result.unwrap();
        assert!(stat.is_some());
        let stat = stat.unwrap();
        assert_eq!(stat.size, 5);
    }
}

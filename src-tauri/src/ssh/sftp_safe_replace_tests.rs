use super::overwrite_tests::Server;
use super::safe_replace::{
    replace, Confirmations, ContentHash, FailureKind, MetadataChange, Outcome, Replacement,
    SavedMetadata, MAX_BYTES, TEST_CLOCK,
};
use russh_sftp::protocol::*;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio_util::sync::CancellationToken;

const TARGET: &str = "/target/app.jar";
const LINK: &str = "/target/link.jar";
const NEXT_TARGET: &str = "/target/next/app.jar";
const ORIGINAL: &[u8] = b"old";
const NEW: &[u8] = b"new jar bytes";

#[derive(Clone, Debug)]
struct Node {
    data: Vec<u8>,
    mode: u32,
    uid: u32,
    gid: u32,
}

impl Node {
    fn new(bytes: &[u8], mode: u32, uid: u32, gid: u32) -> Self {
        Self {
            data: bytes.into(),
            mode: 0o100000 | mode,
            uid,
            gid,
        }
    }
}

#[derive(Default)]
struct Options {
    posix: bool,
    no_replace: bool,
    fail: Vec<(&'static str, StatusCode)>,
    fail_once: Option<(&'static str, StatusCode)>,
    cancel_at: Option<&'static str>,
    lose_reply: Option<&'static str>,
    disconnect_at: Option<&'static str>,
    change_at_second: bool,
    tamper_at: Option<(&'static str, &'static str)>,
    move_link_at: Option<&'static str>,
    short_write: bool,
    collide: bool,
    oversize: bool,
    hide_identity: bool,
    seconds_per_read: u64,
    touch_dest_during_post_backup_read: bool,
    short_read_limit: Option<usize>,
    original_eof_after: Option<usize>,
    reply_latency: Option<std::time::Duration>,
    write_trace: Option<Arc<Mutex<WriteTrace>>>,
}

#[derive(Default)]
struct WriteTrace {
    pending: std::collections::HashSet<u32>,
    peak: usize,
    windows: Vec<usize>,
    closed_early: bool,
}

struct Disk {
    files: HashMap<String, Node>,
    steps: Vec<&'static str>,
    original_opens: usize,
    collision: Option<String>,
    options: Options,
    disconnected: Arc<AtomicBool>,
    link_moved: bool,
    applied_modes: Vec<(bool, u32)>,
    clock: Arc<AtomicU64>,
    destination_mtime: u32,
    published: bool,
    read_bytes: usize,
    written_bytes: usize,
}

impl Disk {
    fn step(&mut self, name: &'static str, cancel: &CancellationToken) -> Result<(), StatusCode> {
        self.steps.push(name);
        if self.options.move_link_at == Some(name) {
            self.link_moved = true;
        }
        if let Some((when, what)) = self.options.tamper_at {
            if when == name {
                self.options.tamper_at = None;
                let (_, node) = self
                    .files
                    .iter_mut()
                    .find(|(path, _)| match what {
                        "backup" => backup(path),
                        "stage" => path.contains(".nexterm-save-"),
                        _ => path.as_str() == TARGET,
                    })
                    .unwrap();
                node.data[0] ^= 1;
            }
        }
        if self.options.cancel_at == Some(name) {
            cancel.cancel();
        }
        if self.options.disconnect_at == Some(name) {
            self.disconnected.store(true, Ordering::Relaxed);
        }
        if self.options.fail_once.is_some_and(|(step, _)| step == name) {
            return Err(self.options.fail_once.take().unwrap().1);
        }
        if let Some((_, code)) = self.options.fail.iter().find(|(step, _)| *step == name) {
            return Err(*code);
        }
        Ok(())
    }

    fn lose(&self, step: &str) -> StatusCode {
        if self.options.lose_reply == Some(step) {
            StatusCode::ConnectionLost
        } else {
            StatusCode::Ok
        }
    }

    fn occupy(&mut self, path: &str) {
        if self.options.collide && backup(path) && self.collision.is_none() {
            self.files
                .insert(path.into(), Node::new(b"pre-existing", 0o640, 11, 22));
            self.collision = Some(path.into());
        }
    }
}

fn backup(path: &str) -> bool {
    path.starts_with("/target/app.jar.nexterm-") && path.ends_with(".bak")
}

// Close the actual stream before a selected response, not just a simulated
// SSH_FX_CONNECTION_LOST status. The server's action has already run.
struct Disconnect(DuplexStream, Arc<AtomicBool>);

impl AsyncRead for Disconnect {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Disconnect {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.1.load(Ordering::Relaxed) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        Pin::new(&mut self.0).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[derive(Clone)]
pub(super) struct Fixture {
    disk: Arc<Mutex<Disk>>,
    cancel: CancellationToken,
}

impl Fixture {
    fn new(original: Node, options: Options) -> Self {
        Self {
            cancel: CancellationToken::new(),
            disk: Arc::new(Mutex::new(Disk {
                files: HashMap::from([(TARGET.into(), original)]),
                steps: Vec::new(),
                original_opens: 0,
                collision: None,
                options,
                disconnected: Arc::default(),
                link_moved: false,
                applied_modes: Vec::new(),
                clock: Arc::default(),
                destination_mtime: 1,
                published: false,
                read_bytes: 0,
                written_bytes: 0,
            })),
        }
    }

    async fn save(
        &self,
        path: &str,
        opened: &[u8],
        new: &[u8],
        confirmations: Confirmations,
    ) -> (Outcome, Vec<u64>) {
        self.save_opened_at(path, None, opened, new, confirmations)
            .await
    }

    async fn save_opened_at(
        &self,
        path: &str,
        opened_canonical_path: Option<&str>,
        opened: &[u8],
        new: &[u8],
        confirmations: Confirmations,
    ) -> (Outcome, Vec<u64>) {
        let (latency, trace) = {
            let disk = self.disk.lock().unwrap();
            (disk.options.reply_latency, disk.options.write_trace.clone())
        };
        let (client, server) = latency.map_or_else(
            || tokio::io::duplex(64 * 1024),
            |delay| delayed_responses(delay, trace),
        );
        let handler = Server::for_save(self.clone());
        // Each save gets its own channel. Only the files persist between saves.
        let (disconnected, clock) = {
            let mut disk = self.disk.lock().unwrap();
            disk.original_opens = 0;
            disk.disconnected = Arc::default();
            disk.clock = Arc::default();
            (disk.disconnected.clone(), disk.clock.clone())
        };
        russh_sftp::server::run(Disconnect(server, disconnected), handler).await;
        let mut confirmed = Vec::new();
        let result = TEST_CLOCK
            .scope(
                clock,
                replace(
                    client,
                    Replacement {
                        path,
                        opened_canonical_path,
                        opened,
                        new,
                        confirmations,
                    },
                    |n| confirmed.push(n),
                    &self.cancel,
                ),
            )
            .await;
        (result, confirmed)
    }

    pub(super) fn capabilities(&self) -> (bool, bool) {
        let disk = self.disk.lock().unwrap();
        (disk.options.posix, disk.options.no_replace)
    }

    pub(super) fn realpath(&self, id: u32, path: String) -> Result<Name, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        disk.step("resolve", &self.cancel)?;
        Ok(Name {
            id,
            files: vec![File::dummy(if path == LINK {
                if disk.link_moved {
                    NEXT_TARGET.into()
                } else {
                    TARGET.into()
                }
            } else {
                path
            })],
        })
    }

    pub(super) fn open(
        &self,
        id: u32,
        path: String,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        if flags.contains(OpenFlags::CREATE) {
            disk.step(
                if backup(&path) {
                    "backup open"
                } else {
                    "stage open"
                },
                &self.cancel,
            )?;
            assert!(flags.contains(OpenFlags::EXCLUDE));
            assert_eq!(attrs.permissions.unwrap() & 0o7777, 0o600);
            disk.occupy(&path);
            if disk.files.contains_key(&path) {
                return Err(StatusCode::Failure);
            }
            disk.files
                .insert(path.clone(), Node::new(b"", 0o600, 11, 22));
        } else if path == TARGET {
            disk.original_opens += 1;
            let nth = disk.original_opens;
            disk.step(
                match nth {
                    1 => "original open",
                    2 => "second open",
                    _ => "destination verification",
                },
                &self.cancel,
            )?;
            if nth == 2 && disk.options.change_at_second {
                disk.files.get_mut(TARGET).unwrap().data = b"NOW".to_vec();
            }
        }
        if !disk.files.contains_key(&path) {
            return Err(StatusCode::NoSuchFile);
        }
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }

    pub(super) fn attrs(&self, id: u32, path: &str, named: bool) -> Result<Attrs, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        if named {
            disk.occupy(path);
        }
        let file = disk.files.get(path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes {
                permissions: Some(file.mode),
                uid: (!disk.options.hide_identity).then_some(file.uid),
                gid: (!disk.options.hide_identity).then_some(file.gid),
                size: Some(if path == TARGET && disk.options.oversize {
                    MAX_BYTES as u64 + 1
                } else {
                    file.data.len() as u64
                }),
                atime: Some(1),
                mtime: Some(if path == TARGET {
                    disk.destination_mtime
                } else {
                    1
                }),
                ..FileAttributes::empty()
            },
        })
    }

    pub(super) fn read(
        &self,
        id: u32,
        path: &str,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        let step = if path == TARGET {
            match disk.original_opens {
                1 => "original read",
                2 => "second read",
                _ => "destination read",
            }
        } else if backup(path) {
            "backup read"
        } else {
            "stage read"
        };
        disk.step(step, &self.cancel)?;
        if offset == 0 {
            disk.clock
                .fetch_add(disk.options.seconds_per_read, Ordering::Relaxed);
            if disk.published && backup(path) && disk.options.touch_dest_during_post_backup_read {
                disk.destination_mtime = 2;
            }
        }
        let data = &disk.files.get(path).ok_or(StatusCode::NoSuchFile)?.data;
        let size = if path == TARGET {
            disk.options
                .original_eof_after
                .unwrap_or(data.len())
                .min(data.len())
        } else {
            data.len()
        };
        let offset = offset as usize;
        if offset >= size {
            return Err(StatusCode::Eof);
        }
        let len = (len as usize).min(disk.options.short_read_limit.unwrap_or(usize::MAX));
        let response = data[offset..(offset + len).min(size)].to_vec();
        disk.read_bytes += response.len();
        Ok(Data { id, data: response })
    }

    pub(super) fn write(
        &self,
        path: &str,
        offset: u64,
        mut bytes: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        let step = if backup(path) {
            "backup write"
        } else {
            "stage write"
        };
        let outcome = disk.step(step, &self.cancel);
        if disk.options.short_write || outcome.is_err() {
            bytes.truncate(bytes.len() / 2);
        }
        let file = disk.files.get_mut(path).unwrap();
        assert_eq!(file.mode & 0o7777, 0o600);
        let start = offset as usize;
        let end = start + bytes.len();
        if end > file.data.len() {
            file.data.resize(end, 0);
        }
        file.data[start..end].copy_from_slice(&bytes);
        disk.written_bytes += bytes.len();
        outcome?;
        Err(StatusCode::Ok)
    }

    pub(super) fn close(&self, path: &str) -> Result<Status, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        if path != TARGET {
            disk.step(
                if backup(path) {
                    "backup close"
                } else {
                    "stage close"
                },
                &self.cancel,
            )?;
        }
        Err(StatusCode::Ok)
    }

    pub(super) fn set_attrs(
        &self,
        path: &str,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        disk.step(
            if attrs.uid.is_some() {
                "owner"
            } else if attrs.permissions == Some(0) {
                "seal"
            } else if backup(path) {
                "backup mode"
            } else {
                "stage mode"
            },
            &self.cancel,
        )?;
        let file = disk.files.get_mut(path).unwrap();
        if let (Some(uid), Some(gid)) = (attrs.uid, attrs.gid) {
            if uid != file.uid {
                assert_eq!(
                    file.mode & 0o7777,
                    0,
                    "new owner could read before final chmod"
                );
            }
            file.uid = uid;
            file.gid = gid;
        }
        if let Some(mode) = attrs.permissions {
            file.mode = 0o100000 | mode;
            disk.applied_modes.push((backup(path), mode));
        }
        Err(StatusCode::Ok)
    }

    pub(super) fn rename(&self, from: &str, to: &str, posix: bool) -> StatusCode {
        let mut disk = self.disk.lock().unwrap();
        let step = if from == TARGET {
            "move to backup"
        } else if backup(from) {
            "restore"
        } else {
            "publish"
        };
        if let Err(code) = disk.step(step, &self.cancel) {
            return code;
        }
        if !posix && disk.files.contains_key(to) {
            return StatusCode::Failure;
        }
        let Some(node) = disk.files.remove(from) else {
            return StatusCode::NoSuchFile;
        };
        disk.files.insert(to.into(), node);
        if step == "publish" {
            disk.published = true;
            disk.step("after publish", &self.cancel).unwrap();
        }
        disk.lose(step)
    }

    pub(super) fn remove(&self, path: &str) -> Result<Status, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        disk.step(
            if backup(path) {
                "remove backup"
            } else {
                "remove stage"
            },
            &self.cancel,
        )?;
        disk.files.remove(path).ok_or(StatusCode::NoSuchFile)?;
        Err(StatusCode::Ok)
    }
}

fn fixture(posix: bool) -> Fixture {
    Fixture::new(
        Node::new(ORIGINAL, 0o640, 11, 22),
        Options {
            posix,
            no_replace: true,
            ..Options::default()
        },
    )
}

fn saved(outcome: Outcome) -> String {
    let Outcome::Saved { backup_path } = outcome else {
        panic!("expected saved: {outcome:?}")
    };
    assert!(backup(&backup_path), "{backup_path}");
    backup_path
}

#[tokio::test]
async fn saves_with_either_rename_strategy_and_preserves_mode_and_owner() {
    for posix in [true, false] {
        for mode in [0o640, 0o755] {
            let s = Fixture::new(
                Node::new(ORIGINAL, mode, 44, 55),
                Options {
                    posix,
                    no_replace: true,
                    ..Options::default()
                },
            );
            let (outcome, progress) = s
                .save(TARGET, ORIGINAL, NEW, Confirmations::default())
                .await;
            let backup = saved(outcome);
            assert_eq!(progress, [NEW.len() as u64]);
            let disk = s.disk.lock().unwrap();
            assert_eq!(disk.files.len(), 2);
            assert_eq!(disk.files[TARGET].data, NEW);
            assert_eq!(disk.files[&backup].data, ORIGINAL);
            for file in disk.files.values() {
                assert_eq!((file.mode & 0o7777, file.uid, file.gid), (mode, 44, 55));
            }
            assert_eq!(disk.steps.contains(&"move to backup"), !posix);
            assert_eq!(disk.steps.contains(&"backup write"), posix);
            assert!(!disk.steps.contains(&"remove backup"));
        }
    }
}

#[tokio::test]
async fn resolves_link_without_replacing_it_and_refuses_nonregular_or_oversize_before_read() {
    let s = fixture(true);
    {
        let mut disk = s.disk.lock().unwrap();
        let mut link = Node::new(TARGET.as_bytes(), 0o777, 11, 22);
        link.mode = 0o120777;
        disk.files.insert(LINK.into(), link);
    }
    saved(
        s.save(LINK, ORIGINAL, NEW, Confirmations::default())
            .await
            .0,
    );
    assert_eq!(s.disk.lock().unwrap().files[LINK].data, TARGET.as_bytes());
    assert_eq!(s.disk.lock().unwrap().files[TARGET].data, NEW);
    for (mode, oversize, kind) in [
        (0o40755, false, FailureKind::NotRegularFile),
        (0o100640, true, FailureKind::TooLarge),
    ] {
        let s = fixture(true);
        {
            let mut disk = s.disk.lock().unwrap();
            disk.files.get_mut(TARGET).unwrap().mode = mode;
            disk.options.oversize = oversize;
        }
        let (outcome, progress) = s
            .save(TARGET, ORIGINAL, NEW, Confirmations::default())
            .await;
        assert!(
            matches!(outcome, Outcome::Failed { kind: observed, ref path, .. } if kind == observed && path == TARGET),
            "{outcome:?}"
        );
        assert!(progress.is_empty());
        let disk = s.disk.lock().unwrap();
        assert_eq!(disk.steps, ["resolve"]);
        assert_eq!(disk.files.len(), 1);
        assert_eq!(disk.files[TARGET].data, ORIGINAL);
    }
}

fn hash(bytes: &[u8]) -> ContentHash {
    Sha256::digest(bytes).into()
}

#[tokio::test]
async fn confirmations_never_authorize_a_second_change_and_backup_the_current_file() {
    for posix in [true, false] {
        let s = fixture(posix);
        let (outcome, progress) = s
            .save(TARGET, b"stale", NEW, Confirmations::default())
            .await;
        let Outcome::RemoteChanged {
            path,
            sha256,
            link_moved: false,
            backup_path: None,
        } = outcome
        else {
            panic!("{outcome:?}")
        };
        assert_eq!((path.as_str(), sha256), (TARGET, Some(hash(ORIGINAL))));
        assert!(progress.is_empty());
        assert_original_only(&s, ORIGINAL);
        let confirm = Confirmations {
            allow_remote_change: sha256,
            ..Confirmations::default()
        };
        let backup = saved(s.save(TARGET, b"stale", NEW, confirm).await.0);
        assert_eq!(s.disk.lock().unwrap().files[&backup].data, ORIGINAL);
        let s = fixture(posix);
        // Even a reversion to the bytes from opening invalidates a different
        // version's confirmation; it is not an unversioned permission.
        let (outcome, progress) = s
            .save(
                TARGET,
                ORIGINAL,
                NEW,
                Confirmations {
                    allow_remote_change: Some(hash(b"stale")),
                    ..Confirmations::default()
                },
            )
            .await;
        assert!(
            matches!(outcome, Outcome::RemoteChanged { sha256: Some(digest), backup_path: None, .. } if digest == hash(ORIGINAL))
        );
        assert!(progress.is_empty());
        assert_original_only(&s, ORIGINAL);
        s.disk.lock().unwrap().options.change_at_second = true;
        let (outcome, _) = s.save(TARGET, b"stale", NEW, confirm).await;
        let Outcome::RemoteChanged {
            path,
            sha256,
            link_moved: false,
            backup_path,
        } = outcome
        else {
            panic!("{outcome:?}")
        };
        assert_eq!((path.as_str(), sha256), (TARGET, Some(hash(b"NOW"))));
        if posix {
            let disk = s.disk.lock().unwrap();
            assert_eq!(disk.files.len(), 2);
            assert_eq!(disk.files[TARGET].data, b"NOW");
            assert_eq!(disk.files[backup_path.as_ref().unwrap()].data, ORIGINAL);
        } else {
            assert!(backup_path.is_none());
            assert_original_only(&s, b"NOW");
        }
    }
}

#[tokio::test]
async fn cancellation_keeps_the_only_copy_of_the_confirmed_remote_version() {
    for unreadable in [false, true] {
        let s = fixture(true);
        {
            let mut disk = s.disk.lock().unwrap();
            disk.options.change_at_second = true;
            disk.options.cancel_at = Some("second open");
            if unreadable {
                disk.options
                    .fail
                    .push(("destination read", StatusCode::PermissionDenied));
            }
        }
        let confirmed = Confirmations {
            allow_remote_change: Some(hash(ORIGINAL)),
            ..Confirmations::default()
        };
        let (outcome, _) = s.save(TARGET, b"stale", NEW, confirmed).await;
        let (path, backup_path) = match outcome {
            Outcome::Cancelled {
                path,
                backup_path: Some(backup_path),
            } if !unreadable => (path, backup_path),
            Outcome::Uncertain { paths, .. } if unreadable => {
                (paths.destination, paths.backup.unwrap())
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(path, TARGET);
        assert!(backup(&backup_path));
        let disk = s.disk.lock().unwrap();
        assert_eq!(disk.files[TARGET].data, b"NOW");
        assert_eq!(disk.files.len(), 2);
        assert_eq!(disk.files[&backup_path].data, ORIGINAL);
        assert!(!disk.steps.contains(&"publish"));
    }
}

#[tokio::test]
async fn unchanged_attributes_do_not_hide_tampering_before_or_after_publish() {
    for (when, what) in [
        ("stage close", "stage"),
        ("backup close", "backup"),
        ("stage mode", "stage"),
        ("backup mode", "backup"),
        ("after publish", "destination"),
        ("after publish", "backup"),
    ] {
        let s = fixture(true);
        s.disk.lock().unwrap().options.tamper_at = Some((when, what));
        let (outcome, _) = s
            .save(TARGET, ORIGINAL, NEW, Confirmations::default())
            .await;
        assert!(
            matches!(outcome, Outcome::Uncertain { .. }),
            "{when} {what}: {outcome:?}"
        );
        let disk = s.disk.lock().unwrap();
        if when != "after publish" {
            assert!(!disk.steps.contains(&"publish"));
            assert_eq!(disk.files[TARGET].data, ORIGINAL);
            assert!(disk.files.keys().any(|path| if what == "backup" {
                backup(path)
            } else {
                path.contains(".nexterm-save-")
            }));
        }
    }
}

// Queue each framed response independently. Sleeping in the test server's
// serial handler would model service time instead of round-trip latency.
fn delayed_responses(
    delay: std::time::Duration,
    trace: Option<Arc<Mutex<WriteTrace>>>,
) -> (DuplexStream, DuplexStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (client, client_relay) = tokio::io::duplex(128 * 1024);
    let (server_relay, server) = tokio::io::duplex(128 * 1024);
    let (mut requests, mut client_out) = tokio::io::split(client_relay);
    let (mut replies, mut server_in) = tokio::io::split(server_relay);
    let (send, mut queue) = tokio::sync::mpsc::channel::<(tokio::time::Instant, Vec<u8>)>(32);
    let write_trace = trace.clone();
    tokio::spawn(async move {
        if let Some(trace) = write_trace {
            while let Ok(len) = requests.read_u32().await {
                let mut packet = vec![0; len as usize];
                if requests.read_exact(&mut packet).await.is_err() {
                    break;
                }
                if packet.len() >= 5 {
                    let mut trace = trace.lock().unwrap();
                    match packet[0] {
                        6 => {
                            trace
                                .pending
                                .insert(u32::from_be_bytes(packet[1..5].try_into().unwrap()));
                            trace.peak = trace.peak.max(trace.pending.len());
                        }
                        4 if trace.peak > 0 => {
                            trace.closed_early |= !trace.pending.is_empty();
                            let peak = std::mem::take(&mut trace.peak);
                            trace.windows.push(peak);
                        }
                        _ => {}
                    }
                }
                if server_in.write_u32(len).await.is_err()
                    || server_in.write_all(&packet).await.is_err()
                {
                    break;
                }
            }
        } else {
            let _ = tokio::io::copy(&mut requests, &mut server_in).await;
        }
        let _ = server_in.shutdown().await;
    });
    tokio::spawn(async move {
        while let Ok(len) = replies.read_u32().await {
            let mut packet = vec![0; len as usize];
            if replies.read_exact(&mut packet).await.is_err()
                || send
                    .send((tokio::time::Instant::now() + delay, packet))
                    .await
                    .is_err()
            {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some((ready, packet)) = queue.recv().await {
            tokio::time::sleep_until(ready).await;
            if let Some(trace) = &trace {
                if packet.len() >= 5 && packet[0] == 101 {
                    trace
                        .lock()
                        .unwrap()
                        .pending
                        .remove(&u32::from_be_bytes(packet[1..5].try_into().unwrap()));
                }
            }
            if client_out.write_u32(packet.len() as u32).await.is_err()
                || client_out.write_all(&packet).await.is_err()
            {
                break;
            }
        }
        let _ = client_out.shutdown().await;
    });
    (client, server)
}

#[tokio::test]
async fn archive_write_windows_are_bounded_and_drained_before_close() {
    let old = vec![7; 22 * 32 * 1024];
    let new = vec![9; old.len()];
    for failure in [None, Some("stage write"), Some("backup write")] {
        let trace = Arc::new(Mutex::new(WriteTrace::default()));
        let s = Fixture::new(
            Node::new(&old, 0o640, 11, 22),
            Options {
                posix: true,
                reply_latency: Some(Duration::from_millis(25)),
                write_trace: Some(trace.clone()),
                fail: failure
                    .map(|step| (step, StatusCode::PermissionDenied))
                    .into_iter()
                    .collect(),
                ..Options::default()
            },
        );
        let (result, _) = s.save(TARGET, &old, &new, Confirmations::default()).await;
        let trace = trace.lock().unwrap();
        assert!(!trace.closed_early);
        assert!(trace.pending.is_empty());
        assert_eq!(
            trace.windows.len(),
            if failure == Some("stage write") { 1 } else { 2 }
        );
        for &peak in &trace.windows {
            assert!((2..=16).contains(&peak), "WRITE window: {peak}");
        }
        let disk = s.disk.lock().unwrap();
        if let Some(step) = failure {
            assert!(matches!(result, Outcome::Failed { .. }), "{result:?}");
            assert_eq!(disk.files[TARGET].data, old);
            assert_eq!(disk.files.len(), 1);
            assert!(disk.steps.iter().filter(|&&entry| entry == step).count() <= 16);
        } else {
            let backup = saved(result);
            assert_eq!(disk.files[TARGET].data, new);
            assert_eq!(disk.files[&backup].data, old);
        }
    }
}

#[tokio::test]
#[ignore = "opt-in 48 MiB latency benchmark"]
async fn save_48_mib_with_40_ms_round_trip() {
    let size = 48 * 1024 * 1024;
    let old = vec![7; size];
    let new = vec![9; size];
    let s = Fixture::new(
        Node::new(&old, 0o640, 11, 22),
        Options {
            posix: true,
            reply_latency: Some(std::time::Duration::from_millis(40)),
            ..Options::default()
        },
    );
    let start = std::time::Instant::now();
    let backup = saved(s.save(TARGET, &old, &new, Confirmations::default()).await.0);
    let elapsed = start.elapsed();
    let disk = s.disk.lock().unwrap();
    assert_eq!(disk.files[TARGET].data, new);
    assert_eq!(disk.files[&backup].data, old);
    assert_eq!(disk.read_bytes, 8 * size);
    assert_eq!(disk.written_bytes, 2 * size);
    println!(
        "48 MiB, 40 ms RTT, 32 KiB chunks: {:?}; {} full reads, {} full writes",
        elapsed,
        disk.read_bytes / size,
        disk.written_bytes / size
    );
}

#[tokio::test]
async fn verification_reassembles_short_replies_and_refuses_early_eof() {
    let old = vec![7; 3 * 32 * 1024 + 13];
    let new = vec![9; old.len()];
    for early in [false, true] {
        let s = Fixture::new(
            Node::new(&old, 0o640, 11, 22),
            Options {
                posix: true,
                short_read_limit: Some(17 * 1024),
                original_eof_after: early.then_some(24 * 1024),
                ..Options::default()
            },
        );
        let (outcome, _) = s.save(TARGET, &old, &new, Confirmations::default()).await;
        if early {
            assert!(matches!(outcome, Outcome::Uncertain { .. }), "{outcome:?}");
            assert_original_only(&s, &old);
            assert!(!s.disk.lock().unwrap().steps.contains(&"stage open"));
        } else {
            let backup = saved(outcome);
            let disk = s.disk.lock().unwrap();
            assert_eq!(disk.files[TARGET].data, new);
            assert_eq!(disk.files[&backup].data, old);
        }
    }
}

#[tokio::test]
async fn destination_changed_during_stage_mode_survives() {
    let s = fixture(true);
    s.disk.lock().unwrap().options.tamper_at = Some(("stage mode", "destination"));
    let (outcome, _) = s
        .save(TARGET, ORIGINAL, NEW, Confirmations::default())
        .await;
    assert!(
        matches!(
            outcome,
            Outcome::RemoteChanged { .. } | Outcome::Uncertain { .. }
        ),
        "{outcome:?}"
    );
    let disk = s.disk.lock().unwrap();
    assert!(!disk.steps.contains(&"publish"));
    assert_eq!(
        disk.files[TARGET].data,
        [ORIGINAL[0] ^ 1, ORIGINAL[1], ORIGINAL[2]]
    );
    assert!(disk
        .files
        .iter()
        .any(|(path, file)| backup(path) && file.data == ORIGINAL));
}

#[tokio::test]
async fn permission_preview_never_grants_excluded_users_access() {
    for (mode, uid, gid, forbidden) in [(0o604, 11, 44, 0o004), (0o044, 33, 22, 0o044)] {
        let s = Fixture::new(
            Node::new(ORIGINAL, mode, uid, gid),
            Options {
                posix: true,
                fail: vec![("owner", StatusCode::PermissionDenied)],
                ..Options::default()
            },
        );
        let (outcome, _) = s
            .save(TARGET, ORIGINAL, NEW, Confirmations::default())
            .await;
        let Outcome::MetadataNotPreserved { change, .. } = outcome else {
            panic!("{outcome:?}")
        };
        let disk = s.disk.lock().unwrap();
        assert!(
            disk.applied_modes
                .iter()
                .all(|(_, applied)| applied & forbidden == 0),
            "applied: {:?}",
            disk.applied_modes
        );
        assert_eq!(
            (change.file.mode & forbidden, change.backup.mode & forbidden),
            (0, 0)
        );
        assert_eq!(
            (disk.files.len(), disk.files[TARGET].data.as_slice()),
            (1, ORIGINAL)
        );
    }
}

#[tokio::test]
async fn missing_identity_cannot_be_confirmed() {
    let s = fixture(true);
    s.disk.lock().unwrap().options.hide_identity = true;
    let (outcome, _) = s
        .save(TARGET, ORIGINAL, NEW, Confirmations::default())
        .await;
    let Outcome::MetadataNotPreserved {
        change,
        can_confirm,
        ..
    } = outcome
    else {
        panic!("{outcome:?}")
    };
    let (retry, _) = s
        .save(
            TARGET,
            ORIGINAL,
            NEW,
            Confirmations {
                allow_metadata_change: Some(change),
                ..Confirmations::default()
            },
        )
        .await;
    assert!(
        matches!(
            retry,
            Outcome::MetadataNotPreserved {
                can_confirm: false,
                ..
            }
        ),
        "retry: {retry:?}"
    );
    assert!(!can_confirm);
    assert_original_only(&s, ORIGINAL);
    assert!(!s.disk.lock().unwrap().steps.contains(&"publish"));
}

#[tokio::test]
async fn cleanup_budgets_three_slow_but_valid_reads_for_large_files() {
    let bytes = vec![7; 48 * 1024 * 1024];
    let s = Fixture::new(
        Node::new(&bytes, 0o640, 11, 44),
        Options {
            posix: true,
            seconds_per_read: 50,
            fail: vec![("owner", StatusCode::PermissionDenied)],
            ..Options::default()
        },
    );
    let (outcome, _) = s
        .save(TARGET, &bytes, &bytes, Confirmations::default())
        .await;
    assert!(
        matches!(
            outcome,
            Outcome::MetadataNotPreserved {
                can_confirm: true,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_original_only(&s, &bytes);
    let disk = s.disk.lock().unwrap();
    // Metadata refusal occurs before the final prepare read. Cleanup's
    // destination read is therefore the second open of the destination.
    assert_eq!(
        &disk.steps[disk.steps.len() - 2..],
        ["second read", "remove backup"]
    );
    assert_eq!(disk.read_bytes, 7 * bytes.len());
    assert_eq!(disk.clock.load(Ordering::Relaxed), 7 * 50);
    assert!(disk.steps.contains(&"remove stage"));
}

#[tokio::test]
async fn destination_stamp_is_rechecked_after_reading_published_backup() {
    let s = fixture(true);
    s.disk
        .lock()
        .unwrap()
        .options
        .touch_dest_during_post_backup_read = true;
    let (outcome, _) = s
        .save(TARGET, ORIGINAL, NEW, Confirmations::default())
        .await;
    let Outcome::Uncertain { paths, .. } = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(paths.destination, TARGET);
    let disk = s.disk.lock().unwrap();
    assert_eq!(disk.files[TARGET].data, NEW);
    assert_eq!(disk.files[paths.backup.as_ref().unwrap()].data, ORIGINAL);
}

#[tokio::test]
async fn link_moving_during_second_read_or_after_rename_is_not_a_save() {
    for when in ["resolve", "second read", "after publish"] {
        let s = fixture(true);
        {
            let mut disk = s.disk.lock().unwrap();
            disk.options.move_link_at = Some(when);
            disk.files
                .insert(NEXT_TARGET.into(), Node::new(b"alt", 0o640, 11, 22));
        }
        let confirmed = Confirmations {
            allow_remote_change: Some(hash(if when == "resolve" { b"alt" } else { ORIGINAL })),
            ..Confirmations::default()
        };
        let (outcome, _) = s
            .save_opened_at(LINK, Some(TARGET), ORIGINAL, NEW, confirmed)
            .await;
        if when != "after publish" {
            let Outcome::RemoteChanged {
                sha256,
                link_moved: true,
                backup_path: None,
                ..
            } = outcome
            else {
                panic!("{outcome:?}")
            };
            assert_eq!(sha256, Some(hash(b"alt")));
            assert_eq!(s.disk.lock().unwrap().files[TARGET].data, ORIGINAL);
        } else {
            let Outcome::Uncertain { paths, .. } = outcome else {
                panic!("{outcome:?}")
            };
            assert_eq!(paths.destination, TARGET);
            assert_eq!(paths.current_link_target.as_deref(), Some(NEXT_TARGET));
            let disk = s.disk.lock().unwrap();
            assert_eq!(disk.files[TARGET].data, NEW);
            assert_eq!(disk.files[paths.backup.as_ref().unwrap()].data, ORIGINAL);
        }
        assert_eq!(s.disk.lock().unwrap().files[NEXT_TARGET].data, b"alt");
    }
}

#[tokio::test]
async fn confirmed_owner_failure_must_not_publish_two_sealed_files() {
    let s = Fixture::new(
        Node::new(ORIGINAL, 0o640, 33, 44),
        Options {
            posix: true,
            fail: ["owner", "stage mode", "backup mode"]
                .into_iter()
                .map(|step| (step, StatusCode::PermissionDenied))
                .collect(),
            ..Options::default()
        },
    );
    let sealed = SavedMetadata {
        uid: Some(11),
        gid: Some(22),
        mode: 0,
    };
    let change = MetadataChange {
        file: sealed,
        backup: sealed,
    };
    let confirmed = Confirmations {
        allow_metadata_change: Some(change),
        ..Confirmations::default()
    };
    let (outcome, _) = s.save(TARGET, ORIGINAL, NEW, confirmed).await;
    assert!(
        matches!(outcome, Outcome::MetadataNotPreserved { change: observed, can_confirm: false, .. } if observed == change),
        "{outcome:?}"
    );
    assert_original_only(&s, ORIGINAL);
}

#[tokio::test]
async fn owner_and_mode_rejections_require_explicit_confirmation() {
    for posix in [true, false] {
        for denied in ["seal", "owner", "stage mode"] {
            let same_user = denied == "stage mode";
            let (uid, gid) = if same_user { (11, 22) } else { (33, 44) };
            let mode = if same_user { 0o755 } else { 0o6755 };
            let original = SavedMetadata {
                uid: Some(uid),
                gid: Some(gid),
                mode,
            };
            let s = Fixture::new(
                Node::new(ORIGINAL, mode, uid, gid),
                Options {
                    posix,
                    no_replace: true,
                    fail: vec![(denied, StatusCode::PermissionDenied)],
                    ..Options::default()
                },
            );
            let (outcome, _) = s
                .save(TARGET, ORIGINAL, NEW, Confirmations::default())
                .await;
            let Outcome::MetadataNotPreserved {
                path,
                detail,
                change,
                can_confirm: true,
            } = outcome
            else {
                panic!("{outcome:?}")
            };
            assert_eq!(path, TARGET);
            assert_eq!(
                change.file,
                SavedMetadata {
                    uid: Some(11),
                    gid: Some(22),
                    mode: if same_user { 0o600 } else { 0o705 }
                }
            );
            assert_eq!(
                change.backup,
                if posix && !same_user {
                    change.file
                } else {
                    original
                }
            );
            if same_user {
                assert!(detail.contains("owner less access"));
            }
            assert_original_only(&s, ORIGINAL);
            let confirmation = Confirmations {
                allow_metadata_change: Some(change),
                ..Confirmations::default()
            };
            {
                let mut disk = s.disk.lock().unwrap();
                disk.options.fail.clear();
            }
            let (retry, _) = s.save(TARGET, ORIGINAL, NEW, confirmation).await;
            assert!(
                matches!(retry, Outcome::MetadataNotPreserved { change: observed, can_confirm: true, .. } if observed.file == original && observed.backup == original),
                "{retry:?}"
            );
            assert_original_only(&s, ORIGINAL);
            s.disk
                .lock()
                .unwrap()
                .options
                .fail
                .push((denied, StatusCode::PermissionDenied));
            let backup = saved(s.save(TARGET, ORIGINAL, NEW, confirmation).await.0);
            let disk = s.disk.lock().unwrap();
            assert_eq!(disk.files[&backup].data, ORIGINAL);
            for (node, accepted) in [
                (&disk.files[TARGET], change.file),
                (&disk.files[&backup], change.backup),
            ] {
                assert_eq!(
                    (Some(node.uid), Some(node.gid), node.mode & 0o7777),
                    (accepted.uid, accepted.gid, accepted.mode)
                );
            }
        }
    }
}

fn assert_original_only(s: &Fixture, expected: &[u8]) {
    let disk = s.disk.lock().unwrap();
    assert_eq!(disk.files[TARGET].data, expected);
    assert_eq!(disk.files.len(), 1, "left files: {:?}", disk.files);
}

#[tokio::test]
async fn rejected_steps_never_publish_or_leave_incomplete_files() {
    for (step, code) in [
        ("resolve", StatusCode::PermissionDenied),
        ("original open", StatusCode::PermissionDenied),
        ("original read", StatusCode::Failure),
        ("stage open", StatusCode::PermissionDenied),
        ("stage write", StatusCode::Failure),
        ("stage read", StatusCode::Failure),
        ("stage close", StatusCode::Failure),
        ("backup open", StatusCode::PermissionDenied),
        ("backup write", StatusCode::Failure),
        ("backup read", StatusCode::Failure),
        ("backup mode", StatusCode::PermissionDenied),
        ("backup close", StatusCode::Failure),
        ("second open", StatusCode::PermissionDenied),
        ("second read", StatusCode::Failure),
        ("publish", StatusCode::PermissionDenied),
    ] {
        let s = fixture(true);
        s.disk.lock().unwrap().options.fail = vec![(step, code)];
        let (outcome, progress) = s
            .save(TARGET, ORIGINAL, NEW, Confirmations::default())
            .await;
        if ["stage read", "backup read"].contains(&step) {
            let Outcome::Uncertain { paths, .. } = outcome else {
                panic!("{step}: {outcome:?}")
            };
            let disk = s.disk.lock().unwrap();
            assert_eq!(disk.files[TARGET].data, ORIGINAL);
            assert!(!disk.steps.contains(&"publish"));
            let unreadable = if step == "stage read" {
                paths.temporary
            } else {
                paths.backup
            };
            assert!(disk.files.contains_key(unreadable.as_ref().unwrap()));
            continue;
        }
        assert!(
            matches!(outcome, Outcome::Failed { ref path, .. } | Outcome::MetadataNotPreserved { ref path, .. } if path == TARGET),
            "{step}: {outcome:?}"
        );
        assert!(s.disk.lock().unwrap().steps.contains(&step));
        if step == "stage write" {
            assert!(matches!(
                outcome,
                Outcome::Failed {
                    kind: FailureKind::Other,
                    ..
                }
            ));
            assert!(progress.is_empty(), "rejected write credited");
        }
        assert_original_only(&s, ORIGINAL);
    }
    let s = fixture(true);
    s.disk.lock().unwrap().options.short_write = true;
    assert!(matches!(
        s.save(TARGET, ORIGINAL, NEW, Confirmations::default())
            .await
            .0,
        Outcome::Failed { .. }
    ));
    assert_original_only(&s, ORIGINAL);
}

#[tokio::test]
async fn cancellation_cleans_artifacts_until_publication_then_ignores_it() {
    for step in [
        "resolve",
        "original open",
        "original read",
        "stage open",
        "stage write",
        "stage read",
        "seal",
        "owner",
        "stage mode",
        "stage close",
        "backup open",
        "backup write",
        "backup read",
        "backup mode",
        "backup close",
        "second open",
        "second read",
    ] {
        let s = fixture(true);
        {
            let mut disk = s.disk.lock().unwrap();
            disk.files.get_mut(TARGET).unwrap().uid = 33;
            disk.options.cancel_at = Some(step);
        }
        assert_eq!(
            s.save(TARGET, ORIGINAL, NEW, Confirmations::default())
                .await
                .0,
            Outcome::Cancelled {
                path: TARGET.into(),
                backup_path: None,
            },
            "{step}"
        );
        assert_original_only(&s, ORIGINAL);
    }
    for (posix, step) in [
        (true, "publish"),
        (false, "move to backup"),
        (false, "publish"),
    ] {
        let s = fixture(posix);
        s.disk.lock().unwrap().options.cancel_at = Some(step);
        let backup = saved(
            s.save(TARGET, ORIGINAL, NEW, Confirmations::default())
                .await
                .0,
        );
        let disk = s.disk.lock().unwrap();
        assert_eq!(disk.files[TARGET].data, NEW);
        assert_eq!(disk.files[&backup].data, ORIGINAL);
    }
}

#[tokio::test]
async fn a_single_read_failure_of_the_moved_backup_restores_the_original() {
    let fixture = Fixture::new(
        Node::new(ORIGINAL, 0o640, 11, 22),
        Options {
            no_replace: true,
            fail_once: Some(("backup read", StatusCode::Failure)),
            ..Options::default()
        },
    );
    let result = fixture
        .save(TARGET, ORIGINAL, NEW, Confirmations::default())
        .await
        .0;
    assert!(matches!(result, Outcome::Failed { .. }), "{result:?}");
    let disk = fixture.disk.lock().unwrap();
    assert_eq!(disk.files.len(), 1);
    assert_eq!(disk.files[TARGET].data, ORIGINAL);
    assert!(disk.steps.contains(&"move to backup"));
    assert!(disk.steps.contains(&"restore"));
    assert!(!disk.steps.contains(&"publish"));
}

#[tokio::test]
async fn fallback_restores_original_or_reports_its_exact_recovery_path() {
    for scenario in [
        "move to backup",
        "restore works",
        "restore fails",
        "unknown server",
    ] {
        let s = fixture(false);
        {
            let mut disk = s.disk.lock().unwrap();
            disk.options.no_replace = scenario != "unknown server";
            disk.options.fail = if scenario == "move to backup" {
                vec![(scenario, StatusCode::PermissionDenied)]
            } else {
                vec![("publish", StatusCode::PermissionDenied)]
            };
            if scenario == "restore fails" {
                disk.options
                    .fail
                    .push(("restore", StatusCode::PermissionDenied));
            }
        }
        let (outcome, _) = s
            .save(TARGET, ORIGINAL, NEW, Confirmations::default())
            .await;
        if scenario == "restore fails" {
            let Outcome::Uncertain { paths, .. } = outcome else {
                panic!("{outcome:?}")
            };
            let disk = s.disk.lock().unwrap();
            assert_eq!(paths.destination, TARGET);
            assert_eq!(disk.files.len(), 1);
            assert_eq!(disk.files[paths.backup.as_ref().unwrap()].data, ORIGINAL);
        } else {
            assert!(
                matches!(outcome, Outcome::Failed { .. }),
                "{scenario}: {outcome:?}"
            );
            assert_original_only(&s, ORIGINAL);
            if scenario == "unknown server" {
                assert_eq!(s.disk.lock().unwrap().steps, ["resolve"]);
            }
        }
    }
}

#[tokio::test]
async fn lost_first_rename_checks_both_names_before_restoring_or_reporting_backup() {
    let s = fixture(false);
    s.disk.lock().unwrap().options.lose_reply = Some("move to backup");
    let (outcome, _) = s
        .save(TARGET, ORIGINAL, NEW, Confirmations::default())
        .await;
    assert!(s.disk.lock().unwrap().steps.contains(&"backup read"));
    assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
    assert_original_only(&s, ORIGINAL);
}

#[tokio::test]
async fn lost_rename_reply_requires_reading_destination_and_unresolved_cleanup_reports_paths() {
    for posix in [true, false] {
        for unreadable in [false, true] {
            let s = fixture(posix);
            {
                let mut disk = s.disk.lock().unwrap();
                disk.options.lose_reply = Some("publish");
                if unreadable {
                    disk.options.fail = vec![("destination read", StatusCode::ConnectionLost)];
                }
            }
            let (outcome, _) = s
                .save(TARGET, ORIGINAL, NEW, Confirmations::default())
                .await;
            let backup = if unreadable {
                let Outcome::Uncertain { paths, .. } = outcome else {
                    panic!("{outcome:?}")
                };
                assert_eq!(paths.destination, TARGET);
                paths.backup.unwrap()
            } else {
                saved(outcome)
            };
            let disk = s.disk.lock().unwrap();
            assert!(disk.steps.contains(&"destination read"));
            assert_eq!(disk.files[TARGET].data, NEW);
            assert_eq!(disk.files[&backup].data, ORIGINAL);
        }
    }
    for failed_cleanup in ["remove stage", "remove backup"] {
        let s = fixture(true);
        s.disk.lock().unwrap().options.fail = vec![
            ("publish", StatusCode::PermissionDenied),
            (failed_cleanup, StatusCode::ConnectionLost),
        ];
        let (outcome, _) = s
            .save(TARGET, ORIGINAL, NEW, Confirmations::default())
            .await;
        let Outcome::Uncertain { paths, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(paths.destination, TARGET);
        let disk = s.disk.lock().unwrap();
        assert_eq!(disk.files.len(), 2);
        assert_eq!(disk.files[TARGET].data, ORIGINAL);
        if failed_cleanup == "remove stage" {
            assert_eq!(disk.files[paths.temporary.as_ref().unwrap()].data, NEW);
        } else {
            assert_eq!(disk.files[paths.backup.as_ref().unwrap()].data, ORIGINAL);
        }
    }
}

#[tokio::test]
async fn broken_transport_reports_recovery_paths_and_never_publishes_partial_content() {
    for (posix, step) in [
        (true, "resolve"),
        (true, "original read"),
        (true, "stage open"),
        (true, "stage write"),
        (true, "stage read"),
        (true, "stage mode"),
        (true, "stage close"),
        (true, "backup open"),
        (true, "backup write"),
        (true, "backup read"),
        (true, "backup mode"),
        (true, "backup close"),
        (true, "second read"),
        (true, "publish"),
        (true, "remove stage"),
        (true, "remove backup"),
        (false, "move to backup"),
        (false, "publish"),
        (false, "restore"),
    ] {
        let s = fixture(posix);
        {
            let mut disk = s.disk.lock().unwrap();
            disk.options.disconnect_at = Some(step);
            if ["remove stage", "remove backup", "restore"].contains(&step) {
                disk.options
                    .fail
                    .push(("publish", StatusCode::PermissionDenied));
            }
        }
        let (outcome, _) = s
            .save(TARGET, ORIGINAL, NEW, Confirmations::default())
            .await;
        let disk = s.disk.lock().unwrap();
        assert!(disk.steps.contains(&step), "{step}: {outcome:?}");
        if matches!(step, "resolve" | "original read") {
            assert!(
                matches!(outcome, Outcome::Failed { ref path, .. } if path == TARGET),
                "{step}: {outcome:?}"
            );
            assert_eq!(disk.files.len(), 1);
        } else {
            let Outcome::Uncertain { paths, .. } = outcome else {
                panic!("{step}: {outcome:?}")
            };
            assert_eq!(paths.destination, TARGET);
            for path in disk.files.keys().filter(|path| path.as_str() != TARGET) {
                let reported = if backup(path) {
                    &paths.backup
                } else {
                    &paths.temporary
                };
                assert_eq!(reported.as_ref(), Some(path), "{step}");
            }
        }
        match disk.files.get(TARGET).map(|file| file.data.as_slice()) {
            None => assert_eq!(step, "move to backup"),
            Some(NEW) => assert_eq!(step, "publish"),
            Some(ORIGINAL) => {}
            other => panic!("{step}: partial destination {other:?}"),
        }
        assert!(disk
            .files
            .iter()
            .any(|(path, node)| (path == TARGET || backup(path)) && node.data == ORIGINAL));
    }
}

#[tokio::test]
async fn exclusive_names_keep_an_existing_backup_and_two_immediate_saves() {
    for posix in [true, false] {
        let s = fixture(posix);
        s.disk.lock().unwrap().options.collide = true;
        let first = saved(
            s.save(TARGET, ORIGINAL, NEW, Confirmations::default())
                .await
                .0,
        );
        let second = saved(
            s.save(TARGET, NEW, b"third", Confirmations::default())
                .await
                .0,
        );
        assert_ne!(first, second);
        let disk = s.disk.lock().unwrap();
        assert_eq!(disk.files.len(), 4);
        assert_eq!(disk.files[TARGET].data, b"third");
        assert_eq!(disk.files[&first].data, ORIGINAL);
        assert_eq!(disk.files[&second].data, NEW);
        assert_eq!(
            disk.files[disk.collision.as_ref().unwrap()].data,
            b"pre-existing"
        );
    }
}

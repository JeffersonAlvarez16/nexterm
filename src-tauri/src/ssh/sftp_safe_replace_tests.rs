use super::overwrite_tests::Server;
use super::safe_replace::{replace, Confirmations, FailureKind, Outcome, Replacement, MAX_BYTES};
use russh_sftp::protocol::*;
use std::{
    collections::HashMap,
    io,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio_util::sync::CancellationToken;

const TARGET: &str = "/target/app.jar";
const LINK: &str = "/target/link.jar";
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
    cancel_at: Option<&'static str>,
    lose_reply: Option<&'static str>,
    disconnect_at: Option<&'static str>,
    change_at_second: bool,
    short_write: bool,
    collide: bool,
    oversize: bool,
}

struct Disk {
    files: HashMap<String, Node>,
    steps: Vec<&'static str>,
    original_opens: usize,
    collision: Option<String>,
    options: Options,
    disconnected: Arc<AtomicBool>,
}

impl Disk {
    fn step(&mut self, name: &'static str, cancel: &CancellationToken) -> Result<(), StatusCode> {
        self.steps.push(name);
        if self.options.cancel_at == Some(name) {
            cancel.cancel();
        }
        if self.options.disconnect_at == Some(name) {
            self.disconnected.store(true, Ordering::Relaxed);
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
        let (client, server) = tokio::io::duplex(64 * 1024);
        let handler = Server::for_save(self.clone());
        // Each save gets its own channel. Only the files persist between saves.
        let disconnected = {
            let mut disk = self.disk.lock().unwrap();
            disk.original_opens = 0;
            disk.disconnected = Arc::default();
            disk.disconnected.clone()
        };
        russh_sftp::server::run(Disconnect(server, disconnected), handler).await;
        let mut confirmed = Vec::new();
        let result = replace(
            client,
            Replacement {
                path,
                opened,
                new,
                confirmations,
            },
            |n| confirmed.push(n),
            &self.cancel,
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
            files: vec![File::dummy(if path == LINK { TARGET.into() } else { path })],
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
                uid: Some(file.uid),
                gid: Some(file.gid),
                size: Some(if path == TARGET && disk.options.oversize {
                    MAX_BYTES as u64 + 1
                } else {
                    file.data.len() as u64
                }),
                atime: Some(1),
                mtime: Some(1),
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
        let data = &disk.files.get(path).ok_or(StatusCode::NoSuchFile)?.data;
        let offset = offset as usize;
        if offset >= data.len() {
            return Err(StatusCode::Eof);
        }
        Ok(Data {
            id,
            data: data[offset..(offset + len as usize).min(data.len())].to_vec(),
        })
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
        assert_eq!(offset as usize, file.data.len());
        file.data.extend_from_slice(&bytes);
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

#[tokio::test]
async fn confirmations_never_authorize_a_second_change_and_backup_the_current_file() {
    for posix in [true, false] {
        let s = fixture(posix);
        let changed = Outcome::RemoteChanged {
            path: TARGET.into(),
        };
        let (outcome, progress) = s
            .save(TARGET, b"stale", NEW, Confirmations::default())
            .await;
        assert_eq!(outcome, changed);
        assert!(progress.is_empty());
        assert_original_only(&s, ORIGINAL);
        let confirm = Confirmations {
            allow_remote_change: true,
            ..Confirmations::default()
        };
        let backup = saved(s.save(TARGET, b"stale", NEW, confirm).await.0);
        assert_eq!(s.disk.lock().unwrap().files[&backup].data, ORIGINAL);
        let s = fixture(posix);
        s.disk.lock().unwrap().options.change_at_second = true;
        assert_eq!(s.save(TARGET, ORIGINAL, NEW, confirm).await.0, changed);
        assert_original_only(&s, b"NOW");
    }
}

#[tokio::test]
async fn owner_and_mode_rejections_require_explicit_confirmation() {
    for posix in [true, false] {
        for denied in ["seal", "owner", "stage mode"] {
            let s = Fixture::new(
                Node::new(ORIGINAL, 0o755, 33, 44),
                Options {
                    posix,
                    fail: vec![(denied, StatusCode::PermissionDenied)],
                    ..Options::default()
                },
            );
            let (outcome, _) = s
                .save(TARGET, ORIGINAL, NEW, Confirmations::default())
                .await;
            assert!(
                matches!(outcome, Outcome::MetadataNotPreserved { ref path, .. } if path == TARGET),
                "{outcome:?}"
            );
            assert_original_only(&s, ORIGINAL);
            let confirmation = Confirmations {
                allow_metadata_change: true,
                ..Confirmations::default()
            };
            let backup = saved(s.save(TARGET, ORIGINAL, NEW, confirmation).await.0);
            let disk = s.disk.lock().unwrap();
            assert_eq!(
                disk.files[TARGET].mode & 0o7777,
                if denied == "stage mode" { 0 } else { 0o755 }
            );
            assert_eq!(
                disk.files[TARGET].uid,
                if denied == "stage mode" { 33 } else { 11 }
            );
            assert_eq!(disk.files[&backup].data, ORIGINAL);
            assert_eq!(disk.files[&backup].mode & 0o7777, 0o755);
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
        assert!(
            matches!(outcome, Outcome::Failed { ref path, .. } | Outcome::MetadataNotPreserved { ref path, .. } if path == TARGET),
            "{step}: {outcome:?}"
        );
        assert!(s.disk.lock().unwrap().steps.contains(&step));
        if step == "stage write" {
            assert!(matches!(
                outcome,
                Outcome::Failed {
                    kind: FailureKind::PermissionOrSpace,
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
                path: TARGET.into()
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
        if ["restore fails", "unknown server"].contains(&scenario) {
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
        }
    }
}

#[tokio::test]
async fn lost_first_rename_checks_both_names_before_restoring_or_reporting_backup() {
    for can_restore in [true, false] {
        let s = fixture(false);
        {
            let mut disk = s.disk.lock().unwrap();
            disk.options.no_replace = can_restore;
            disk.options.lose_reply = Some("move to backup");
        }
        let (outcome, _) = s
            .save(TARGET, ORIGINAL, NEW, Confirmations::default())
            .await;
        assert!(s.disk.lock().unwrap().steps.contains(&"backup read"));
        if can_restore {
            assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
            assert_original_only(&s, ORIGINAL);
        } else {
            let Outcome::Uncertain { paths, .. } = outcome else {
                panic!("{outcome:?}")
            };
            assert_eq!(paths.destination, TARGET);
            let disk = s.disk.lock().unwrap();
            assert_eq!(disk.files.len(), 1);
            assert_eq!(disk.files[paths.backup.as_ref().unwrap()].data, ORIGINAL);
        }
    }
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

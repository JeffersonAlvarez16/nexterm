use super::*;
use russh_sftp::{protocol::*, server::Handler};
use std::collections::HashMap;

const DESTINATION: &str = "/target/report";

#[derive(Default)]
struct Disk {
    files: HashMap<String, Vec<u8>>,
    actions: Vec<&'static str>,
}

pub(super) struct Server {
    disk: Arc<Mutex<Disk>>,
    save: Option<super::safe_replace_tests::Fixture>,
    fail_publish: bool,
    fail_restore: bool,
    occupy_on_rejected_publish: bool,
    occupy_on_restore: bool,
    no_replace: bool,
    posix: bool,
    replace_stage: bool,
    replace_backup: bool,
    cancel_after_backup: Option<CancellationToken>,
    hold_backup: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
    reject_write: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
}

impl Server {
    fn new(disk: Arc<Mutex<Disk>>) -> Self {
        Self {
            disk,
            save: None,
            fail_publish: false,
            fail_restore: false,
            occupy_on_rejected_publish: false,
            occupy_on_restore: false,
            no_replace: false,
            posix: false,
            replace_stage: false,
            replace_backup: false,
            cancel_after_backup: None,
            hold_backup: None,
            reject_write: None,
        }
    }

    pub(super) fn for_save(save: super::safe_replace_tests::Fixture) -> Self {
        let mut server = Self::new(Arc::new(Mutex::new(Disk::default())));
        (server.posix, server.no_replace) = save.capabilities();
        server.save = Some(save);
        server
    }
}

fn attrs(id: u32, size: usize, modified: u32, permissions: u32) -> Attrs {
    Attrs {
        id,
        attrs: FileAttributes {
            size: Some(size as u64),
            permissions: Some(permissions),
            atime: Some(modified),
            mtime: Some(modified),
            ..FileAttributes::empty()
        },
    }
}

impl Handler for Server {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        let mut reply = Version::new();
        if self.posix {
            reply
                .extensions
                .insert("posix-rename@openssh.com".into(), "1".into());
        }
        if self.no_replace {
            reply
                .extensions
                .insert("hardlink@openssh.com".into(), "1".into());
        }
        Ok(reply)
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        if let Some(save) = &self.save {
            return save.open(id, path, flags, attrs);
        }
        let mut disk = self.disk.lock().unwrap();
        if flags.contains(OpenFlags::EXCLUDE) && disk.files.contains_key(&path) {
            return Err(StatusCode::Failure);
        }
        disk.files.insert(path.clone(), Vec::new());
        disk.actions.push("open");
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }

    async fn write(
        &mut self,
        _: u32,
        path: russh_sftp::protocol::SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        if let Some(save) = &self.save {
            return save.write(std::str::from_utf8(path.as_bytes()).unwrap(), offset, data);
        }
        if let Some((waiting, release)) = self.reject_write.take() {
            waiting.send(()).unwrap();
            release.await.unwrap();
            self.disk.lock().unwrap().actions.push("write failed");
            return Err(StatusCode::PermissionDenied);
        }
        let mut disk = self.disk.lock().unwrap();
        let file = disk
            .files
            .get_mut(std::str::from_utf8(path.as_bytes()).unwrap())
            .unwrap();
        assert_eq!(offset, file.len() as u64);
        file.extend(data);
        disk.actions.push("write");
        Err(StatusCode::Ok)
    }

    async fn close(
        &mut self,
        _: u32,
        path: russh_sftp::protocol::SftpHandle,
    ) -> Result<Status, StatusCode> {
        if let Some(save) = &self.save {
            return save.close(std::str::from_utf8(path.as_bytes()).unwrap());
        }
        let mut disk = self.disk.lock().unwrap();
        disk.actions.push("close");
        if self.replace_stage {
            disk.files.insert(
                String::from_utf8(path.into_bytes()).unwrap(),
                b"bad".to_vec(),
            );
        }
        Err(StatusCode::Ok)
    }

    async fn fstat(
        &mut self,
        id: u32,
        path: russh_sftp::protocol::SftpHandle,
    ) -> Result<Attrs, StatusCode> {
        if let Some(save) = &self.save {
            return save.attrs(id, std::str::from_utf8(path.as_bytes()).unwrap(), false);
        }
        let disk = self.disk.lock().unwrap();
        let file = disk
            .files
            .get(std::str::from_utf8(path.as_bytes()).unwrap())
            .ok_or(StatusCode::NoSuchFile)?;
        Ok(attrs(id, file.len(), 1, 0o100600))
    }

    async fn mkdir(
        &mut self,
        _: u32,
        path: String,
        _: FileAttributes,
    ) -> Result<Status, StatusCode> {
        assert_eq!(path, "/target");
        Err(StatusCode::Failure)
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        if path == "/target" {
            return Ok(attrs(id, 0, 1, 0o40755));
        }
        self.lstat(id, path).await
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        self.save
            .as_ref()
            .ok_or(StatusCode::OpUnsupported)?
            .realpath(id, path)
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        self.save.as_ref().ok_or(StatusCode::OpUnsupported)?.read(
            id,
            std::str::from_utf8(handle.as_bytes()).unwrap(),
            offset,
            len,
        )
    }

    async fn fsetstat(
        &mut self,
        _: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        self.save
            .as_ref()
            .ok_or(StatusCode::OpUnsupported)?
            .set_attrs(std::str::from_utf8(handle.as_bytes()).unwrap(), attrs)
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        if let Some(save) = &self.save {
            return save.attrs(id, &path, true);
        }
        let disk = self.disk.lock().unwrap();
        let file = disk.files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        let (modified, permissions) = match file.as_slice() {
            b"new" => (1, 0o100600),
            b"bad" => (2, 0o100600),
            b"bad backup" => (3, 0o120644),
            _ => (1, 0o100644),
        };
        Ok(attrs(id, file.len(), modified, permissions))
    }

    async fn rename(&mut self, _: u32, from: String, to: String) -> Result<Status, StatusCode> {
        let result = self.rename_now(&from, to);
        if from == DESTINATION && matches!(result, Err(StatusCode::Ok)) {
            if let Some((moved, release)) = self.hold_backup.take() {
                moved.send(()).unwrap();
                release.await.unwrap();
            }
        }
        result
    }

    async fn extended(
        &mut self,
        _: u32,
        extension: String,
        data: Vec<u8>,
    ) -> Result<Packet, StatusCode> {
        assert!(self.posix);
        assert_eq!(extension, "posix-rename@openssh.com");
        self.extended_now(data)
    }

    async fn remove(&mut self, _: u32, path: String) -> Result<Status, StatusCode> {
        self.remove_now(path)
    }
}

impl Server {
    fn rename_now(&mut self, from: &str, to: String) -> Result<Status, StatusCode> {
        if let Some(save) = &self.save {
            return Err(save.rename(from, &to, false));
        }
        let mut disk = self.disk.lock().unwrap();
        let (action, reject) = if from == DESTINATION {
            ("backup", false)
        } else if from.contains(".nexterm-backup-") {
            ("restore", self.fail_restore)
        } else {
            ("publish", self.fail_publish)
        };
        disk.actions.push(action);
        if action == "publish" && reject && self.occupy_on_rejected_publish {
            disk.files.insert(to.clone(), b"concurrent".to_vec());
        }
        if action == "restore" && self.occupy_on_restore {
            disk.files.insert(to.clone(), b"concurrent".to_vec());
        }
        if reject || ((action != "restore" || self.no_replace) && disk.files.contains_key(&to)) {
            return Err(StatusCode::PermissionDenied);
        }
        let data = disk.files.remove(from).ok_or(StatusCode::NoSuchFile)?;
        disk.files.insert(to, data);
        if action == "backup" {
            if let Some(cancel) = &self.cancel_after_backup {
                cancel.cancel();
            }
        } else if action == "publish" && self.replace_backup {
            let (_, contents) = disk
                .files
                .iter_mut()
                .find(|(path, _)| path.contains(".nexterm-backup-"))
                .unwrap();
            *contents = b"bad backup".to_vec();
        }
        Err(StatusCode::Ok)
    }

    fn extended_now(&mut self, data: Vec<u8>) -> Result<Packet, StatusCode> {
        let mut data = data.as_slice();
        let mut string = || {
            let length = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
            let value = std::str::from_utf8(&data[4..4 + length]).unwrap();
            data = &data[4 + length..];
            value
        };
        let (from, to) = (string(), string());
        assert!(data.is_empty());
        if let Some(save) = &self.save {
            return Err(save.rename(from, to, true));
        }
        assert_eq!(to, DESTINATION);
        let mut disk = self.disk.lock().unwrap();
        disk.actions.push("posix-rename");
        if self.fail_publish {
            return Err(StatusCode::PermissionDenied);
        }
        let payload = disk.files.remove(from).unwrap();
        assert!(disk.files.insert(to.into(), payload).is_some());
        Err(StatusCode::Ok)
    }

    fn remove_now(&mut self, path: String) -> Result<Status, StatusCode> {
        if let Some(save) = &self.save {
            return save.remove(&path);
        }
        let mut disk = self.disk.lock().unwrap();
        disk.files.remove(&path).ok_or(StatusCode::NoSuchFile)?;
        disk.actions.push(if path.contains(".nexterm-backup-") {
            "remove backup"
        } else {
            "remove stage"
        });
        Err(StatusCode::Ok)
    }
}

async fn exercise(
    configure: impl Fn(&mut Server, &CancellationToken),
) -> (Arc<Mutex<Disk>>, Result<(), AppError>) {
    exercise_upload(true, true, configure).await
}

async fn exercise_upload(
    with_bulk: bool,
    existing: bool,
    configure: impl Fn(&mut Server, &CancellationToken),
) -> (Arc<Mutex<Disk>>, Result<(), AppError>) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("upload");
    tokio::fs::write(&path, b"new").await.unwrap();
    let disk = Arc::new(Mutex::new(Disk::default()));
    if existing {
        disk.lock()
            .unwrap()
            .files
            .insert(DESTINATION.into(), b"old".to_vec());
    }
    let cancel = CancellationToken::new();
    let (client, server) = tokio::io::duplex(64 * 1024);
    let mut handler = Server::new(disk.clone());
    configure(&mut handler, &cancel);
    russh_sftp::server::run(server, handler).await;
    let sftp = SftpSession::new(client).await.unwrap();
    let bulk = if with_bulk {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let mut handler = Server::new(disk.clone());
        configure(&mut handler, &cancel);
        russh_sftp::server::run(server, handler).await;
        Some(BulkSession::initialize(client).await.unwrap())
    } else {
        None
    };
    let channel = Channel::new(|_| Ok(()));
    let progress = Progress::new(&channel, uuid::Uuid::nil(), 3);
    let result = upload_to_destination(
        &sftp,
        bulk.as_ref(),
        DESTINATION,
        tokio::fs::File::open(&path).await.unwrap(),
        &progress,
        &cancel,
        false,
        None,
    )
    .await
    .and_then(|outcome| outcome.into_result(DESTINATION));
    (disk, result)
}

#[tokio::test]
async fn native_exit_waits_between_the_two_overwrite_renames() {
    exercise_native_exit_during_overwrite(false).await;
    exercise_native_exit_during_overwrite(true).await;
}

async fn exercise_native_exit_during_overwrite(fail_publish: bool) {
    use crate::{
        commands::app::settle_exit,
        lifecycle::{Phase, Timeout, FRONTEND_GRACE},
        state::AppState,
    };
    let state = AppState::default();
    let disk = Arc::new(Mutex::new(Disk::default()));
    disk.lock()
        .unwrap()
        .files
        .insert(DESTINATION.into(), b"old".to_vec());
    let (client, server) = tokio::io::duplex(64 * 1024);
    russh_sftp::server::run(server, Server::new(disk.clone())).await;
    let sftp = SftpSession::new(client).await.unwrap();
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (moved, held) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let mut handler = Server::new(disk.clone());
    handler.no_replace = true;
    handler.hold_backup = Some((moved, wait));
    handler.fail_publish = fail_publish;
    russh_sftp::server::run(server, handler).await;
    let bulk = BulkSession::initialize(client).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("external-edit");
    tokio::fs::write(&path, b"new").await.unwrap();
    let file = tokio::fs::File::open(&path).await.unwrap();
    let channel = Channel::new(|_| Ok(()));
    let progress = Progress::new(&channel, uuid::Uuid::new_v4(), 3);
    let cancel = CancellationToken::new();
    let upload = async {
        let write = state.work.write(Some(cancel.clone())).unwrap();
        upload_to_destination(
            &sftp,
            Some(&bulk),
            DESTINATION,
            file,
            &progress,
            &cancel,
            false,
            Some(&write),
        )
        .await
    };
    let quit = async {
        held.await.unwrap();
        let first = state.exit.request_quit().unwrap();
        let Timeout::Native(review) = state.exit.timeout(
            first.id,
            Phase::Review,
            std::time::Instant::now() + FRONTEND_GRACE,
            || false,
        ) else {
            panic!("expected native review");
        };
        let id = review.request.id;
        assert!(state
            .exit
            .answer_if(id, true, true, || {
                state.work.seal();
                true
            })
            .is_some());
        assert!(state.work.write(None).is_err());
        assert!(!cancel.is_cancelled(), "must not cancel between renames");
        let ready = async {
            settle_exit(&state).await;
            assert!(state.exit.ready(id, vec![], vec![]));
        };
        tokio::pin!(ready);
        let early = tokio::time::timeout(Duration::from_millis(30), &mut ready)
            .await
            .is_ok();
        assert!(!disk.lock().unwrap().files.contains_key(DESTINATION));
        release.send(()).unwrap();
        if !early {
            ready.await;
        }
        early
    };
    let (result, early) =
        tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(upload, quit) })
            .await
            .unwrap();
    assert!(!early, "Ready while the destination was absent");
    let disk = disk.lock().unwrap();
    assert_eq!(result.is_err(), fail_publish);
    assert_eq!(
        disk.files.get(DESTINATION).unwrap(),
        if fail_publish { b"old" } else { b"new" }
    );
    assert_eq!(disk.files.len(), 1);
    assert!(disk
        .actions
        .windows(2)
        .any(|actions| actions == ["backup", "publish"]));
    assert_eq!(disk.actions.contains(&"restore"), fail_publish);
}

#[tokio::test]
async fn sequential_upload_does_not_credit_a_held_and_rejected_write() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("upload");
    tokio::fs::write(&path, b"rejected data").await.unwrap();
    let file = tokio::fs::File::open(&path).await.unwrap();
    let disk = Arc::new(Mutex::new(Disk::default()));
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (waiting, received) = tokio::sync::oneshot::channel();
    let (release, hold) = tokio::sync::oneshot::channel();
    let mut handler = Server::new(disk.clone());
    handler.reject_write = Some((waiting, hold));
    russh_sftp::server::run(server, handler).await;
    let sftp = SftpSession::new(client).await.unwrap();
    let (events, mut observed) = tokio::sync::mpsc::unbounded_channel();
    let channel = Channel::new(move |body: tauri::ipc::InvokeResponseBody| {
        events
            .send(body.deserialize::<serde_json::Value>().unwrap())
            .unwrap();
        Ok(())
    });
    let progress = Progress::new(&channel, uuid::Uuid::nil(), 13);
    let cancel = CancellationToken::new();
    let upload = upload_to_destination(
        &sftp,
        None,
        DESTINATION,
        file,
        &progress,
        &cancel,
        true,
        None,
    );
    let during_write = async {
        received.await.unwrap();
        // The shared-session path only stages new files. Model a destination
        // created by another client after the absence check.
        disk.lock()
            .unwrap()
            .files
            .insert(DESTINATION.into(), b"keep it".to_vec());
        let early = tokio::time::timeout(Duration::from_millis(50), observed.recv()).await;
        release.send(()).unwrap();
        early
    };
    let (result, early) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(upload, during_write)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(AppError::Sftp(_))));
    let disk = disk.lock().unwrap();
    assert_eq!(disk.files.get(DESTINATION).unwrap(), b"keep it");
    assert!(!disk
        .actions
        .iter()
        .any(|action| matches!(*action, "publish" | "backup" | "posix-rename")));
    assert!(
        early.is_err(),
        "progress was sent before WRITE was acknowledged: {early:?}"
    );
    progress.flush();
    assert!(
        observed.try_recv().is_err(),
        "the rejected WRITE was counted"
    );
}

#[tokio::test]
async fn desktop_overwrite_uses_advertised_posix_rename() {
    for reject in [false, true] {
        let (disk, result) = exercise(|server, _| {
            server.posix = true;
            server.fail_publish = reject;
        })
        .await;
        let disk = disk.lock().unwrap();
        assert_eq!(
            &disk.actions[..4],
            &["open", "write", "close", "posix-rename"]
        );
        assert_eq!(disk.files.len(), 1);
        if reject {
            assert_eq!(&disk.actions[4..], &["remove stage"]);
            assert_eq!(disk.files[DESTINATION], b"old");
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("Failed to replace remote file"));
        } else {
            assert_eq!(disk.actions.len(), 4);
            assert_eq!(disk.files[DESTINATION], b"new");
            result.unwrap();
        }
    }
}

#[tokio::test]
async fn desktop_sequential_upload_creates_but_does_not_overwrite_without_negotiation() {
    for existing in [false, true] {
        let (disk, result) = exercise_upload(false, existing, |_, _| {}).await;
        let disk = disk.lock().unwrap();
        assert_eq!(disk.files.len(), 1);
        if existing {
            assert!(disk.actions.is_empty());
            assert_eq!(disk.files[DESTINATION], b"old");
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("upload to a different name or reconnect to retry negotiation"));
        } else {
            assert_eq!(disk.actions, ["open", "write", "close", "publish"]);
            assert_eq!(disk.files[DESTINATION], b"new");
            result.unwrap();
        }
    }
}

#[tokio::test]
async fn small_new_upload_does_not_probe_and_overwrites_reuse_negotiation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("upload");
    tokio::fs::write(&path, b"new").await.unwrap();
    let disk = Arc::new(Mutex::new(Disk::default()));
    disk.lock()
        .unwrap()
        .files
        .insert(DESTINATION.into(), b"old".to_vec());
    let (client, server) = tokio::io::duplex(64 * 1024);
    russh_sftp::server::run(server, Server::new(disk.clone())).await;
    let sftp = SftpSession::new(client).await.unwrap();
    let channel = Channel::new(|_| Ok(()));
    let progress = Progress::new(&channel, uuid::Uuid::nil(), 9);
    let cancel = CancellationToken::new();
    let cache = UploadChannelCache::default();
    let probes = std::cell::Cell::new(0);
    let backend = UploadBackend {
        cache: &cache,
        exit_write: None,
        open: |_: CancellationToken| async {
            probes.set(probes.get() + 1);
            let (client, server) = tokio::io::duplex(64 * 1024);
            let mut handler = Server::new(disk.clone());
            handler.posix = true;
            russh_sftp::server::run(server, handler).await;
            BulkSession::initialize(client).await.map(Some)
        },
    };
    let fresh = "/target/fresh";
    for (target, count) in [(fresh, 0), (DESTINATION, 1), (DESTINATION, 1)] {
        let local = tokio::fs::File::open(&path).await.unwrap();
        backend
            .upload(&sftp, target, local, 3, &progress, &cancel)
            .await
            .unwrap()
            .into_result(target)
            .unwrap();
        assert_eq!(probes.get(), count);
    }
    let disk = disk.lock().unwrap();
    assert_eq!(
        disk.files,
        HashMap::from([
            (fresh.into(), b"new".to_vec()),
            (DESTINATION.into(), b"new".to_vec())
        ])
    );
    assert_eq!(
        disk.actions,
        [
            "open",
            "write",
            "close",
            "publish",
            "open",
            "write",
            "close",
            "posix-rename",
            "open",
            "write",
            "close",
            "posix-rename"
        ]
    );
}

#[tokio::test]
async fn folder_unavailable_rename_only_refuses_existing_files() {
    for policy in [ConflictPolicy::Overwrite, ConflictPolicy::Skip] {
        let directory = tempfile::tempdir().unwrap();
        for name in ["other-report", "report", "fresh"] {
            tokio::fs::write(directory.path().join(name), b"new")
                .await
                .unwrap();
        }
        let disk = Arc::new(Mutex::new(Disk::default()));
        let other = "/target/other-report";
        disk.lock()
            .unwrap()
            .files
            .extend([DESTINATION, other].map(|path| (path.into(), b"old".to_vec())));
        let (client, server) = tokio::io::duplex(64 * 1024);
        russh_sftp::server::run(server, Server::new(disk.clone())).await;
        let sftp = SftpSession::new(client).await.unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let channel = Channel::new({
            let events = events.clone();
            move |body| {
                let tauri::ipc::InvokeResponseBody::Json(body) = body else {
                    panic!("expected JSON")
                };
                events
                    .lock()
                    .unwrap()
                    .push(serde_json::from_str::<serde_json::Value>(&body).unwrap());
                Ok(())
            }
        });
        let id = uuid::Uuid::nil();
        let probes = std::cell::Cell::new(0);
        let cache = UploadChannelCache::default();
        let backend = UploadBackend {
            cache: &cache,
            exit_write: None,
            open: |_: CancellationToken| async {
                probes.set(probes.get() + 1);
                Ok(None)
            },
        };
        let result = upload_dir_using(
            &sftp,
            &backend,
            directory.path(),
            "/target",
            id,
            channel,
            CancellationToken::new(),
            policy,
        )
        .await;
        let disk = disk.lock().unwrap();
        assert_eq!(disk.files.len(), 3);
        assert_eq!(disk.files[DESTINATION], b"old");
        assert_eq!(disk.files[other], b"old");
        assert_eq!(disk.files["/target/fresh"], b"new");
        let events = events.lock().unwrap();
        if policy == ConflictPolicy::Overwrite {
            assert_eq!(probes.get(), 1);
            let error = result.unwrap_err().to_string();
            assert_eq!(error, "SFTP error: Cannot safely overwrite: /target/other-report, /target/report. SFTP rename capabilities are unavailable; upload to a different name or reconnect to retry negotiation");
            assert_eq!(disk.actions, ["open", "write", "close", "publish"]);
            assert_eq!(
                events.last().unwrap(),
                &serde_json::json!({"event":"failed","data":{"transferId":id,"error":error}})
            );
        } else {
            assert_eq!(probes.get(), 0);
            assert_eq!(result.unwrap(), id);
            assert_eq!(disk.actions, ["open", "write", "close"]);
            assert_eq!(
                events.last().unwrap(),
                &serde_json::json!({"event":"completed","data":{"transferId":id}})
            );
        }
        let progress = events
            .iter()
            .rfind(|event| event["event"] == "progress")
            .unwrap();
        assert_eq!(progress["data"]["totalBytes"], 9);
        assert_eq!(
            progress["data"]["bytesTransferred"],
            if policy == ConflictPolicy::Overwrite {
                3
            } else {
                9
            }
        );
    }
}

#[tokio::test]
async fn desktop_cancel_during_fallback_swap_restores_original() {
    let (disk, result) = exercise(|server, cancel| {
        server.no_replace = true;
        server.cancel_after_backup = Some(cancel.clone());
    })
    .await;
    assert!(matches!(result, Err(AppError::TransferCancelled)));
    let disk = disk.lock().unwrap();
    assert_eq!(
        disk.actions,
        [
            "open",
            "write",
            "close",
            "backup",
            "restore",
            "remove stage"
        ]
    );
    assert_eq!(disk.files.len(), 1);
    assert_eq!(disk.files[DESTINATION], b"old");
}

#[tokio::test]
async fn desktop_overwrite_refuses_replaced_stage_with_matching_size() {
    for posix in [false, true] {
        let (disk, result) = exercise(|server, _| {
            server.posix = posix;
            server.replace_stage = true;
        })
        .await;
        let message = result.unwrap_err().to_string();
        let disk = disk.lock().unwrap();
        assert!(message.contains("temporary file"), "{message}");
        assert_eq!(disk.files.len(), 2);
        assert!(disk
            .files
            .iter()
            .any(|(path, data)| path.contains(".nexterm-upload-") && data == b"bad"));
        if posix {
            assert_eq!(disk.actions, ["open", "write", "close"]);
            assert_eq!(disk.files[DESTINATION], b"old");
        } else {
            assert_eq!(disk.actions, ["open", "write", "close", "backup"]);
            assert!(!disk.files.contains_key(DESTINATION));
            let (backup, data) = disk
                .files
                .iter()
                .find(|(path, _)| path.contains(".nexterm-backup-"))
                .unwrap();
            assert_eq!(data, b"old");
            assert!(message.contains(backup), "{message}");
        }
    }
}

#[tokio::test]
async fn desktop_fallback_overwrite_keeps_replaced_backup_and_reports_uncertain() {
    let (disk, result) = exercise(|server, _| server.replace_backup = true).await;
    let message = result.unwrap_err().to_string();
    let disk = disk.lock().unwrap();
    assert_eq!(
        disk.actions,
        ["open", "write", "close", "backup", "publish"]
    );
    assert_eq!(disk.files.len(), 2);
    assert_eq!(disk.files[DESTINATION], b"new");
    let (backup, data) = disk
        .files
        .iter()
        .find(|(path, _)| path.contains(".nexterm-backup-"))
        .unwrap();
    assert_eq!(data, b"bad backup");
    assert!(
        message.contains("uncertain") && message.contains(backup),
        "{message}"
    );
}

#[tokio::test]
async fn desktop_fallback_does_not_restore_over_a_concurrently_created_destination() {
    let (disk, result) = exercise(|server, _| {
        server.fail_publish = true;
        server.occupy_on_rejected_publish = true;
        server.no_replace = true;
    })
    .await;
    let message = result.unwrap_err().to_string();
    let disk = disk.lock().unwrap();
    assert_eq!(
        disk.actions,
        [
            "open",
            "write",
            "close",
            "backup",
            "publish",
            "remove stage"
        ]
    );
    assert_eq!(disk.files.len(), 2);
    assert_eq!(disk.files[DESTINATION], b"concurrent");
    let (backup, data) = disk
        .files
        .iter()
        .find(|(path, _)| path.contains(".nexterm-backup-"))
        .unwrap();
    assert_eq!(data, b"old");
    assert!(message.contains("uncertain") && message.contains(backup));
}

#[tokio::test]
async fn fallback_keeps_backup_without_guaranteed_no_replace_restore() {
    let (disk, result) = exercise(|server, _| {
        server.fail_publish = true;
        server.occupy_on_restore = true;
    })
    .await;
    let disk = disk.lock().unwrap();
    assert_eq!(
        disk.actions,
        [
            "open",
            "write",
            "close",
            "backup",
            "publish",
            "remove stage"
        ]
    );
    let (path, contents) = disk.files.iter().next().unwrap();
    assert_eq!(disk.files.len(), 1);
    assert_eq!(contents, b"old");
    assert!(path.starts_with("/target/.nexterm-backup-"));
    assert!(
        matches!(result, Err(AppError::Sftp(message)) if message == format!(
            "Upload outcome uncertain for '{DESTINATION}'; check the recovery backup '{path}' before retrying"
        ))
    );
}

#[tokio::test]
async fn openssh_like_restore_rejects_target_created_during_rename() {
    let (disk, result) = exercise(|server, _| {
        server.fail_publish = true;
        server.no_replace = true;
        server.occupy_on_restore = true;
    })
    .await;
    let disk = disk.lock().unwrap();
    assert_eq!(
        disk.actions,
        [
            "open",
            "write",
            "close",
            "backup",
            "publish",
            "restore",
            "remove stage"
        ]
    );
    assert_eq!(disk.files[DESTINATION], b"concurrent");
    assert_eq!(disk.files.len(), 2);
    let (path, contents) = disk
        .files
        .iter()
        .find(|(path, _)| path.starts_with("/target/.nexterm-backup-"))
        .unwrap();
    assert_eq!(contents, b"old");
    assert!(
        matches!(result, Err(AppError::Sftp(message)) if message == format!(
            "Upload outcome uncertain for '{DESTINATION}'; check the recovery backup '{path}' before retrying"
        ))
    );
}

#[tokio::test]
async fn desktop_overwrite_stages_before_publish_and_preserves_backup_on_failed_restore() {
    for (fail_publish, fail_restore) in [(false, false), (true, false), (true, true)] {
        let (disk, result) = exercise(|server, _| {
            server.fail_publish = fail_publish;
            server.fail_restore = fail_restore;
            server.no_replace = true;
        })
        .await;
        let disk = disk.lock().unwrap();
        assert_eq!(&disk.actions[..3], &["open", "write", "close"]);
        let target = disk.files.get(DESTINATION).map(Vec::as_slice);
        if !fail_publish {
            assert_eq!(&disk.actions[3..], &["backup", "publish", "remove backup"]);
            assert_eq!(target, Some(&b"new"[..]));
            assert_eq!(disk.files.len(), 1);
            assert!(result.is_ok());
        } else {
            assert_eq!(
                &disk.actions[3..],
                &["backup", "publish", "restore", "remove stage"]
            );
            let error = result.unwrap_err().to_string();
            assert_eq!(disk.files.len(), 1);
            if fail_restore {
                assert!(target.is_none());
                let (backup, data) = disk.files.iter().next().unwrap();
                assert!(backup.starts_with("/target/.nexterm-backup-"));
                assert_eq!(data, b"old");
                assert!(
                    error.contains("uncertain") && error.contains(backup),
                    "{error}"
                );
            } else {
                assert_eq!(target, Some(&b"old"[..]));
                assert!(!error.contains("uncertain"), "{error}");
            }
        }
    }
}

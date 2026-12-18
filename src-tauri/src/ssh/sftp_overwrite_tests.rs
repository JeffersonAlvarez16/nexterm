use super::*;
use russh_sftp::{protocol::*, server::Handler};
use std::collections::HashMap;

const DESTINATION: &str = "/target/report";

#[derive(Default)]
struct Disk {
    files: HashMap<String, Vec<u8>>,
    actions: Vec<&'static str>,
}

struct Server {
    disk: Arc<Mutex<Disk>>,
    fail_publish: bool,
    fail_restore: bool,
    occupy_on_rejected_publish: bool,
    posix: bool,
    replace_stage: bool,
    replace_backup: bool,
    cancel_after_backup: Option<CancellationToken>,
}

impl Server {
    fn new(disk: Arc<Mutex<Disk>>) -> Self {
        Self {
            disk,
            fail_publish: false,
            fail_restore: false,
            occupy_on_rejected_publish: false,
            posix: false,
            replace_stage: false,
            replace_backup: false,
            cancel_after_backup: None,
        }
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
        Ok(reply)
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        if flags.contains(OpenFlags::EXCLUDE) && disk.files.contains_key(&path) {
            return Err(StatusCode::Failure);
        }
        disk.files.insert(path.clone(), Vec::new());
        disk.actions.push("open");
        Ok(Handle { id, handle: path })
    }

    async fn write(
        &mut self,
        _: u32,
        path: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        let file = disk.files.get_mut(&path).unwrap();
        assert_eq!(offset, file.len() as u64);
        file.extend(data);
        disk.actions.push("write");
        Err(StatusCode::Ok)
    }

    async fn close(&mut self, _: u32, path: String) -> Result<Status, StatusCode> {
        let mut disk = self.disk.lock().unwrap();
        disk.actions.push("close");
        if self.replace_stage {
            disk.files.insert(path, b"bad".to_vec());
        }
        Err(StatusCode::Ok)
    }

    async fn fstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let disk = self.disk.lock().unwrap();
        let file = disk.files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(attrs(id, file.len(), 1, 0o100600))
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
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
        if reject || disk.files.contains_key(&to) {
            return Err(StatusCode::PermissionDenied);
        }
        let data = disk.files.remove(&from).ok_or(StatusCode::NoSuchFile)?;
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

    async fn extended(
        &mut self,
        _: u32,
        extension: String,
        data: Vec<u8>,
    ) -> Result<Packet, StatusCode> {
        assert!(self.posix);
        assert_eq!(extension, "posix-rename@openssh.com");
        let mut data = data.as_slice();
        let mut string = || {
            let length = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
            let value = std::str::from_utf8(&data[4..4 + length]).unwrap();
            data = &data[4 + length..];
            value
        };
        let (from, to) = (string(), string());
        assert_eq!(to, DESTINATION);
        assert!(data.is_empty());
        let mut disk = self.disk.lock().unwrap();
        disk.actions.push("posix-rename");
        if self.fail_publish {
            return Err(StatusCode::PermissionDenied);
        }
        let payload = disk.files.remove(from).unwrap();
        assert!(disk.files.insert(to.into(), payload).is_some());
        Err(StatusCode::Ok)
    }

    async fn remove(&mut self, _: u32, path: String) -> Result<Status, StatusCode> {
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
    )
    .await;
    (disk, result)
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
                .contains("could not negotiate SFTP rename capabilities"));
        } else {
            assert_eq!(disk.actions, ["open", "write", "close", "publish"]);
            assert_eq!(disk.files[DESTINATION], b"new");
            result.unwrap();
        }
    }
}

#[tokio::test]
async fn desktop_cancel_during_fallback_swap_restores_original() {
    let (disk, result) = exercise(|server, cancel| {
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
async fn desktop_overwrite_stages_before_publish_and_preserves_backup_on_failed_restore() {
    for (fail_publish, fail_restore) in [(false, false), (true, false), (true, true)] {
        let (disk, result) = exercise(|server, _| {
            server.fail_publish = fail_publish;
            server.fail_restore = fail_restore;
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

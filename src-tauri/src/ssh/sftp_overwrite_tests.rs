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
}

impl Handler for Server {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        Ok(Version::new())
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

    async fn close(&mut self, _: u32, _: String) -> Result<Status, StatusCode> {
        self.disk.lock().unwrap().actions.push("close");
        Err(StatusCode::Ok)
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let disk = self.disk.lock().unwrap();
        let file = disk.files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes {
                permissions: Some(0o100644),
                size: Some(file.len() as u64),
                ..FileAttributes::empty()
            },
        })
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
        if reject || disk.files.contains_key(&to) {
            return Err(StatusCode::PermissionDenied);
        }
        let data = disk.files.remove(&from).ok_or(StatusCode::NoSuchFile)?;
        disk.files.insert(to, data);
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

#[tokio::test]
async fn desktop_overwrite_stages_before_publish_and_preserves_backup_on_failed_restore() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("upload");
    tokio::fs::write(&path, b"new").await.unwrap();
    for (fail_publish, fail_restore) in [(false, false), (true, false), (true, true)] {
        let disk = Arc::new(Mutex::new(Disk::default()));
        disk.lock()
            .unwrap()
            .files
            .insert(DESTINATION.into(), b"old".to_vec());
        let (client, server) = tokio::io::duplex(64 * 1024);
        russh_sftp::server::run(
            server,
            Server {
                disk: disk.clone(),
                fail_publish,
                fail_restore,
            },
        )
        .await;
        let sftp = SftpSession::new(client).await.unwrap();
        let channel = Channel::new(|_| Ok(()));
        let progress = Progress::new(&channel, uuid::Uuid::nil(), 3);
        let result = upload_to_destination(
            &sftp,
            None,
            DESTINATION,
            tokio::fs::File::open(&path).await.unwrap(),
            &progress,
            &CancellationToken::new(),
        )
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

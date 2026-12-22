use super::*;
use crate::{
    commands::sftp::cancel_transfer_inner,
    ssh::handler::SshClientHandler,
    state::{SessionHandle, SessionSsh},
};
use russh::{client, keys, server, Channel as SshChannel, ChannelId};
use russh_sftp::{protocol as s, server as fs};
use serde_json::json;
use std::{
    collections::HashMap,
    io::{Cursor, Read, Write},
    sync::Mutex,
};
use tokio::sync::oneshot;
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

type Reply<T> = std::result::Result<T, s::StatusCode>;
const TARGET: &str = "/app.jar";

#[derive(Clone)]
struct Node {
    bytes: Vec<u8>,
    mode: u32,
    uid: u32,
    gid: u32,
}

struct Disk {
    files: HashMap<String, Node>,
    deny_owner: bool,
    pause: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    channels: usize,
}

struct Files(Arc<Mutex<Disk>>);

impl Files {
    fn attributes(&self, id: u32, path: &str) -> Reply<s::Attrs> {
        let disk = self.0.lock().unwrap();
        let file = disk.files.get(path).ok_or(s::StatusCode::NoSuchFile)?;
        Ok(s::Attrs {
            id,
            attrs: s::FileAttributes {
                permissions: Some(file.mode),
                uid: Some(file.uid),
                gid: Some(file.gid),
                size: Some(file.bytes.len() as u64),
                atime: Some(1),
                mtime: Some(1),
                ..s::FileAttributes::empty()
            },
        })
    }
}

fn handle_name(handle: &s::SftpHandle) -> Reply<&str> {
    std::str::from_utf8(handle.as_bytes()).map_err(|_| s::StatusCode::BadMessage)
}

impl fs::Handler for Files {
    type Error = s::StatusCode;
    fn unimplemented(&self) -> Self::Error {
        s::StatusCode::OpUnsupported
    }
    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Reply<s::Version> {
        Ok(s::Version::new())
    }
    async fn realpath(&mut self, id: u32, path: String) -> Reply<s::Name> {
        Ok(s::Name {
            id,
            files: vec![s::File::dummy(if path == "/alias.jar" {
                TARGET.into()
            } else {
                path
            })],
        })
    }
    async fn lstat(&mut self, id: u32, path: String) -> Reply<s::Attrs> {
        self.attributes(id, &path)
    }
    async fn stat(&mut self, id: u32, path: String) -> Reply<s::Attrs> {
        self.attributes(id, &path)
    }
    async fn fstat(&mut self, id: u32, handle: s::SftpHandle) -> Reply<s::Attrs> {
        self.attributes(id, handle_name(&handle)?)
    }
    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: s::OpenFlags,
        attrs: s::FileAttributes,
    ) -> Reply<s::Handle> {
        let mut disk = self.0.lock().unwrap();
        if flags.contains(s::OpenFlags::CREATE) {
            assert!(flags.contains(s::OpenFlags::EXCLUDE));
            if disk.files.contains_key(&path) {
                return Err(s::StatusCode::Failure);
            }
            disk.files.insert(
                path.clone(),
                Node {
                    bytes: Vec::new(),
                    mode: 0o100000 | attrs.permissions.unwrap_or(0o600),
                    uid: 7,
                    gid: 9,
                },
            );
        }
        if !disk.files.contains_key(&path) {
            return Err(s::StatusCode::NoSuchFile);
        }
        Ok(s::Handle {
            id,
            handle: path.into(),
        })
    }
    async fn close(&mut self, _: u32, _: s::SftpHandle) -> Reply<s::Status> {
        Err(s::StatusCode::Ok)
    }
    async fn read(
        &mut self,
        id: u32,
        handle: s::SftpHandle,
        offset: u64,
        len: u32,
    ) -> Reply<s::Data> {
        let disk = self.0.lock().unwrap();
        let file = disk
            .files
            .get(handle_name(&handle)?)
            .ok_or(s::StatusCode::NoSuchFile)?;
        let bytes = file
            .bytes
            .get(offset as usize..)
            .filter(|bytes| !bytes.is_empty())
            .ok_or(s::StatusCode::Eof)?;
        Ok(s::Data {
            id,
            data: bytes[..bytes.len().min(len as usize)].to_vec(),
        })
    }
    async fn write(
        &mut self,
        _: u32,
        handle: s::SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Reply<s::Status> {
        let pause = {
            let mut disk = self.0.lock().unwrap();
            let name = handle_name(&handle)?;
            let file = disk.files.get_mut(name).ok_or(s::StatusCode::NoSuchFile)?;
            assert_eq!(offset as usize, file.bytes.len());
            file.bytes.extend(data);
            disk.pause.take()
        };
        if let Some((hit, release)) = pause {
            hit.send(()).unwrap();
            release.await.unwrap();
        }
        Err(s::StatusCode::Ok)
    }
    async fn setstat(
        &mut self,
        _: u32,
        path: String,
        attrs: s::FileAttributes,
    ) -> Reply<s::Status> {
        let mut disk = self.0.lock().unwrap();
        if disk.deny_owner && (attrs.uid.is_some() || attrs.gid.is_some()) {
            return Err(s::StatusCode::PermissionDenied);
        }
        let file = disk.files.get_mut(&path).ok_or(s::StatusCode::NoSuchFile)?;
        if let Some(uid) = attrs.uid {
            file.uid = uid;
        }
        if let Some(gid) = attrs.gid {
            file.gid = gid;
        }
        if let Some(mode) = attrs.permissions {
            file.mode = mode | 0o100000;
        }
        Err(s::StatusCode::Ok)
    }
    async fn fsetstat(
        &mut self,
        id: u32,
        handle: s::SftpHandle,
        attrs: s::FileAttributes,
    ) -> Reply<s::Status> {
        self.setstat(id, handle_name(&handle)?.to_owned(), attrs)
            .await
    }
    async fn rename(&mut self, _: u32, from: String, to: String) -> Reply<s::Status> {
        let mut disk = self.0.lock().unwrap();
        if disk.files.contains_key(&to) {
            return Err(s::StatusCode::Failure);
        }
        let file = disk.files.remove(&from).ok_or(s::StatusCode::NoSuchFile)?;
        disk.files.insert(to, file);
        Err(s::StatusCode::Ok)
    }
    async fn remove(&mut self, _: u32, path: String) -> Reply<s::Status> {
        self.0
            .lock()
            .unwrap()
            .files
            .remove(&path)
            .ok_or(s::StatusCode::NoSuchFile)?;
        Err(s::StatusCode::Ok)
    }
}

struct Peer {
    disk: Arc<Mutex<Disk>>,
    channels: HashMap<ChannelId, SshChannel<server::Msg>>,
}

impl server::Handler for Peer {
    type Error = russh::Error;
    async fn auth_none(&mut self, _: &str) -> std::result::Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }
    async fn channel_open_session(
        &mut self,
        channel: SshChannel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> std::result::Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> std::result::Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        let stream = self.channels.remove(&channel).unwrap().into_stream();
        session.channel_success(channel)?;
        self.disk.lock().unwrap().channels += 1;
        fs::run(stream, Files(self.disk.clone())).await;
        Ok(())
    }
}

fn jar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        writer
            .start_file(
                *name,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn content(bytes: &[u8], name: &str) -> Vec<u8> {
    let mut reader = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut data = Vec::new();
    reader
        .by_name(name)
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    data
}

fn progress() -> Channel<TransferEvent> {
    Channel::new(|_| Ok(()))
}

struct Fixture {
    app: AppState,
    disk: Arc<Mutex<Disk>>,
    id: Uuid,
    cancel: CancellationToken,
    _peer: server::RunningSession<Peer>,
}

impl Fixture {
    async fn new(bytes: Vec<u8>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture_known_hosts");
        let key = keys::PrivateKey::random(&mut ssh_rand::rng(), keys::Algorithm::Ed25519).unwrap();
        std::fs::write(
            &path,
            format!(
                "archive-fixture {}\n",
                key.public_key().to_openssh().unwrap()
            ),
        )
        .unwrap();
        let (mut handler, _request, _decision, _, _watch) =
            SshClientHandler::new("archive-fixture".into(), 22);
        handler.use_fixture_known_hosts(&path).unwrap();
        let disk = Arc::new(Mutex::new(Disk {
            files: HashMap::from([(
                TARGET.to_owned(),
                Node {
                    bytes,
                    mode: 0o100751,
                    uid: 101,
                    gid: 102,
                },
            )]),
            deny_owner: false,
            pause: None,
            channels: 0,
        }));
        let (a, b) = tokio::io::duplex(256 * 1024);
        let (peer, client) = tokio::join!(
            server::run_stream(
                Arc::new(server::Config {
                    keys: vec![key],
                    ..Default::default()
                }),
                a,
                Peer {
                    disk: disk.clone(),
                    channels: HashMap::new()
                }
            ),
            client::connect_stream(Arc::default(), b, handler)
        );
        let mut client = client.unwrap();
        assert!(client
            .authenticate_none("archive-fixture")
            .await
            .unwrap()
            .success());
        let app = AppState::default();
        let id = Uuid::new_v4();
        let cancel = CancellationToken::new();
        app.sessions.lock().await.insert(
            id,
            SessionHandle {
                id,
                profile: Default::default(),
                user_id: Uuid::nil(),
                username: "archive-fixture".into(),
                state: SessionState::Connected,
                ssh_handle: Some(Arc::new(SessionSsh::new(client))),
                bastion_handle: None,
                terminals: HashMap::new(),
                sftp: None,
                tunnels: HashMap::new(),
                keepalive_task: None,
                monitoring_task: None,
                cancel_token: cancel.clone(),
                remote_forward_registry: None,
            },
        );
        Self {
            app,
            disk,
            id,
            cancel,
            _peer: peer.unwrap(),
        }
    }

    async fn open(&self) -> ArchiveView {
        open_inner(
            self.app.archives.clone(),
            self.app.sessions.clone(),
            self.id,
            "/alias.jar".into(),
            Uuid::new_v4(),
            progress(),
        )
        .await
        .unwrap()
    }

    async fn save(&self, id: Uuid, approved: (bool, bool)) -> SaveOutcome {
        save_inner(
            self.app.archives.clone(),
            self.app.sessions.clone(),
            id,
            approved,
            Uuid::new_v4(),
            progress(),
        )
        .await
        .unwrap()
    }

    fn bytes(&self) -> Vec<u8> {
        self.disk.lock().unwrap().files[TARGET].bytes.clone()
    }
}

fn id(level: &Level, name: &str) -> String {
    level
        .entries
        .iter()
        .find(|e| e.name == name)
        .unwrap()
        .id
        .clone()
}

#[tokio::test]
async fn opens_edits_reverts_nested_and_saves_a_verified_archive() {
    let inner = jar(&[
        ("inner.properties", b"hello"),
        ("second.properties", b"other"),
    ]);
    let original = jar(&[
        ("config.properties", b"\xef\xbb\xbfa\r\nb\nc\r\n"),
        ("X.class", b"old class"),
        ("BOOT-INF/lib/inner.jar", &inner),
    ]);
    let f = Fixture::new(original.clone()).await;
    let open = f.open().await;
    assert_eq!(open.path, "/alias.jar");
    assert_eq!(open.size, original.len());
    let archive = open.archive_id;
    let configuration = id(&open.level, "config.properties");
    let old_id = configuration.clone();
    let decoded = local_operation(&f.app, archive, move |doc, _| {
        doc.read_text(&[], &configuration, Encoding::Utf8)
    })
    .await
    .unwrap();
    assert!(decoded.bom);
    assert_eq!(decoded.line_ending, "mixed");
    let level = local_operation(&f.app, archive, move |doc, _| {
        doc.write_text(&[], &old_id, "a\nB\nc\n", Encoding::Utf8)
    })
    .await
    .unwrap();
    let stale = id(&open.level, "config.properties");
    assert_eq!(
        local_operation(&f.app, archive, move |doc, _| doc.read_text(
            &[],
            &stale,
            Encoding::Utf8
        ))
        .await
        .unwrap_err()
        .code,
        "stale"
    );

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("fixture.class");
    std::fs::write(&path, b"compiled class").unwrap();
    let class = id(&level, "X.class");
    let level = local_operation(&f.app, archive, move |doc, _| {
        doc.replace(&[], &class, || local::read(&path))
    })
    .await
    .unwrap();
    let chain = vec![id(&level, "BOOT-INF/lib/inner.jar")];
    let nested = local_operation(&f.app, archive, move |doc, _| doc.level(&chain))
        .await
        .unwrap();
    let config = id(&nested, "inner.properties");
    let nested = local_operation(&f.app, archive, move |doc, _| {
        doc.write_text(&nested.chain, &config, "new inner", Encoding::Utf8)
    })
    .await
    .unwrap();
    let second = id(&nested, "second.properties");
    let nested = local_operation(&f.app, archive, move |doc, _| {
        doc.write_text(&nested.chain, &second, "revert me", Encoding::Utf8)
    })
    .await
    .unwrap();
    let change = nested
        .changes
        .iter()
        .find(|p| p.path.last().is_some_and(|n| n == "second.properties"))
        .unwrap()
        .id;
    let level = local_operation(&f.app, archive, move |doc, _| doc.revert(change))
        .await
        .unwrap();
    assert_eq!(level.changes.len(), 3);
    assert_eq!(f.bytes(), original);

    let saved = f.save(archive, (false, false)).await;
    let SaveOutcome::Saved {
        path,
        backup_path,
        view,
        ..
    } = saved
    else {
        panic!("{saved:?}");
    };
    assert_eq!(path, TARGET);
    assert!(view.level.changes.is_empty());
    assert_eq!(f.disk.lock().unwrap().files[&backup_path].bytes, original);
    assert!(
        f.disk.lock().unwrap().channels >= 3,
        "shared registration plus dedicated read and save"
    );
    let next = f.bytes();
    assert_eq!(
        content(&next, "config.properties"),
        b"\xef\xbb\xbfa\r\nB\nc\r\n"
    );
    assert_eq!(content(&next, "X.class"), b"compiled class");
    let nested = content(&next, "BOOT-INF/lib/inner.jar");
    assert_eq!(content(&nested, "inner.properties"), b"new inner");
    assert_eq!(content(&nested, "second.properties"), b"other");
}

#[tokio::test]
async fn save_conflict_metadata_question_cancellation_and_disconnect_preserve_pending() {
    let original = jar(&[("app.properties", b"old")]);
    let f = Fixture::new(original.clone()).await;
    let opened = f.open().await;
    let archive = opened.archive_id;
    let entry = id(&opened.level, "app.properties");
    local_operation(&f.app, archive, move |doc, _| {
        doc.write_text(&[], &entry, "changed", Encoding::Utf8)
    })
    .await
    .unwrap();
    let external = jar(&[("app.properties", b"server changed")]);
    f.disk.lock().unwrap().files.get_mut(TARGET).unwrap().bytes = external.clone();
    assert_eq!(
        serde_json::to_value(f.save(archive, (false, false)).await).unwrap(),
        json!({"outcome":"remoteChanged"})
    );
    assert_eq!(f.bytes(), external);
    {
        let mut disk = f.disk.lock().unwrap();
        disk.files.get_mut(TARGET).unwrap().bytes = original.clone();
        disk.deny_owner = true;
    }
    assert!(matches!(
        f.save(archive, (false, false)).await,
        SaveOutcome::MetadataChange { .. }
    ));
    assert_eq!(f.bytes(), original);
    let (hit_tx, hit) = oneshot::channel();
    let (release, release_rx) = oneshot::channel();
    {
        let mut disk = f.disk.lock().unwrap();
        disk.deny_owner = false;
        disk.pause = Some((hit_tx, release_rx));
    }
    let transfer_id = Uuid::new_v4();
    let save = tokio::spawn(save_inner(
        f.app.archives.clone(),
        f.app.sessions.clone(),
        archive,
        (false, false),
        transfer_id,
        progress(),
    ));
    tokio::time::timeout(Duration::from_secs(5), hit)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        local_operation(&f.app, archive, |doc, _| doc.level(&[]))
            .await
            .unwrap_err()
            .code,
        "busy"
    );
    let mut cancel = std::pin::pin!(cancel_transfer_inner(&f.app, f.id, transfer_id));
    tokio::select! { biased; result = &mut cancel => panic!("early cancel completion: {result:?}"), _ = std::future::ready(()) => {} }
    release.send(()).unwrap();
    let saved = tokio::time::timeout(Duration::from_secs(5), save)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(saved, SaveOutcome::Cancelled { .. }), "{saved:?}");
    cancel.await.unwrap();
    assert_eq!(f.bytes(), original);
    assert_eq!(f.disk.lock().unwrap().files.len(), 1);
    assert_eq!(
        local_operation(&f.app, archive, |doc, _| doc.level(&[]))
            .await
            .unwrap()
            .changes
            .len(),
        1
    );
    f.cancel.cancel();
    f.app.archives.close_session(f.id).await;
    assert_eq!(
        local_operation(&f.app, archive, |doc, _| doc.level(&[]))
            .await
            .unwrap_err()
            .code,
        "not_found"
    );
}

#[tokio::test]
async fn extracts_without_traversing_links_or_overwriting_by_default() {
    let f = Fixture::new(jar(&[
        ("safe.txt", b"data"),
        ("CON.txt", b"unsafe"),
        ("child/write.txt", b"must stay inside"),
    ]))
    .await;
    let opened = f.open().await;
    let archive = opened.archive_id;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("safe.txt"), b"unchanged").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), root.join("child")).unwrap();
    #[cfg(not(unix))]
    std::fs::write(root.join("child"), b"not a directory").unwrap();
    let ids = opened
        .level
        .entries
        .iter()
        .map(|e| e.id.clone())
        .collect::<Vec<_>>();
    let select_root = root.clone();
    let extracted = local_operation(&f.app, archive, move |doc, cancel| {
        extract(doc, &[], &ids, &[], &select_root, false, cancel)
    })
    .await
    .unwrap();
    let extracted = serde_json::to_value(extracted).unwrap();
    assert_eq!(extracted["written"], 0);
    assert_eq!(
        extracted["skipped"][0],
        json!({"name":"safe.txt", "code":"duplicate_name"})
    );
    assert_eq!(
        extracted["skipped"][1],
        json!({"name":"CON.txt", "code":"unsafe_name"})
    );
    assert_eq!(extracted["skipped"].as_array().unwrap().len(), 3);
    assert!(!outside.path().join("write.txt").exists());
    assert_eq!(std::fs::read(root.join("safe.txt")).unwrap(), b"unchanged");
    let id = id(&opened.level, "safe.txt");
    let dest = root.clone();
    let written = local_operation(&f.app, archive, move |doc, cancel| {
        extract(doc, &[], &[id], &[], &dest, true, cancel)
    })
    .await
    .unwrap();
    assert_eq!(written.written, 1);
    assert_eq!(std::fs::read(root.join("safe.txt")).unwrap(), b"data");
}

#[tokio::test]
async fn latin1_is_explicit_and_unencodable_edits_do_not_consume_the_revision() {
    let original = jar(&[("app.properties", b"caf\xe9\r\n"), ("binary.dat", b"x\0y")]);
    let f = Fixture::new(original.clone()).await;
    let open = f.open().await;
    let archive = open.archive_id;
    let entry = id(&open.level, "app.properties");
    let for_read = entry.clone();
    assert_eq!(
        local_operation(&f.app, archive, move |doc, _| doc.read_text(
            &[],
            &for_read,
            Encoding::Utf8
        ))
        .await
        .unwrap_err()
        .code,
        "not_utf8"
    );
    let for_read = entry.clone();
    let text = local_operation(&f.app, archive, move |doc, _| {
        doc.read_text(&[], &for_read, Encoding::Latin1)
    })
    .await
    .unwrap();
    assert_eq!(text.text, "café\r\n");
    let for_write = entry.clone();
    assert_eq!(
        local_operation(&f.app, archive, move |doc, _| doc.write_text(
            &[],
            &for_write,
            "€\n",
            Encoding::Latin1
        ))
        .await
        .unwrap_err()
        .code,
        "not_encodable"
    );
    let binary = id(&open.level, "binary.dat");
    assert_eq!(
        local_operation(&f.app, archive, move |doc, _| doc.read_text(
            &[],
            &binary,
            Encoding::Utf8
        ))
        .await
        .unwrap_err()
        .code,
        "binary"
    );
    let level = local_operation(&f.app, archive, move |doc, _| {
        doc.write_text(&[], &entry, "olá\n", Encoding::Latin1)
    })
    .await
    .unwrap();
    assert_eq!(level.revision, open.level.revision + 1);
    assert!(matches!(
        f.save(archive, (false, false)).await,
        SaveOutcome::Saved { .. }
    ));
    assert_eq!(content(&f.bytes(), "app.properties"), b"ol\xe1\r\n");
}

#[tokio::test]
async fn saves_to_the_same_canonical_path_serialize_and_close_waits_for_cleanup() {
    let original = jar(&[("app.properties", b"old")]);
    let f = Fixture::new(original.clone()).await;
    let a = f.open().await;
    let b = f.open().await;
    for (view, new) in [(&a, "first"), (&b, "second")] {
        let entry = id(&view.level, "app.properties");
        local_operation(&f.app, view.archive_id, move |doc, _| {
            doc.write_text(&[], &entry, new, Encoding::Utf8)
        })
        .await
        .unwrap();
    }
    let (hit_tx, hit) = oneshot::channel();
    let (release, release_rx) = oneshot::channel();
    f.disk.lock().unwrap().pause = Some((hit_tx, release_rx));
    let a_save = tokio::spawn(save_inner(
        f.app.archives.clone(),
        f.app.sessions.clone(),
        a.archive_id,
        (false, false),
        Uuid::new_v4(),
        progress(),
    ));
    tokio::time::timeout(Duration::from_secs(5), hit)
        .await
        .unwrap()
        .unwrap();
    let mut b_save = std::pin::pin!(save_inner(
        f.app.archives.clone(),
        f.app.sessions.clone(),
        b.archive_id,
        (false, false),
        Uuid::new_v4(),
        progress()
    ));
    tokio::select! { biased; result = &mut b_save => panic!("second save escaped serialization: {result:?}"), _ = std::future::ready(()) => {} }
    let close = f.app.archives.close_and_wait(a.archive_id);
    tokio::pin!(close);
    tokio::select! { biased; _ = &mut close => panic!("close did not await cleanup"), _ = std::future::ready(()) => {} }
    release.send(()).unwrap();
    assert!(matches!(
        a_save.await.unwrap().unwrap(),
        SaveOutcome::Cancelled { .. }
    ));
    close.await;
    assert!(matches!(b_save.await.unwrap(), SaveOutcome::Saved { .. }));
    assert_eq!(content(&f.bytes(), "app.properties"), b"second");
    assert_eq!(f.disk.lock().unwrap().files.len(), 2);
}

#[tokio::test]
async fn add_rejects_absolute_folder_and_restores_original_by_content() {
    let f = Fixture::new(jar(&[("app.properties", b"hello\r\nold\nend\r\n")])).await;
    let open = f.open().await;
    let archive = open.archive_id;
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().canonicalize().unwrap().join("new.properties");
    std::fs::write(&local, b"local").unwrap();
    let result = local_operation(&f.app, archive, move |doc, _| {
        doc.add(
            &[],
            "/",
            vec![("new.properties".into(), local)],
            false,
            local::read,
        )
    })
    .await;
    assert_eq!(result.unwrap_err().code, "unsafe_name");
    let initial = id(&open.level, "app.properties");
    let level = local_operation(&f.app, archive, move |doc, _| {
        doc.write_text(&[], &initial, "new", Encoding::Utf8)
    })
    .await
    .unwrap();
    let id = id(&level, "app.properties");
    let level = local_operation(&f.app, archive, move |doc, _| {
        doc.write_text(&[], &id, "hello\nold\nend\n", Encoding::Utf8)
    })
    .await
    .unwrap();
    assert!(level.changes.is_empty());
}

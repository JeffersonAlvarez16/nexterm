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
        let mut version = s::Version::new();
        version
            .extensions
            .insert("posix-rename@openssh.com".into(), "1".into());
        Ok(version)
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
    async fn extended(&mut self, _: u32, extension: String, data: Vec<u8>) -> Reply<s::Packet> {
        assert_eq!(extension, "posix-rename@openssh.com");
        let mut data = data.as_slice();
        let mut name = || {
            let n = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
            let (field, rest) = data[4..].split_at(n);
            data = rest;
            std::str::from_utf8(field).unwrap().to_owned()
        };
        let from = name();
        let to = name();
        assert!(data.is_empty());
        let mut disk = self.0.lock().unwrap();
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

#[cfg(unix)]
fn record(bytes: &[u8], name: &str) -> (Vec<u8>, Vec<u8>) {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let entry = zip.by_name(name).unwrap();
    let local =
        entry.header_start() as usize..(entry.data_start() + entry.compressed_size()) as usize;
    let start = entry.central_header_start() as usize;
    let length = |at| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) as usize;
    let end = start + 46 + length(start + 28) + length(start + 30) + length(start + 32);
    let mut central = bytes[start..end].to_vec();
    // Its local offset is the only rewritten field of the untouched record.
    central[42..46].fill(0);
    (bytes[local].to_vec(), central)
}

#[cfg(unix)]
pub(crate) async fn real_sshd_round_trip(home: &Path, session: SessionHandle) {
    use std::os::unix::fs::PermissionsExt;
    let original_inner = jar(&[
        ("library.properties", b"option=old\n"),
        ("library.keep", b"unchanged"),
    ]);
    let original_other = jar(&[("untouched.class", b"bytes")]);
    const INNER: &str = "BOOT-INF/lib/edit.jar";
    const OTHER: &str = "BOOT-INF/lib/keep.jar";
    const CONFIG: &str = "BOOT-INF/classes/application.properties";
    const MANIFEST: &str = "META-INF/MANIFEST.MF";
    let original = jar(&[
        (MANIFEST, b"Manifest-Version: 1.0\n"),
        (CONFIG, b"port=8080\n"),
        (INNER, &original_inner),
        (OTHER, &original_other),
        ("BOOT-INF/classes/App.class", b"not edited"),
    ]);
    let home = home.join("archive-command-interop");
    std::fs::create_dir(&home).unwrap();
    let path = home.join("boot.jar");
    std::fs::write(&path, &original).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let session_id = session.id;
    let app = AppState::default();
    app.sessions.lock().await.insert(session_id, session);
    let opened = open_inner(
        app.archives.clone(),
        app.sessions.clone(),
        session_id,
        path.to_str().unwrap().into(),
        Uuid::new_v4(),
        progress(),
    )
    .await
    .unwrap();
    let archive = opened.archive_id;
    let entry = id(&opened.level, CONFIG);
    let root = local_operation(&app, archive, move |doc, _| {
        doc.write_text(&[], &entry, "port=9191\n", Encoding::Utf8)
    })
    .await
    .unwrap();
    let inner_id = id(&root, INNER);
    let inner = local_operation(&app, archive, move |doc, _| doc.level(&[inner_id]))
        .await
        .unwrap();
    let entry = id(&inner, "library.properties");
    local_operation(&app, archive, move |doc, _| {
        doc.write_text(&inner.chain, &entry, "option=new\n", Encoding::Utf8)
    })
    .await
    .unwrap();
    let save = |flags| {
        save_inner(
            app.archives.clone(),
            app.sessions.clone(),
            archive,
            flags,
            Uuid::new_v4(),
            progress(),
        )
    };
    let result = save((false, false)).await.unwrap();
    let SaveOutcome::Saved {
        backup_path, view, ..
    } = result
    else {
        panic!("{result:?}")
    };
    let updated = std::fs::read(&path).unwrap();
    assert_eq!(std::fs::read(&backup_path).unwrap(), original);
    for preserved in [MANIFEST, OTHER, "BOOT-INF/classes/App.class"] {
        assert_eq!(record(&original, preserved), record(&updated, preserved));
    }
    for name in [INNER, OTHER] {
        let mut reader = ZipArchive::new(Cursor::new(&updated)).unwrap();
        assert_eq!(
            reader.by_name(name).unwrap().compression(),
            zip::CompressionMethod::Stored
        );
    }
    assert_eq!(content(&updated, CONFIG), b"port=9191\n");
    let updated_inner = content(&updated, INNER);
    assert_eq!(
        content(&updated_inner, "library.properties"),
        b"option=new\n"
    );
    assert_eq!(
        record(&original_inner, "library.keep"),
        record(&updated_inner, "library.keep")
    );
    assert!(view.level.changes.is_empty());
    for path in [&path, Path::new(&backup_path)] {
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o7777,
            0o640
        );
    }
    let entry = id(&view.level, CONFIG);
    local_operation(&app, archive, move |doc, _| {
        doc.write_text(&[], &entry, "port=9292\n", Encoding::Utf8)
    })
    .await
    .unwrap();
    let external = jar(&[(CONFIG, b"port=5555\n"), (OTHER, &original_other)]);
    std::fs::write(&path, &external).unwrap();
    let result = save((false, false)).await.unwrap();
    assert!(
        matches!(
            result,
            SaveOutcome::RemoteChanged {
                can_confirm: true,
                link_moved: false,
                ..
            }
        ),
        "{result:?}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), external);
    let result = save((true, false)).await.unwrap();
    let SaveOutcome::Saved { backup_path, .. } = result else {
        panic!("{result:?}")
    };
    assert_eq!(std::fs::read(backup_path).unwrap(), external);
    assert_eq!(
        content(&std::fs::read(&path).unwrap(), CONFIG),
        b"port=9292\n"
    );
    let names: Vec<_> = std::fs::read_dir(&home)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 3, "unexpected temporary files: {names:?}");
    assert!(names.iter().all(|name| name == "boot.jar"
        || (name.starts_with("boot.jar.nexterm-") && name.ends_with(".bak"))));
    app.archives.close_and_wait(archive).await;
    println!("OpenSSH: archive commands preserve stored libraries and backup bytes and require a conflict confirmation");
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
async fn automatic_exit_checks_each_live_session_and_archive_revision() {
    use crate::{
        commands::app::seal_automatic,
        lifecycle::work::{ArchiveWork, PageWork},
        state::test_connected_session,
    };
    let fixture = Fixture::new(jar(&[("config.properties", b"old")])).await;
    let view = fixture.open().await;
    let mut page = PageWork {
        instance: Uuid::new_v4(),
        sequence: 1,
        sessions: [fixture.id].into_iter().collect(),
        archives: vec![ArchiveWork {
            id: view.archive_id,
            revision: view.level.revision,
            pending: false,
        }],
        archive_drafts: vec![],
        external: vec![],
        documents: vec![],
    };
    let unknown_session = Uuid::new_v4();
    fixture
        .app
        .sessions
        .lock()
        .await
        .insert(unknown_session, test_connected_session(unknown_session));
    assert!(!seal_automatic(&fixture.app, page.clone()));
    fixture.app.sessions.lock().await.remove(&unknown_session);
    let other = fixture.open().await;
    assert!(!seal_automatic(&fixture.app, page.clone()));
    fixture.app.archives.close_and_wait(other.archive_id).await;
    let edited = local_edit(&fixture.app, view.archive_id, move |doc, _| {
        doc.delete(&[], &[id(&view.level, "config.properties")], &[])
    })
    .await
    .unwrap();
    assert!(!seal_automatic(&fixture.app, page.clone()));
    page.sequence += 1;
    page.archives[0].revision = edited.revision;
    // A matching revision alone cannot certify an archive that is pending.
    assert!(!seal_automatic(&fixture.app, page.clone()));
    let reverted = local_edit(&fixture.app, view.archive_id, |doc, _| doc.discard())
        .await
        .unwrap();
    page.sequence += 1;
    page.archives[0].revision = reverted.revision;
    let slot = fixture.app.archives.get(view.archive_id).unwrap();
    assert!(seal_automatic(&fixture.app, page));
    assert!(slot.operation().is_err());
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
        json!({"outcome":"remoteChanged","canConfirm":true,"linkMoved":false})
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

#[test]
fn extracts_projected_nested_libraries_by_file_and_folder_without_publishing() {
    let deep = jar(&[("config.properties", b"old")]);
    let inner = jar(&[("components/deep.jar", &deep)]);
    let original = jar(&[("lib/inner.jar", &inner), ("lib/untouched.txt", b"same")]);
    let mut doc = Document::open(
        Uuid::nil(),
        "/srv/app.jar".into(),
        "/srv/app.jar".into(),
        original.clone(),
    )
    .unwrap();
    let inner_id = id(&doc.level(&[]).unwrap(), "lib/inner.jar");
    let deep_id = id(
        &doc.level(std::slice::from_ref(&inner_id)).unwrap(),
        "components/deep.jar",
    );
    let chain = [inner_id, deep_id];
    let config = id(&doc.level(&chain).unwrap(), "config.properties");
    doc.write_text(&chain, &config, "new", Encoding::Utf8)
        .unwrap();

    let current_inner = id(&doc.level(&[]).unwrap(), "lib/inner.jar");
    let mut limited = Budget::new(Limits {
        total_bytes: inner.len(),
        ..Limits::default()
    });
    let selected = doc
        .select(&[], std::slice::from_ref(&current_inner), &[], &mut limited)
        .unwrap();
    let read = selected.reader().unwrap();
    assert_eq!(
        read(&selected.entries[0], &mut limited).unwrap_err().code,
        "total_limit"
    );
    let cancel = CancellationToken::new();
    for (ids, folders, written) in [
        (vec![current_inner], vec![], 1),
        (vec![], vec!["lib".to_owned()], 2),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let result = extract(&doc, &[], &ids, &folders, &root, false, &cancel).unwrap();
        assert_eq!(result.written, written);
        assert!(result.skipped.is_empty());
        let extracted = std::fs::read(root.join("lib/inner.jar")).unwrap();
        let newest = content(&extracted, "components/deep.jar");
        assert_eq!(content(&newest, "config.properties"), b"new");
    }
    assert_eq!(doc.opened.as_slice(), original.as_slice());
    assert_eq!(
        content(
            &content(
                &content(&doc.opened, "lib/inner.jar"),
                "components/deep.jar"
            ),
            "config.properties"
        ),
        b"old"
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

#[test]
fn ipc_contract_matches_the_fixture_consumed_by_vitest() {
    use crate::archive::editor::{EntryView, PendingView};
    use safe_replace::{MetadataChange, Outcome, RecoveryPaths, SavedMetadata};
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../src/features/archive/contract.fixture.json"
    ))
    .unwrap();
    let nil = Uuid::nil();
    let path = "/srv/app.jar";
    let view = || ArchiveView {
        archive_id: nil,
        name: "app.jar".into(),
        path: path.into(),
        size: 42,
        level: Level {
            revision: 2,
            chain: vec!["entry-in-parent".into()],
            signed: true,
            entries: vec![EntryView {
                id: "entry-1".into(),
                name: "app.properties".into(),
                directory: false,
                size: 2,
                compressed_size: 2,
                stored: true,
                modified: None,
                signature: false,
                archive: false,
                ambiguous: false,
                state: "changed",
            }],
            changes: vec![PendingView {
                id: nil,
                path: vec!["lib.jar".into(), "old.txt".into()],
                kind: "deleted",
                size: None,
            }],
            edited_entry_id: None,
        },
    };
    assert_eq!(serde_json::to_value(view()).unwrap(), fixture["view"]);
    let mut applied = view().level;
    applied.edited_entry_id = Some(applied.entries[0].id.clone());
    assert_eq!(
        serde_json::to_value(applied).unwrap()["editedEntryId"],
        fixture["view"]["level"]["entries"][0]["id"]
    );
    assert_eq!(
        serde_json::to_value(Extracted {
            written: 1,
            skipped: vec![Skipped {
                name: "CON.txt".into(),
                code: "unsafe_name"
            }]
        })
        .unwrap(),
        fixture["extract"]
    );
    let text = [
        TextView {
            text: "hello\n".into(),
            encoding: Encoding::Utf8,
            bom: false,
            line_ending: "lf",
        },
        TextView {
            text: "café\r\n".into(),
            encoding: Encoding::Latin1,
            bom: false,
            line_ending: "crlf",
        },
        TextView {
            text: "a\r\nb\n".into(),
            encoding: Encoding::Utf8,
            bom: true,
            line_ending: "mixed",
        },
    ];
    assert_eq!(serde_json::to_value(text).unwrap(), fixture["text"]);
    for (variant, string) in [(Encoding::Utf8, "utf-8"), (Encoding::Latin1, "latin-1")] {
        assert_eq!(
            serde_json::from_value::<Encoding>(json!(string)).unwrap(),
            variant
        );
    }
    assert_eq!(
        serde_json::to_value([
            Rejection::new("stale"),
            Rejection::detail("io", "server detail")
        ])
        .unwrap(),
        fixture["rejections"]
    );
    let events = [
        TransferEvent::Started {
            transfer_id: nil,
            file_name: "app.jar".into(),
            total_bytes: 42,
            direction: TransferDirection::Upload,
        },
        TransferEvent::Progress {
            transfer_id: nil,
            bytes_transferred: 42,
            total_bytes: 42,
        },
        TransferEvent::Completed { transfer_id: nil },
        TransferEvent::Failed {
            transfer_id: nil,
            error: "cancelled".into(),
        },
    ];
    assert_eq!(serde_json::to_value(events).unwrap(), fixture["events"]);
    let change = MetadataChange {
        file: SavedMetadata {
            uid: Some(100),
            gid: Some(200),
            mode: 0o600,
        },
        backup: SavedMetadata {
            uid: Some(100),
            gid: Some(201),
            mode: 0o640,
        },
    };
    let hash = Some([42; 32]);
    for (key, raw, expected_question) in [
        (
            "remote",
            Outcome::RemoteChanged {
                path: path.into(),
                sha256: hash,
                link_moved: false,
                backup_path: Some("/srv/kept.bak".into()),
            },
            (hash, None),
        ),
        (
            "moved",
            Outcome::RemoteChanged {
                path: path.into(),
                sha256: hash,
                link_moved: true,
                backup_path: None,
            },
            (None, None),
        ),
        (
            "metadata",
            Outcome::MetadataNotPreserved {
                path: path.into(),
                detail: "chown denied".into(),
                change,
                can_confirm: true,
            },
            (hash, Some(change)),
        ),
        (
            "failed",
            Outcome::MetadataNotPreserved {
                path: path.into(),
                detail: "cannot preserve metadata".into(),
                change,
                can_confirm: false,
            },
            (None, None),
        ),
        (
            "cancelled",
            Outcome::Cancelled {
                path: path.into(),
                backup_path: Some("/srv/cancelled.bak".into()),
            },
            (None, None),
        ),
        (
            "uncertain",
            Outcome::Uncertain {
                paths: RecoveryPaths {
                    destination: path.into(),
                    current_link_target: Some("/srv/other.jar".into()),
                    temporary: Some("/srv/stage".into()),
                    backup: Some("/srv/original.bak".into()),
                },
                detail: "rename reply lost".into(),
            },
            (None, None),
        ),
        (
            "saved",
            Outcome::Saved {
                backup_path: "/srv/original.bak".into(),
            },
            (None, None),
        ),
    ] {
        let (result, questions) = save_outcome(raw, path, view(), hash, true);
        let mut expected = fixture[key].clone();
        if key == "saved" {
            expected["view"] = fixture["view"].clone();
        }
        assert_eq!(serde_json::to_value(result).unwrap(), expected, "{key}");
        assert_eq!(
            (questions.remote, questions.metadata),
            expected_question,
            "{key}"
        );
    }
}

#[tokio::test]
async fn confirmation_is_bound_to_the_seen_bytes_and_both_metadata_results() {
    let f = Fixture::new(jar(&[("app.properties", b"old")])).await;
    let opened = f.open().await;
    let archive = opened.archive_id;
    let entry = id(&opened.level, "app.properties");
    local_operation(&f.app, archive, move |doc, _| {
        doc.write_text(&[], &entry, "edited", Encoding::Utf8)
    })
    .await
    .unwrap();
    let replace_from_outside = |value: &[u8]| {
        f.disk.lock().unwrap().files.get_mut(TARGET).unwrap().bytes =
            jar(&[("app.properties", value)]);
    };
    replace_from_outside(b"one");
    assert!(matches!(
        f.save(archive, (true, true)).await,
        SaveOutcome::RemoteChanged { .. }
    ));
    local_operation(&f.app, archive, |doc, _| {
        let level = doc.level(&[])?;
        doc.write_text(
            &[],
            &id(&level, "app.properties"),
            "edited again",
            Encoding::Utf8,
        )
    })
    .await
    .unwrap();
    assert!(matches!(
        f.save(archive, (true, false)).await,
        SaveOutcome::RemoteChanged { .. }
    ));
    replace_from_outside(b"two");
    assert!(matches!(
        f.save(archive, (true, false)).await,
        SaveOutcome::RemoteChanged { .. }
    ));
    f.disk.lock().unwrap().deny_owner = true;
    assert!(matches!(
        f.save(archive, (true, false)).await,
        SaveOutcome::MetadataChange { .. }
    ));
    f.disk.lock().unwrap().deny_owner = false;
    assert!(matches!(
        f.save(archive, (true, true)).await,
        SaveOutcome::MetadataChange { .. }
    ));
    let result = f.save(archive, (true, true)).await;
    let SaveOutcome::Saved { backup_path, .. } = result else {
        panic!("{result:?}")
    };
    assert_eq!(
        content(
            &f.disk.lock().unwrap().files[&backup_path].bytes,
            "app.properties"
        ),
        b"two"
    );
    assert_eq!(content(&f.bytes(), "app.properties"), b"edited again");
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

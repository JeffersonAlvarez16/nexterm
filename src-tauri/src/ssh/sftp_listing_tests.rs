use super::*;
use russh_sftp::protocol::{
    Attrs, File, FileAttributes, Handle, Name, Packet, Status, StatusCode, Version,
};
use tokio::io::DuplexStream;

async fn request(peer: &mut DuplexStream) -> Packet {
    let len = peer.read_u32().await.unwrap() as usize;
    let mut bytes = vec![0; len];
    peer.read_exact(&mut bytes).await.unwrap();
    Packet::try_from(&mut bytes.into()).unwrap()
}

async fn reply(peer: &mut DuplexStream, kind: u8, response: impl serde::Serialize) {
    let bytes = russh_sftp::ser::to_bytes(&response).unwrap();
    peer.write_u32(bytes.len() as u32 + 1).await.unwrap();
    peer.write_u8(kind).await.unwrap();
    peer.write_all(&bytes).await.unwrap();
}

async fn status(peer: &mut DuplexStream, id: u32, status_code: StatusCode) {
    reply(
        peer,
        101,
        Status {
            id,
            status_code,
            error_message: String::new(),
            language_tag: String::new(),
        },
    )
    .await;
}

struct TestSink<F>(F);

impl<F: FnMut(Vec<FileEntry>) + Send> listing::BatchSink for TestSink<F> {
    async fn send_batch(&mut self, entries: Vec<FileEntry>) -> Result<(), AppError> {
        (self.0)(entries);
        Ok(())
    }
}

async fn collect(stream: DuplexStream, path: &str) -> Vec<FileEntry> {
    let session = listing::initialize(stream).await.unwrap();
    let mut entries = Vec::new();
    let mut sink = TestSink(|mut batch| entries.append(&mut batch));
    listing::stream_raw(
        session,
        path,
        uuid::Uuid::nil(),
        &CancellationToken::new(),
        &mut sink,
    )
    .await
    .unwrap();
    entries
}

fn attrs(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        ..FileAttributes::empty()
    }
}

fn file(name: &str, mode: u32) -> File {
    File {
        filename: name.into(),
        longname: String::new(),
        attrs: attrs(mode),
    }
}

async fn open(peer: &mut DuplexStream, path: &str) {
    assert!(matches!(request(peer).await, Packet::Init(_)));
    reply(peer, 2, Version::new()).await;
    let Packet::OpenDir(open) = request(peer).await else {
        panic!("expected OPENDIR")
    };
    assert_eq!(open.path, path);
    reply(
        peer,
        102,
        Handle {
            id: open.id,
            handle: "dir".into(),
        },
    )
    .await;
}

async fn read(peer: &mut DuplexStream) -> u32 {
    let Packet::ReadDir(read) = request(peer).await else {
        panic!("expected READDIR")
    };
    assert_eq!(read.handle.as_bytes(), b"dir");
    read.id
}

async fn read_eof_and_close(peer: &mut DuplexStream) {
    loop {
        match request(peer).await {
            Packet::ReadDir(read) => status(peer, read.id, StatusCode::Eof).await,
            Packet::Close(close) => {
                assert_eq!(close.handle.as_bytes(), b"dir");
                status(peer, close.id, StatusCode::Ok).await;
                break;
            }
            _ => panic!("expected READDIR or CLOSE, not per-file STAT"),
        }
    }
}

#[tokio::test]
async fn remote_listing_normalizes_parent_and_preserves_root() {
    for (input, opened, expected) in [
        (
            "/home/fitbank//BUZZSRI/",
            "/home/fitbank/BUZZSRI",
            "/home/fitbank/BUZZSRI/invoice.txt",
        ),
        ("/", "/", "/invoice.txt"),
    ] {
        let (stream, mut peer) = tokio::io::duplex(65536);
        let listing = async {
            let entries = collect(stream, input).await;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].path, expected);
            assert_eq!(entries[0].link_target, None);
        };
        let server = async {
            open(&mut peer, opened).await;
            let id = read(&mut peer).await;
            reply(
                &mut peer,
                104,
                Name {
                    id,
                    files: vec![
                        File::dummy("."),
                        File::dummy(".."),
                        file("invoice.txt", 0o100644),
                    ],
                },
            )
            .await;
            read_eof_and_close(&mut peer).await;
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(listing, server);
        })
        .await
        .expect("directory listing did not complete");
    }
}

#[tokio::test]
async fn remote_listing_pipelines_regular_file_batches() {
    let (stream, mut peer) = tokio::io::duplex(65536);
    let listing = async {
        let entries = collect(stream, "/invoices").await;
        let mut names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["a.txt", "b.txt"]);
    };
    let server = async {
        open(&mut peer, "/invoices").await;
        let a = read(&mut peer).await;
        let b = read(&mut peer).await;
        // The server can return responses out of order.
        reply(
            &mut peer,
            104,
            Name {
                id: b,
                files: vec![file("b.txt", 0o100644)],
            },
        )
        .await;
        reply(
            &mut peer,
            104,
            Name {
                id: a,
                files: vec![file("a.txt", 0o100644)],
            },
        )
        .await;
        read_eof_and_close(&mut peer).await;
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(listing, server);
    })
    .await
    .expect("READDIR waited for a reply before requesting the next batch");
}

#[tokio::test]
async fn eof_before_data_preserves_request_order() {
    let (stream, mut peer) = tokio::io::duplex(65536);
    let listing = async {
        let entries = collect(stream, "/out-of-order").await;
        let names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["first", "second", "already-in-flight"]);
    };
    let server = async {
        open(&mut peer, "/out-of-order").await;
        let first = read(&mut peer).await;
        let second = read(&mut peer).await;
        let eof = read(&mut peer).await;
        let in_flight = read(&mut peer).await;

        // EOF is the first reply on the wire, not the first request. Even an
        // already-issued READDIR after that request can still return data.
        status(&mut peer, eof, StatusCode::Eof).await;
        for (id, name) in [
            (in_flight, "already-in-flight"),
            (second, "second"),
            (first, "first"),
        ] {
            reply(
                &mut peer,
                104,
                Name {
                    id,
                    files: vec![file(name, 0o100644)],
                },
            )
            .await;
        }
        read_eof_and_close(&mut peer).await;
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(listing, server);
    })
    .await
    .expect("out-of-order EOF must not lose queued READDIR data");
}

#[tokio::test]
async fn abandoned_open_does_not_stall_later_listings() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::{oneshot, Semaphore};

    let slot = Arc::new(Semaphore::new(1));
    let cancel = CancellationToken::new();
    let (started, in_flight) = oneshot::channel();
    let (release, pending) = oneshot::channel();
    let first = ssh_request(
        &cancel,
        SSH_REQUEST_TIMEOUT,
        listing::acquire_listing_channel(slot.clone(), move |_| async move {
            started.send(()).unwrap();
            // The cancelled browser request has not received confirmation.
            let _ = pending.await;
            Err(AppError::NotConnected)
        }),
    );
    tokio::pin!(first);
    tokio::select! {
        begun = in_flight => begun.unwrap(),
        _ = &mut first => panic!("first listing must still be awaiting confirmation"),
    }
    cancel.cancel();
    assert!(matches!(first.await, Err(AppError::NotConnected)));

    let sends = Arc::new(AtomicUsize::new(0));
    let second_sends = sends.clone();
    let later = tokio::time::timeout(
        Duration::from_secs(1),
        listing::acquire_listing_channel(slot, move |_| async move {
            second_sends.fetch_add(1, Ordering::Relaxed);
            Err(AppError::NotConnected)
        }),
    )
    .await
    .expect("later listing waited for the abandoned CHANNEL_OPEN");
    assert!(matches!(later, Err(AppError::Sftp(ref message))
        if message == "Dedicated SFTP listing channel is busy"));
    assert_eq!(
        sends.load(Ordering::Relaxed),
        0,
        "fallback must not send a second CHANNEL_OPEN"
    );
    release.send(()).unwrap();
}

#[tokio::test]
async fn cancelled_channel_open_sends_close_after_late_confirmation() {
    use russh::{client, keys, server, ChannelId};
    use tokio::sync::{mpsc, oneshot};

    struct Peer {
        opened: mpsc::UnboundedSender<ChannelId>,
        release: Option<oneshot::Receiver<()>>,
        closed: mpsc::UnboundedSender<ChannelId>,
    }

    impl server::Handler for Peer {
        type Error = russh::Error;

        async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
            Ok(server::Auth::Accept)
        }

        async fn channel_open_session(
            &mut self,
            channel: russh::Channel<server::Msg>,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            self.opened.send(channel.id()).unwrap();
            if let Some(release) = self.release.take() {
                release.await.unwrap();
            }
            reply.accept().await;
            Ok(())
        }

        async fn channel_close(
            &mut self,
            channel: ChannelId,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            self.closed.send(channel).unwrap();
            Ok(())
        }
    }

    struct Client(keys::PublicKey);

    impl client::Handler for Client {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            key: &keys::PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            crate::ssh::known_hosts::verify_fixture_key(key, &self.0)
        }
    }

    let key = keys::PrivateKey::random(&mut ssh_rand::rng(), keys::Algorithm::Ed25519).unwrap();
    let client = Client(key.public_key().clone());
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (opened_tx, mut opened) = mpsc::unbounded_channel();
    let (release, wait) = oneshot::channel();
    let (closed_tx, mut closed) = mpsc::unbounded_channel();
    let peer = Peer {
        opened: opened_tx,
        release: Some(wait),
        closed: closed_tx,
    };

    tokio::time::timeout(Duration::from_secs(5), async {
        let (peer, client) = tokio::join!(
            server::run_stream(config, server_io, peer),
            client::connect_stream(Arc::default(), client_io, client),
        );
        let _peer = peer.unwrap();
        let mut client = client.unwrap();
        assert!(client.authenticate_none("test").await.unwrap().success());
        let ssh = Arc::new(client);
        let slot = Arc::new(tokio::sync::Semaphore::new(1));
        let cancel = CancellationToken::new();
        let open_listing = || {
            let ssh = ssh.clone();
            listing::acquire_listing_channel(slot.clone(), move |_| async move {
                ssh.channel_open_session().await.map_err(AppError::Ssh)
            })
        };
        let attempt = ssh_request(&cancel, SSH_REQUEST_TIMEOUT, open_listing());
        tokio::pin!(attempt);
        let channel = tokio::select! {
            got = opened.recv() => got.unwrap(),
            _ = &mut attempt => panic!("open completed before the server confirmed it"),
        };
        cancel.cancel();
        assert!(matches!(attempt.await, Err(AppError::NotConnected)));
        assert!(
            closed.try_recv().is_err(),
            "server has not confirmed the channel"
        );

        release.send(()).unwrap();
        assert_eq!(
            closed.recv().await,
            Some(channel),
            "the late confirmation must be closed"
        );
        let reopened = open_listing()
            .await
            .expect("a later listing should be able to open after cleanup");
        let next_channel = opened.recv().await.unwrap();
        assert_ne!(next_channel, channel);
        drop(reopened);
        assert_eq!(closed.recv().await, Some(next_channel));
    })
    .await
    .expect("in-memory SSH scenario timed out");
}

#[tokio::test]
async fn remote_listing_resolves_symlinks_concurrently_and_preserves_target_types() {
    let (stream, mut peer) = tokio::io::duplex(65536);
    let listing = async {
        let entries = collect(stream, "/links").await;
        let targets: std::collections::BTreeMap<_, _> = entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.link_target.as_deref()))
            .collect();
        assert_eq!(
            targets,
            [
                ("bad", Some("broken")),
                ("dir", Some("directory")),
                ("file", Some("file")),
                ("regular.txt", None),
            ]
            .into_iter()
            .collect()
        );
    };
    let server = async {
        open(&mut peer, "/links").await;
        let id = read(&mut peer).await;
        reply(
            &mut peer,
            104,
            Name {
                id,
                files: vec![
                    file("dir", 0o120777),
                    file("file", 0o120777),
                    file("bad", 0o120777),
                    file("regular.txt", 0o100644),
                ],
            },
        )
        .await;
        let mut stats = Vec::new();
        while stats.len() < 3 {
            match request(&mut peer).await {
                Packet::ReadDir(read) => status(&mut peer, read.id, StatusCode::Eof).await,
                Packet::Stat(stat) => stats.push(stat),
                _ => panic!("expected concurrent STAT for three symlinks"),
            }
        }
        for stat in stats.into_iter().rev() {
            match stat.path.as_str() {
                "/links/dir" => {
                    reply(
                        &mut peer,
                        105,
                        Attrs {
                            id: stat.id,
                            attrs: attrs(0o040755),
                        },
                    )
                    .await
                }
                "/links/file" => {
                    reply(
                        &mut peer,
                        105,
                        Attrs {
                            id: stat.id,
                            attrs: attrs(0o100644),
                        },
                    )
                    .await
                }
                "/links/bad" => status(&mut peer, stat.id, StatusCode::NoSuchFile).await,
                _ => panic!("stat called for a regular entry"),
            }
        }
        read_eof_and_close(&mut peer).await;
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(listing, server);
    })
    .await
    .expect("symlink STAT requests were not sent concurrently");
}

#[tokio::test]
async fn streams_75k_entries_in_bounded_batches_before_eof() {
    const TOTAL: usize = 75_123;
    const PAGE: usize = 100;
    let (stream, mut peer) = tokio::io::duplex(65536);
    let first = tokio::sync::Notify::new();
    let listing = async {
        let session = listing::initialize(stream).await.unwrap();
        let mut seen = 0;
        let mut sink = TestSink(|batch: Vec<FileEntry>| {
            assert!((1..=listing::BATCH_SIZE).contains(&batch.len()));
            if seen == 0 {
                assert_eq!(batch.len(), PAGE);
                first.notify_one();
            }
            for entry in batch {
                assert_eq!(entry.name, format!("invoice-{seen}.txt"));
                assert!(entry.link_target.is_none());
                seen += 1;
            }
        });
        listing::stream_raw(
            session,
            "/invoices",
            uuid::Uuid::nil(),
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .unwrap();
        assert_eq!(seen, TOTAL);
    };
    let server = async {
        open(&mut peer, "/invoices").await;
        for start in (0..TOTAL).step_by(PAGE) {
            let id = read(&mut peer).await;
            let files = (start..(start + PAGE).min(TOTAL))
                .map(|n| file(&format!("invoice-{n}.txt"), 0o100644))
                .collect();
            reply(&mut peer, 104, Name { id, files }).await;
            if start == 0 {
                first.notified().await;
            }
        }
        read_eof_and_close(&mut peer).await;
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(listing, server);
    })
    .await
    .expect("first batch must arrive before the rest of the directory is available");
}

#[tokio::test]
async fn cancelled_listing_closes_only_its_channel_without_a_read_reply() {
    let (stream, mut peer) = tokio::io::duplex(65536);
    let cancel = CancellationToken::new();
    let listing = async {
        let session = listing::initialize(stream).await.unwrap();
        let mut sink = TestSink(|_| panic!("cancelled listing emitted a batch"));
        let result =
            listing::stream_raw(session, "/slow", uuid::Uuid::nil(), &cancel, &mut sink).await;
        assert!(matches!(result, Err(AppError::TransferCancelled)));
    };
    let server = async {
        open(&mut peer, "/slow").await;
        let _ = read(&mut peer).await;
        cancel.cancel();
        let mut queued_requests = Vec::new();
        peer.read_to_end(&mut queued_requests).await.unwrap();
        assert!(
            queued_requests.len() < 1024,
            "more than the bounded read window was queued"
        );
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(listing, server);
    })
    .await
    .expect("listing cancellation waited for a stalled READDIR");
}

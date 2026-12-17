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
    reply(peer, 101, Status {
        id, status_code, error_message: String::new(), language_tag: String::new(),
    }).await;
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
    listing::stream_raw(session, path, uuid::Uuid::nil(), &CancellationToken::new(), &mut sink).await.unwrap();
    entries
}

fn attrs(mode: u32) -> FileAttributes {
    FileAttributes { permissions: Some(mode), ..FileAttributes::empty() }
}

fn file(name: &str, mode: u32) -> File {
    File { filename: name.into(), longname: String::new(), attrs: attrs(mode) }
}

async fn open(peer: &mut DuplexStream, path: &str) {
    assert!(matches!(request(peer).await, Packet::Init(_)));
    reply(peer, 2, Version::new()).await;
    let Packet::OpenDir(open) = request(peer).await else { panic!("expected OPENDIR") };
    assert_eq!(open.path, path);
    reply(peer, 102, Handle { id: open.id, handle: "dir".into() }).await;
}

async fn read(peer: &mut DuplexStream) -> u32 {
    let Packet::ReadDir(read) = request(peer).await else { panic!("expected READDIR") };
    assert_eq!(read.handle, "dir");
    read.id
}

async fn read_eof_and_close(peer: &mut DuplexStream) {
    loop {
        match request(peer).await {
            Packet::ReadDir(read) => status(peer, read.id, StatusCode::Eof).await,
            Packet::Close(close) => {
                assert_eq!(close.handle, "dir");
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
        ("/home/fitbank//BUZZSRI/", "/home/fitbank/BUZZSRI", "/home/fitbank/BUZZSRI/invoice.txt"),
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
            reply(&mut peer, 104, Name { id, files: vec![File::dummy("."), File::dummy(".."), file("invoice.txt", 0o100644)] }).await;
            read_eof_and_close(&mut peer).await;
        };
        tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(listing, server); })
            .await.expect("directory listing did not complete");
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
        reply(&mut peer, 104, Name { id: b, files: vec![file("b.txt", 0o100644)] }).await;
        reply(&mut peer, 104, Name { id: a, files: vec![file("a.txt", 0o100644)] }).await;
        read_eof_and_close(&mut peer).await;
    };
    tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(listing, server); })
        .await.expect("READDIR waited for a reply before requesting the next batch");
}

#[tokio::test]
async fn remote_listing_resolves_symlinks_concurrently_and_preserves_target_types() {
    let (stream, mut peer) = tokio::io::duplex(65536);
    let listing = async {
        let entries = collect(stream, "/links").await;
        let targets: std::collections::BTreeMap<_, _> = entries.iter()
            .map(|entry| (entry.name.as_str(), entry.link_target.as_deref())).collect();
        assert_eq!(targets, [
            ("bad", Some("broken")), ("dir", Some("directory")), ("file", Some("file")),
            ("regular.txt", None),
        ].into_iter().collect());
    };
    let server = async {
        open(&mut peer, "/links").await;
        let id = read(&mut peer).await;
        reply(&mut peer, 104, Name { id, files: vec![file("dir", 0o120777), file("file", 0o120777), file("bad", 0o120777), file("regular.txt", 0o100644)] }).await;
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
                "/links/dir" => reply(&mut peer, 105, Attrs { id: stat.id, attrs: attrs(0o040755) }).await,
                "/links/file" => reply(&mut peer, 105, Attrs { id: stat.id, attrs: attrs(0o100644) }).await,
                "/links/bad" => status(&mut peer, stat.id, StatusCode::NoSuchFile).await,
                _ => panic!("stat called for a regular entry"),
            }
        }
        read_eof_and_close(&mut peer).await;
    };
    tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(listing, server); })
        .await.expect("symlink STAT requests were not sent concurrently");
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
        listing::stream_raw(session, "/invoices", uuid::Uuid::nil(), &CancellationToken::new(), &mut sink).await.unwrap();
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
    tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(listing, server); })
        .await.expect("first batch must arrive before the rest of the directory is available");
}

#[tokio::test]
async fn cancelled_listing_closes_only_its_channel_without_a_read_reply() {
    let (stream, mut peer) = tokio::io::duplex(65536);
    let cancel = CancellationToken::new();
    let listing = async {
        let session = listing::initialize(stream).await.unwrap();
        let mut sink = TestSink(|_| panic!("cancelled listing emitted a batch"));
        let result = listing::stream_raw(session, "/slow", uuid::Uuid::nil(), &cancel, &mut sink).await;
        assert!(matches!(result, Err(AppError::TransferCancelled)));
    };
    let server = async {
        open(&mut peer, "/slow").await;
        let _ = read(&mut peer).await;
        cancel.cancel();
        let mut queued_requests = Vec::new();
        peer.read_to_end(&mut queued_requests).await.unwrap();
        assert!(queued_requests.len() < 1024, "more than the bounded read window was queued");
    };
    tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(listing, server); })
        .await.expect("listing cancellation waited for a stalled READDIR");
}

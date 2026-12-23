//! Local phone audit: only typed events, opaque IDs and fixed result codes.
use std::{
    io,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError},
        Arc,
    },
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::agent::audit::AuditLog;

use super::{endpoint::check_parent, wire::Code};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Event {
    Enable,
    Disable,
    Revoke,
    Pairing,
    Authenticate,
    #[serde(rename = "session.open")]
    SessionOpen,
    #[serde(rename = "terminal.open")]
    TerminalOpen,
    #[serde(rename = "terminal.close")]
    TerminalClose,
    #[serde(rename = "sftp.list")]
    List,
    #[serde(rename = "sftp.stat")]
    Stat,
    #[serde(rename = "sftp.download")]
    Download,
    #[serde(rename = "sftp.upload")]
    Upload,
}

impl Event {
    pub(super) fn operation(op: &str) -> Option<Self> {
        Some(match op {
            "session.open" => Self::SessionOpen,
            "terminal.open" => Self::TerminalOpen,
            "sftp.list" => Self::List,
            "sftp.stat" => Self::Stat,
            "sftp.download" => Self::Download,
            "sftp.upload" => Self::Upload,
            _ => return None,
        })
    }
}

/// A channel operation whose normal result is queued before its final reply.
/// Dropping a connection with unfinished work records cancellation.
pub(super) struct Activity {
    audit: Arc<Audit>,
    event: Option<Event>,
    device: Uuid,
    session: Uuid,
}

impl Activity {
    pub(super) fn new(audit: Arc<Audit>, event: Event, device: Uuid, session: Uuid) -> Self {
        Self {
            audit,
            event: Some(event),
            device,
            session,
        }
    }

    pub(super) fn finish(&mut self, code: Option<Code>) {
        if let Some(event) = self.event.take() {
            self.audit.record(
                event,
                Some(self.device),
                Some(self.session),
                Outcome::from_error(code),
            );
        }
    }

    pub(super) fn opened_terminal(&mut self) {
        self.finish(None);
        self.event = Some(Event::TerminalClose);
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        self.finish(Some(Code::Canceled));
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum LocalResult {
    Ok,
    Failed,
    Allowed,
    Denied,
    CleanupWarning,
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Outcome {
    Local(LocalResult),
    Protocol(Code),
}

impl From<LocalResult> for Outcome {
    fn from(result: LocalResult) -> Self {
        Self::Local(result)
    }
}

impl From<Code> for Outcome {
    fn from(code: Code) -> Self {
        Self::Protocol(code)
    }
}

impl Outcome {
    pub(super) fn from_error(code: Option<Code>) -> Self {
        code.map_or_else(|| LocalResult::Ok.into(), Into::into)
    }
}

#[derive(Serialize)]
struct Record {
    timestamp: DateTime<Utc>,
    event: Event,
    device: Option<Uuid>,
    session: Option<Uuid>,
    result: Outcome,
}

const QUEUE_CAPACITY: usize = 256;
const DRAIN_BUDGET: Duration = Duration::from_millis(150);

enum Message {
    Record(Record),
    Drain(tokio::sync::oneshot::Sender<()>),
}

pub(super) struct Audit {
    pub(super) parent: PathBuf,
    queue: SyncSender<Message>,
    dropped: Arc<AtomicU64>,
    #[cfg(test)]
    pub(super) delay_ms: Arc<AtomicU64>,
}

impl Audit {
    pub(super) fn new(parent: PathBuf) -> Self {
        let (queue, receiver) = sync_channel(QUEUE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        #[cfg(test)]
        let delay_ms = Arc::new(AtomicU64::new(0));
        let worker = Writer {
            parent: parent.clone(),
            log: None,
            dropped: dropped.clone(),
            #[cfg(test)]
            delay_ms: delay_ms.clone(),
        };
        if std::thread::Builder::new()
            .name("phone-audit".into())
            .spawn(move || worker.run(receiver))
            .is_err()
        {
            tracing::warn!("Could not start phone activity audit writer");
        }
        Self {
            parent,
            queue,
            dropped,
            #[cfg(test)]
            delay_ms,
        }
    }

    pub(super) fn record(
        &self,
        event: Event,
        device: Option<Uuid>,
        session: Option<Uuid>,
        result: impl Into<Outcome>,
    ) {
        let message = Message::Record(Record {
            timestamp: Utc::now(),
            event,
            device,
            session,
            result: result.into(),
        });
        match self.queue.try_send(message) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    pub(super) async fn drain(&self) {
        let _ = tokio::time::timeout(DRAIN_BUDGET, async {
            let (done, wait) = tokio::sync::oneshot::channel();
            let mut barrier = Message::Drain(done);
            loop {
                match self.queue.try_send(barrier) {
                    Ok(()) => {
                        let _ = wait.await;
                        return;
                    }
                    Err(TrySendError::Full(message)) => {
                        barrier = message;
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(TrySendError::Disconnected(_)) => return,
                }
            }
        })
        .await;
    }
}

struct Writer {
    parent: PathBuf,
    log: Option<AuditLog>,
    dropped: Arc<AtomicU64>,
    #[cfg(test)]
    delay_ms: Arc<AtomicU64>,
}

impl Writer {
    fn run(mut self, receiver: Receiver<Message>) {
        let mut last_report = Instant::now();
        loop {
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(Message::Record(record)) => {
                    #[cfg(test)]
                    std::thread::sleep(Duration::from_millis(self.delay_ms.load(Relaxed)));
                    if self.append(record).is_err() {
                        tracing::warn!("Could not append phone activity audit record");
                    }
                    if last_report.elapsed() >= Duration::from_secs(1) {
                        self.report_dropped();
                        last_report = Instant::now();
                    }
                }
                Ok(Message::Drain(done)) => {
                    self.report_dropped();
                    let _ = done.send(());
                }
                Err(RecvTimeoutError::Timeout) => self.report_dropped(),
                Err(RecvTimeoutError::Disconnected) => {
                    self.report_dropped();
                    return;
                }
            }
        }
    }

    fn report_dropped(&mut self) {
        let dropped = self.dropped.swap(0, Relaxed);
        if dropped != 0
            && self
                .append(serde_json::json!({
                    "timestamp": Utc::now(), "event": "dropped", "count": dropped,
                }))
                .is_err()
        {
            self.dropped.fetch_add(dropped, Relaxed);
            tracing::warn!("Could not append phone audit overflow summary");
        }
    }

    fn append(&mut self, record: impl Serialize) -> io::Result<()> {
        if self.log.is_none() {
            // Lifecycle commands own this directory. An asynchronously logged
            // failure must not create it after a rejected storage operation.
            check_parent(&self.parent, false)?;
            self.log = Some(AuditLog::with_max_file_bytes(
                self.parent.join("phone-audit.jsonl"),
                1024 * 1024,
            )?);
        }
        if let Some(log) = &self.log {
            log.append_record(record)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_counts_dropped_records_in_one_summary() {
        let (_scratch, path) = crate::remote::tests::data();
        let parent = path.join("remote");
        check_parent(&parent, true).unwrap();
        let (queue, receiver) = sync_channel(1);
        let dropped = Arc::new(AtomicU64::new(0));
        let audit = Audit {
            parent: parent.clone(),
            queue,
            dropped: dropped.clone(),
            delay_ms: Arc::default(),
        };
        for _ in 0..4 {
            audit.record(Event::Enable, None, None, LocalResult::Ok);
        }
        drop(audit);
        Writer {
            parent: parent.clone(),
            log: None,
            dropped,
            delay_ms: Arc::default(),
        }
        .run(receiver);
        let rows: Vec<serde_json::Value> =
            std::fs::read_to_string(parent.join("phone-audit.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["event"], "enable");
        assert_eq!(rows[1]["event"], "dropped");
        assert_eq!(rows[1]["count"], 3);
        assert_eq!(rows[1].as_object().unwrap().len(), 3);
    }
}

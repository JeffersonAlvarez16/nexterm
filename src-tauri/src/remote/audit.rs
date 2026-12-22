//! Local phone audit: only typed events, opaque IDs and fixed result codes.
use std::{
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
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
            "terminal.open" => Self::TerminalOpen,
            "sftp.list" => Self::List,
            "sftp.stat" => Self::Stat,
            "sftp.download" => Self::Download,
            "sftp.upload" => Self::Upload,
            _ => return None,
        })
    }
}

/// A channel operation whose normal result is recorded before its final reply.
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

pub(super) struct Audit {
    pub(super) parent: PathBuf,
    writer: Mutex<Option<AuditLog>>,
}

impl Audit {
    pub(super) fn new(parent: PathBuf) -> Self {
        Self {
            parent,
            writer: Mutex::default(),
        }
    }

    pub(super) fn record(
        &self,
        event: Event,
        device: Option<Uuid>,
        session: Option<Uuid>,
        result: impl Into<Outcome>,
    ) {
        if self
            .append(Record {
                timestamp: Utc::now(),
                event,
                device,
                session,
                result: result.into(),
            })
            .is_err()
        {
            tracing::warn!("Could not append phone activity audit record");
        }
    }

    fn append(&self, record: Record) -> io::Result<()> {
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| io::Error::other("Phone audit lock poisoned"))?;
        check_parent(&self.parent, true)?;
        if writer.is_none() {
            *writer = Some(AuditLog::with_max_file_bytes(
                self.parent.join("phone-audit.jsonl"),
                1024 * 1024,
            )?);
        }
        if let Some(writer) = writer.as_ref() {
            writer.append_record(record)?;
        }
        Ok(())
    }
}

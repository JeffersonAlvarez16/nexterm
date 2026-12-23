use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{io, num::NonZeroU32};
use tokio::io::{AsyncRead, AsyncReadExt};
use uuid::Uuid;

pub(super) const VERSION: u32 = 1;
pub(super) const MAX_CHUNK: usize = 32 * 1024;
const MAX_JSON: usize = 64 * 1024;
const DATA_HEADER: usize = 12;
pub(super) const DATA_OFFSET: usize = 5 + DATA_HEADER;
const CONTROL: u8 = 1;
const DATA: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum Code {
    ProtocolError,
    VersionUnsupported,
    Unauthenticated,
    DeviceUnknown,
    DeviceRevoked,
    DeviceBusy,
    Forbidden,
    SessionGone,
    ProfileGone,
    VaultLocked,
    NeedsDesktop,
    ConnectFailed,
    InvalidParams,
    TerminalFailed,
    SftpFailed,
    NotAFile,
    Exists,
    OutcomeUnknown,
    // Retained for the v1 wire contract; staged overwrites no longer unlink the destination.
    #[allow(dead_code)]
    DestinationRemoved,
    Unsupported,
    Backpressure,
    Canceled,
    Timeout,
    PairingBusy,
    PairingDenied,
    PairingExpired,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Control {
    Hello {
        versions: Vec<u32>,
    },
    Request {
        rid: String,
        op: String,
        #[serde(default)]
        params: Map<String, Value>,
    },
    Credit {
        channel: NonZeroU32,
        bytes: NonZeroU32,
    },
    Cancel {
        channel: Option<NonZeroU32>,
        rid: Option<String>,
    },
    Close {
        channel: NonZeroU32,
    },
    Ping,
    #[serde(rename = "pair.start", rename_all = "camelCase")]
    PairStart {
        desktop_id: Uuid,
        invite_id: Uuid,
        device_id: Uuid,
        client_nonce: String,
        name: String,
    },
    #[serde(rename = "pair.proof")]
    PairProof {
        proof: String,
    },
    #[serde(rename = "auth.start", rename_all = "camelCase")]
    AuthStart {
        desktop_id: Uuid,
        device_id: Uuid,
        client_nonce: String,
    },
    #[serde(rename = "auth.proof")]
    AuthProof {
        proof: String,
    },
    #[serde(other)]
    Other,
}

pub(super) enum Frame {
    Control(Control),
    Data(u32, u64, Vec<u8>),
}

pub(super) enum ReadError {
    Malformed,
    Transport,
}

impl From<io::Error> for ReadError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            Self::Malformed
        } else {
            Self::Transport
        }
    }
}

pub(super) async fn read(rx: &mut (impl AsyncRead + Unpin)) -> Result<Option<Frame>, ReadError> {
    let mut prefix = [0; 4];
    if rx.read(&mut prefix[..1]).await? == 0 {
        return Ok(None);
    }
    rx.read_exact(&mut prefix[1..]).await?;
    let length = u32::from_be_bytes(prefix) as usize;
    if !(2..=1 + MAX_JSON).contains(&length) {
        return Err(ReadError::Malformed);
    }
    let len = length - 1;
    match rx.read_u8().await? {
        CONTROL => {
            let mut bytes = vec![0; len];
            rx.read_exact(&mut bytes).await?;
            let json = std::str::from_utf8(&bytes).map_err(|_| ReadError::Malformed)?;
            if !json
                .trim_start_matches([' ', '\t', '\r', '\n'])
                .starts_with('{')
            {
                return Err(ReadError::Malformed);
            }
            let control = serde_json::from_str(json).map_err(|_| ReadError::Malformed)?;
            Ok(Some(Frame::Control(control)))
        }
        DATA if (DATA_HEADER + 1..=DATA_HEADER + MAX_CHUNK).contains(&len) => {
            let channel = rx.read_u32().await?;
            let sequence = rx.read_u64().await?;
            let mut bytes = vec![0; len - DATA_HEADER];
            rx.read_exact(&mut bytes).await?;
            Ok(Some(Frame::Data(channel, sequence, bytes)))
        }
        _ => Err(ReadError::Malformed),
    }
}

fn prefix(kind: u8, len: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(5 + len);
    bytes.extend_from_slice(&((1 + len) as u32).to_be_bytes());
    bytes.push(kind);
    bytes
}

pub(super) fn control(value: Value) -> Vec<u8> {
    let json = value.to_string();
    debug_assert!(json.len() <= MAX_JSON);
    control_json(&json)
}

pub(super) fn bounded_control(value: Value) -> Result<Vec<u8>, Code> {
    let json = value.to_string();
    if json.len() > MAX_JSON {
        return Err(Code::Backpressure);
    }
    Ok(control_json(&json))
}

fn control_json(json: &str) -> Vec<u8> {
    let mut bytes = prefix(CONTROL, json.len());
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

pub(super) fn data(channel: u32, sequence: u64, chunk: &[u8]) -> Vec<u8> {
    let mut bytes = prefix(DATA, DATA_HEADER + chunk.len());
    bytes.extend_from_slice(&channel.to_be_bytes());
    bytes.extend_from_slice(&sequence.to_be_bytes());
    bytes.extend_from_slice(chunk);
    bytes
}

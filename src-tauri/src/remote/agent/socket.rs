use std::{io, sync::Arc, time::Duration};

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UnixStream,
    task::spawn_blocking,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    operations::{Aliases, Rejection, Request},
    Agent, Lease, Service,
};
use crate::remote::pair_crypto::{decode, encode, Transcript};

const CLIENT: &[u8] = b"nexterm-v1/agent/client\0";
const SERVER: &[u8] = b"nexterm-v1/agent/server\0";
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(120);
const INBOUND: usize = 16 * 1024;
const OUTBOUND: usize = 7 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Auth {
    #[serde(rename = "auth.start")]
    Start {
        version: u32,
        agent_id: Uuid,
        client_nonce: String,
    },
    #[serde(rename = "auth.proof")]
    Proof { proof: String },
}

#[derive(Debug)]
pub(super) enum ReadError {
    Closed,
    Rejected(Rejection),
}

pub(super) async fn read_frame<T: serde::de::DeserializeOwned>(
    rx: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> Result<T, ReadError> {
    let mut header = [0; 4];
    header[0] = rx.read_u8().await.map_err(|_| ReadError::Closed)?;
    let malformed = |_| ReadError::Rejected(Rejection::Malformed);
    rx.read_exact(&mut header[1..]).await.map_err(malformed)?;
    let len = u32::from_be_bytes(header) as usize;
    if len > 1 + limit {
        return Err(ReadError::Rejected(Rejection::OversizedFrame));
    }
    if len < 2 || rx.read_u8().await.map_err(malformed)? != 1 {
        return Err(ReadError::Rejected(Rejection::Malformed));
    }
    let mut body = vec![0; len - 1];
    rx.read_exact(&mut body).await.map_err(malformed)?;
    serde_json::from_slice(&body).map_err(|_| ReadError::Rejected(Rejection::Malformed))
}

pub(super) async fn write_frame(
    tx: &mut (impl AsyncWrite + Unpin),
    value: Value,
) -> io::Result<()> {
    let body = serde_json::to_vec(&value)?;
    if body.len() > OUTBOUND {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oversized agent frame",
        ));
    }
    tx.write_u32((1 + body.len()) as u32).await?;
    tx.write_u8(1).await?;
    tx.write_all(&body).await
}

async fn authenticate(
    stream: &mut UnixStream,
    service: &Service,
    epoch: Uuid,
) -> Result<(Agent, Arc<Lease>), Rejection> {
    let failure = Rejection::Authentication;
    let frame_rejection = |error| match error {
        ReadError::Closed => failure,
        ReadError::Rejected(reason) => reason,
    };
    let Auth::Start {
        version: 1,
        agent_id,
        client_nonce,
    } = read_frame(stream, INBOUND).await.map_err(frame_rejection)?
    else {
        return Err(failure);
    };
    let nonce = decode(&client_nonce).map_err(|_| failure)?;
    let (agent, lease) = service.identity(agent_id).ok_or(failure)?;
    let transcript = Transcript::new(service.instance, epoch, agent_id, nonce, None);
    write_frame(
        stream,
        json!({"type":"auth.challenge", "instance_id":service.instance,
        "epoch":epoch, "server_nonce":encode(transcript.server_nonce)}),
    )
    .await
    .map_err(|_| failure)?;
    let Auth::Proof { proof } = read_frame(stream, INBOUND).await.map_err(frame_rejection)? else {
        return Err(failure);
    };
    let proof = decode(&proof).map_err(|_| failure)?;
    let keys = service.keys.clone();
    let key = spawn_blocking(move || keys.get(agent_id))
        .await
        .map_err(|_| failure)?
        .map_err(|_| failure)?;
    transcript
        .verify(&key, CLIENT, &proof)
        .map_err(|_| failure)?;
    service
        .with_live_agent(agent_id, &lease, |_| ())
        .map_err(|_| failure)?;
    write_frame(
        stream,
        json!({"type":"auth.ok", "proof":transcript.tag(&key, SERVER)}),
    )
    .await
    .map_err(|_| failure)?;
    Ok((agent, lease))
}

fn parse_request(mut message: Value) -> Result<Request, Rejection> {
    let fields = message.as_object_mut().ok_or(Rejection::Malformed)?;
    fields.remove("rid");
    if fields.remove("type").as_ref().and_then(Value::as_str) != Some("request") {
        return Err(Rejection::Malformed);
    }
    match fields.get("op").and_then(Value::as_str) {
        Some("list_hosts" | "run_command" | "list_dir" | "read_file") => (),
        Some(_) => return Err(Rejection::UnknownOperation),
        None => return Err(Rejection::Malformed),
    }
    serde_json::from_value::<Request>(Value::Object(std::mem::take(fields)))
        .ok()
        .filter(Request::valid)
        .ok_or(Rejection::Malformed)
}

pub(super) async fn peer(
    mut stream: UnixStream,
    service: Arc<Service>,
    link: CancellationToken,
    epoch: Uuid,
) {
    let auth = tokio::select! {
        biased;
        _ = link.cancelled() => return,
        auth = timeout(AUTH_TIMEOUT, authenticate(&mut stream, &service, epoch)) => {
            auth.unwrap_or(Err(Rejection::Authentication))
        }
    };
    let (agent, lease) = match auth {
        Ok(identity) => identity,
        Err(reason) => {
            // Not even a syntactically valid claimed UUID is trustworthy before proof.
            service.reject(None, reason, "UNAUTHENTICATED").await;
            let _ = timeout(
                AUTH_TIMEOUT,
                write_frame(
                    &mut stream,
                    json!({"type":"error", "error":"UNAUTHENTICATED"}),
                ),
            )
            .await;
            return;
        }
    };
    let (mut rx, mut tx) = stream.into_split();
    let mut aliases = Aliases::default();
    loop {
        let message = tokio::select! {
            biased;
            _ = link.cancelled() => return,
            _ = lease.stop.cancelled() => return,
            message = timeout(IDLE, read_frame::<Value>(&mut rx, INBOUND)) => message,
        };
        let message = match message {
            Ok(Ok(message)) => message,
            Ok(Err(ReadError::Rejected(reason))) => {
                service
                    .reject(Some(&agent), reason, "INVALID_REQUEST")
                    .await;
                return;
            }
            Ok(Err(ReadError::Closed)) | Err(_) => return,
        };
        let Some(rid) = message
            .get("rid")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .map(str::to_owned)
        else {
            service
                .reject(Some(&agent), Rejection::Malformed, "INVALID_REQUEST")
                .await;
            return;
        };
        let request = parse_request(message);
        let stop = link.child_token();
        let operation = service.dispatch(&agent, &lease, &mut aliases, request, &stop);
        tokio::pin!(operation);
        let result = tokio::select! {
            biased;
            _ = lease.stop.cancelled() => { stop.cancel(); let _ = operation.await; return; }
            _ = link.cancelled() => { stop.cancel(); let _ = operation.await; return; }
            // Strictly one request per socket: EOF or pipelining abandons this request.
            _ = rx.read_u8() => { stop.cancel(); let _ = operation.await; return; }
            result = &mut operation => result,
        };
        let response = match result {
            Ok(result) => json!({"type":"response", "rid":rid, "result":result}),
            Err(error) => json!({"type":"response", "rid":rid, "error":error}),
        };
        let sent = tokio::select! {
            biased;
            _ = link.cancelled() => return,
            _ = lease.stop.cancelled() => return,
            sent = timeout(AUTH_TIMEOUT, write_frame(&mut tx, response)) => sent,
        };
        if !matches!(sent, Ok(Ok(()))) {
            return;
        }
    }
}

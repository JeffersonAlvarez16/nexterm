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
    operations::{Aliases, Request},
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

pub(super) async fn read_frame<T: serde::de::DeserializeOwned>(
    rx: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<T> {
    let len = rx.read_u32().await? as usize;
    if !(2..=1 + limit).contains(&len) || rx.read_u8().await? != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid agent frame",
        ));
    }
    let mut body = vec![0; len - 1];
    rx.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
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
) -> io::Result<(Agent, Arc<Lease>)> {
    let Auth::Start {
        version: 1,
        agent_id,
        client_nonce,
    } = read_frame(stream, INBOUND).await?
    else {
        return Err(auth_error());
    };
    let nonce = decode(&client_nonce).map_err(|_| auth_error())?;
    let (agent, lease) = service.identity(agent_id).ok_or_else(auth_error)?;
    let transcript = Transcript::new(service.instance, epoch, agent_id, nonce, None);
    write_frame(
        stream,
        json!({"type":"auth.challenge", "instance_id":service.instance,
        "epoch":epoch, "server_nonce":encode(transcript.server_nonce)}),
    )
    .await?;
    let Auth::Proof { proof } = read_frame(stream, INBOUND).await? else {
        return Err(auth_error());
    };
    let proof = decode(&proof).map_err(|_| auth_error())?;
    let keys = service.keys.clone();
    let key = spawn_blocking(move || keys.get(agent_id))
        .await
        .map_err(|_| auth_error())?
        .map_err(|_| auth_error())?;
    transcript
        .verify(&key, CLIENT, &proof)
        .map_err(|_| auth_error())?;
    if lease.stop.is_cancelled() {
        return Err(auth_error());
    }
    write_frame(
        stream,
        json!({"type":"auth.ok", "proof":transcript.tag(&key, SERVER)}),
    )
    .await?;
    Ok((agent, lease))
}

fn auth_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Agent authentication failed",
    )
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
        auth = timeout(AUTH_TIMEOUT, authenticate(&mut stream, &service, epoch)) => auth,
    };
    let Ok(Ok((agent, lease))) = auth else {
        let _ = timeout(
            AUTH_TIMEOUT,
            write_frame(
                &mut stream,
                json!({"type":"error", "error":"UNAUTHENTICATED"}),
            ),
        )
        .await;
        return;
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
        let Ok(Ok(mut message)) = message else {
            return;
        };
        let Some(rid) = message
            .get("rid")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .map(str::to_owned)
        else {
            service.invalid(&agent).await;
            return;
        };
        let request = message
            .as_object_mut()
            .and_then(|fields| {
                fields.remove("rid");
                (fields.remove("type").as_ref().and_then(Value::as_str) == Some("request"))
                    .then(|| std::mem::take(fields))
            })
            .and_then(|fields| serde_json::from_value::<Request>(Value::Object(fields)).ok());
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

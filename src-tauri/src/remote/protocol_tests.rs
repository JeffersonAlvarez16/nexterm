use super::protocol::{run, Channels, Code};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{
    io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::Notify,
    task::JoinHandle,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

pub(super) fn control(value: Value) -> Vec<u8> {
    wire(1, value.to_string().as_bytes())
}

fn wire(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = ((payload.len() + 1) as u32).to_be_bytes().to_vec();
    frame.push(kind);
    frame.extend(payload);
    frame
}

pub(super) fn binary(channel: u32, seq: u64, bytes: &[u8]) -> Vec<u8> {
    let mut payload = channel.to_be_bytes().to_vec();
    payload.extend(seq.to_be_bytes());
    payload.extend(bytes);
    wire(2, &payload)
}

pub(super) async fn read_control(stream: &mut (impl AsyncReadExt + Unpin)) -> Value {
    let (kind, bytes) = read_wire(stream).await;
    assert_eq!(kind, 1);
    serde_json::from_slice(&bytes).unwrap()
}

pub(super) async fn read_wire(stream: &mut (impl AsyncReadExt + Unpin)) -> (u8, Vec<u8>) {
    timeout(Duration::from_secs(1), async {
        let length = stream.read_u32().await.unwrap();
        assert!((2..=65_537).contains(&length));
        let kind = stream.read_u8().await.unwrap();
        let mut bytes = vec![0; length as usize - 1];
        stream.read_exact(&mut bytes).await.unwrap();
        (kind, bytes)
    })
    .await
    .expect("peer did not send a complete frame")
}

async fn send(stream: &mut DuplexStream, json: Value) {
    timeout(Duration::from_secs(1), stream.write_all(&control(json)))
        .await
        .unwrap()
        .unwrap();
}

async fn hello(stream: &mut DuplexStream) {
    send(stream, json!({"type":"hello","versions":[2,1]})).await;
    assert_eq!(
        read_control(stream).await,
        json!({"type":"hello.ok","version":1})
    );
}

fn peer(
    capacity: usize,
    channels: Channels,
    receive: impl FnMut(u32, Vec<u8>) -> Result<bool, Code> + Send + 'static,
) -> (DuplexStream, CancellationToken, JoinHandle<()>) {
    let (client, server) = duplex(capacity);
    let stop = CancellationToken::new();
    (
        client,
        stop.clone(),
        tokio::spawn(run(server, stop, channels, receive)),
    )
}

async fn eof(mut client: DuplexStream, worker: JoinHandle<()>) {
    timeout(Duration::from_secs(1), async {
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        worker.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn remote_v1_short_reads_negotiation_and_no_operation_dispatch() {
    let (mut client, _, worker) = peer(5, Channels::default(), |_, _| unreachable!());
    for byte in control(json!({"type":"hello","versions":[1,2]})) {
        client.write_u8(byte).await.unwrap();
        tokio::task::yield_now().await;
    }
    assert_eq!(
        read_control(&mut client).await,
        json!({"type":"hello.ok","version":1})
    );
    for (rid, op) in [("r1", "terminal.open"), ("r2", "other")] {
        send(
            &mut client,
            json!({"type":"request","rid":rid,"op":op,"params":{}}),
        )
        .await;
        assert_eq!(
            read_control(&mut client).await,
            json!({"type":"response","rid":rid,"error":{"code":"UNAUTHENTICATED"}})
        );
    }
    send(&mut client, json!({"type":"unknown"})).await;
    assert_eq!(
        read_control(&mut client).await,
        json!({"type":"error","code":"UNSUPPORTED"})
    );
    client.shutdown().await.unwrap();
    eof(client, worker).await;
}

#[tokio::test]
async fn remote_v1_fatal_errors_reply_then_close() {
    for (bytes, code, half_close) in [
        (0u32.to_be_bytes().to_vec(), "PROTOCOL_ERROR", false),
        (1u32.to_be_bytes().to_vec(), "PROTOCOL_ERROR", false),
        (65_538u32.to_be_bytes().to_vec(), "PROTOCOL_ERROR", false),
        (vec![0, 0, 0, 2, 3], "PROTOCOL_ERROR", false),
        (vec![0, 0, 0x80, 14, 2], "PROTOCOL_ERROR", false),
        (wire(1, b"{bad"), "PROTOCOL_ERROR", false),
        (wire(1, b"\"hello\""), "PROTOCOL_ERROR", false),
        (
            wire(
                1,
                b"{\"type\":\"hello\",\"versions\":[1],\"unused\":\"\xff\"}",
            ),
            "PROTOCOL_ERROR",
            false,
        ),
        (vec![0, 0], "PROTOCOL_ERROR", true),
        (vec![0, 0, 0, 3, 1, b'{'], "PROTOCOL_ERROR", true),
        (
            control(json!({"type":"hello","versions":[2]})),
            "VERSION_UNSUPPORTED",
            false,
        ),
        (control(json!({"type":"ping"})), "PROTOCOL_ERROR", false),
    ] {
        let (mut client, _, worker) = peer(128, Channels::default(), |_, _| unreachable!());
        client.write_all(&bytes).await.unwrap();
        if half_close {
            client.shutdown().await.unwrap();
        }
        assert_eq!(
            read_control(&mut client).await,
            json!({"type":"error","code":code})
        );
        eof(client, worker).await;
    }
}

#[tokio::test]
async fn remote_v1_rejects_binary_without_channel_setup() {
    let (mut client, _, worker) = peer(128, Channels::default(), |_, _| unreachable!());
    hello(&mut client).await;
    client.write_all(&binary(1, 1, &[0xff])).await.unwrap();
    assert_eq!(
        read_control(&mut client).await,
        json!({"type":"error","code":"PROTOCOL_ERROR"})
    );
    eof(client, worker).await;
}

#[tokio::test]
async fn remote_v1_mixed_frames_round_robin_and_channel_limit() {
    let mut flow = Channels::default();
    for id in 1..=8 {
        assert_eq!(flow.open(), Ok(id));
    }
    assert_eq!(flow.open(), Err(Code::Backpressure));
    for channel in 1..=2 {
        flow.credit(channel, 4).unwrap();
        flow.grant(channel, 4).unwrap();
        flow.queue(channel, vec![channel as u8, 0xff]).unwrap();
        flow.queue(channel, vec![channel as u8, 0]).unwrap();
    }
    let (mut client, _, worker) = peer(256, flow, |channel, bytes| {
        assert_eq!((channel, bytes.as_slice()), (2, &[0, 0xff][..]));
        Ok(true)
    });
    hello(&mut client).await;
    let mut inbound = binary(2, 1, &[0, 0xff]);
    inbound.extend(control(json!({"type":"ping"})));
    client.write_all(&inbound).await.unwrap();
    let (mut output, mut replies) = (vec![], vec![]);
    for _ in 0..6 {
        let (kind, bytes) = read_wire(&mut client).await;
        match kind {
            1 => replies.push(serde_json::from_slice::<Value>(&bytes).unwrap()),
            2 => output.push(bytes),
            _ => panic!("unexpected frame kind {kind}"),
        }
    }
    assert_eq!(
        output,
        [(1, 1, 0xff), (2, 1, 0xff), (1, 2, 0), (2, 2, 0)].map(|(channel, seq, last)| binary(
            channel,
            seq,
            &[channel as u8, last]
        )[5..]
            .to_vec())
    );
    assert_eq!(
        replies,
        [
            json!({"type":"credit","channel":2,"bytes":2}),
            json!({"type":"pong"})
        ]
    );
    client.shutdown().await.unwrap();
    eof(client, worker).await;
}

#[tokio::test]
async fn remote_v1_credit_gates_output_and_caps_inbound_data_and_sequences() {
    let mut flow = Channels::default();
    let channel = flow.open().unwrap();
    flow.grant(channel, 2).unwrap();
    flow.queue(channel, vec![0xff, 0]).unwrap();
    let (mut client, _, worker) = peer(256, flow, |id, bytes| {
        assert_eq!((id, bytes.as_slice()), (1, &[0, 1][..]));
        Ok(false) // Sink has accepted the chunk but has not freed that space.
    });
    send(&mut client, json!({"type":"hello","versions":[1]})).await;
    assert_eq!(
        read_control(&mut client).await,
        json!({"type":"hello.ok","version":1})
    );
    send(&mut client, json!({"type":"credit","channel":1,"bytes":1})).await;
    send(&mut client, json!({"type":"ping"})).await;
    assert_eq!(read_control(&mut client).await, json!({"type":"pong"}));
    send(&mut client, json!({"type":"credit","channel":1,"bytes":1})).await;
    assert_eq!(
        read_wire(&mut client).await,
        (2, binary(1, 1, &[0xff, 0])[5..].to_vec())
    );
    client.write_all(&binary(1, 1, &[0, 1])).await.unwrap();
    client.write_all(&binary(1, 2, &[2])).await.unwrap();
    assert_eq!(
        read_control(&mut client).await,
        json!({"type":"error","code":"PROTOCOL_ERROR"})
    );
    eof(client, worker).await;

    for invalid in [
        binary(1, 2, &[0]),
        control(json!({"type":"credit","channel":1,"bytes":262_145})),
    ] {
        let mut flow = Channels::default();
        flow.open().unwrap();
        flow.grant(1, 5).unwrap();
        let (mut client, _, worker) = peer(128, flow, |_, _| unreachable!());
        hello(&mut client).await;
        client.write_all(&invalid).await.unwrap();
        assert_eq!(
            read_control(&mut client).await,
            json!({"type":"error","code":"PROTOCOL_ERROR"})
        );
        eof(client, worker).await;
    }
}

#[tokio::test]
async fn remote_v1_cancel_during_partial_write_and_close_preserve_other_channels() {
    let mut flow = Channels::default();
    let (first, second) = (flow.open().unwrap(), flow.open().unwrap());
    flow.credit(first, 4096).unwrap();
    flow.queue(first, vec![0xff; 2048]).unwrap();
    flow.queue(first, vec![0xee; 2048]).unwrap();
    flow.grant(second, 1).unwrap();
    let seen = std::sync::Arc::new(Notify::new());
    let admitted = seen.clone();
    let (mut client, _, worker) = peer(64, flow, move |id, bytes| {
        assert_eq!((id, bytes.as_slice()), (second, &[0xab][..]));
        admitted.notify_one();
        Ok(false)
    });
    hello(&mut client).await;
    let len = timeout(Duration::from_secs(1), client.read_u32())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(len, 2061);
    send(&mut client, json!({"type":"cancel","channel":first})).await;
    client.write_all(&binary(second, 1, &[0xab])).await.unwrap();
    timeout(Duration::from_secs(1), seen.notified())
        .await
        .unwrap();
    let mut tail = vec![0; len as usize];
    client.read_exact(&mut tail).await.unwrap();
    assert_eq!(tail, binary(first, 1, &[0xff; 2048])[4..]);
    assert_eq!(
        read_control(&mut client).await,
        json!({"type":"closed","channel":first,"code":"CANCELED"})
    );
    send(&mut client, json!({"type":"close","channel":second})).await;
    assert_eq!(
        read_control(&mut client).await,
        json!({"type":"closed","channel":second})
    );
    client.shutdown().await.unwrap();
    eof(client, worker).await;
}

#[tokio::test]
async fn remote_v1_shutdown_with_partial_read_and_blocked_write() {
    let mut flow = Channels::default();
    let id = flow.open().unwrap();
    flow.queue(id, vec![0xff; 2048]).unwrap();
    flow.credit(id, 2048).unwrap();
    let (mut client, stop, worker) = peer(64, flow, |_, _| unreachable!());
    hello(&mut client).await;
    assert_eq!(
        timeout(Duration::from_secs(1), client.read_u32())
            .await
            .unwrap()
            .unwrap(),
        2061
    );
    client.write_u8(0).await.unwrap();
    stop.cancel();
    timeout(Duration::from_secs(1), worker)
        .await
        .unwrap()
        .unwrap();
    let mut tail = Vec::new();
    client.read_to_end(&mut tail).await.unwrap();
    assert!(
        tail.len() < 2061,
        "shutdown waited for the blocked frame to finish"
    );
}

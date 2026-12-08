use super::*;
use std::time::Duration;
use tokio::{
    io::{duplex, AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};

async fn exercise<S>(socket: S, peer: S, stdin_eof: bool)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    // Small buffers exercise partial writes; data intentionally is not a frame or UTF-8.
    let (mut input, stdin) = duplex(7);
    let (stdout, mut output) = duplex(5);
    let worker = tokio::spawn(relay(socket, stdin, stdout));
    let (mut read, mut write) = tokio::io::split(peer);
    let request = [0xff, 0, 0x0a, 0x80].repeat(4096);
    let response = [0x81, 0, 0xfd].repeat(4096);
    let mut received = vec![0; request.len()];
    let mut returned = vec![0; response.len()];
    tokio::try_join!(
        input.write_all(&request),
        async { read.read_exact(&mut received).await.map(|_| ()) },
        write.write_all(&response),
        async { output.read_exact(&mut returned).await.map(|_| ()) },
    )
    .unwrap();
    assert_eq!(received, request);
    assert_eq!(returned, response);
    if stdin_eof {
        input.shutdown().await.unwrap();
    } else {
        write.shutdown().await.unwrap();
    }
    worker.await.unwrap().unwrap();
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn remote_relay_in_memory_and_stdin_eof() {
    let (socket, peer) = duplex(11);
    timeout(Duration::from_secs(2), exercise(socket, peer, true))
        .await
        .unwrap();
}

#[tokio::test]
async fn remote_relay_unix_pair_and_socket_eof() {
    let (socket, peer) = UnixStream::pair().unwrap();
    timeout(Duration::from_secs(2), exercise(socket, peer, false))
        .await
        .unwrap();
}

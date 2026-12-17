use tokio::io::{self, AsyncRead, AsyncWrite};

pub(super) async fn relay(
    socket: impl AsyncRead + AsyncWrite + Unpin,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> std::io::Result<()> {
    let (mut read, mut write) = io::split(socket);
    // Each copy flushes its writer. The first completed direction closes the
    // channel; in particular, socket EOF never waits for another stdin read.
    tokio::select! {
        result = io::copy(&mut input, &mut write) => result.map(|_| ()),
        result = io::copy(&mut read, &mut output) => result.map(|_| ()),
    }
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;

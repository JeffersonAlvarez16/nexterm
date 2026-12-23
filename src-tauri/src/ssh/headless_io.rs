//! Cancellable transport for an SSH handshake that has no desktop owner yet.
use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

pub(super) struct HeadlessIo<T> {
    io: Option<T>,
    canceled: Pin<Box<WaitForCancellationFutureOwned>>,
}

impl<T: Unpin> HeadlessIo<T> {
    pub(super) fn new(io: T, stop: CancellationToken) -> Self {
        Self {
            io: Some(io),
            canceled: Box::pin(stop.cancelled_owned()),
        }
    }

    fn active(&mut self, cx: &mut Context<'_>) -> io::Result<Pin<&mut T>> {
        if self.canceled.as_mut().poll(cx).is_ready() {
            self.io.take(); // close the stream even if russh still owns its session task
        }
        self.io
            .as_mut()
            .map(Pin::new)
            .ok_or_else(|| io::ErrorKind::ConnectionAborted.into())
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for HeadlessIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.active(cx)?.poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for HeadlessIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.active(cx)?.poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.active(cx)?.poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.active(cx)?.poll_shutdown(cx)
    }
}

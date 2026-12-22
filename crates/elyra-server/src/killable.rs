//! The client's socket, as `KILL` ends a connection.
//!
//! A connection waits for its client most of its life: for the next command, or
//! for room to write a result nobody reads. `KILL CONNECTION` has to end both,
//! and must not drop a statement halfway: a write that is under way is waited
//! for. So the kill ends the reads and writes, and the connection's task comes
//! to its end by itself: the next read is the end of the input, as if the client
//! had gone, and a write is an error.

use std::io::IoSlice;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use elyra_core::cancel::{Io, QueryCancel};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub struct Killable<S> {
    stream: S,
    cancel: Arc<QueryCancel>,
}

impl<S> Killable<S> {
    pub fn new(stream: S, cancel: Arc<QueryCancel>) -> Self {
        Self { stream, cancel }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Killable<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        if this.cancel.connection_killed() {
            return Poll::Ready(Ok(()));
        }
        let read = Pin::new(&mut this.stream).poll_read(cx, buf);
        if read.is_pending() && !this.cancel.wake_on_kill(Io::Read, cx) {
            return Poll::Ready(Ok(()));
        }
        read
    }
}

impl<S: AsyncWrite + Unpin> Killable<S> {
    fn write<T>(
        &mut self,
        cx: &mut Context<'_>,
        write: impl FnOnce(Pin<&mut S>, &mut Context<'_>) -> Poll<std::io::Result<T>>,
    ) -> Poll<std::io::Result<T>> {
        if self.cancel.cut_off() {
            return Poll::Ready(Err(crate::killed()));
        }
        let written = write(Pin::new(&mut self.stream), cx);
        if written.is_pending() && !self.cancel.wake_on_kill(Io::Write, cx) {
            return Poll::Ready(Err(crate::killed()));
        }
        written
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Killable<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.get_mut().write(cx, |s, cx| s.poll_write(cx, buf))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        self.get_mut()
            .write(cx, |s, cx| s.poll_write_vectored(cx, bufs))
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.get_mut().write(cx, |s, cx| s.poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

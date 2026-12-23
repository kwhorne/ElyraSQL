//! The client's socket, as `KILL` ends a connection.
//!
//! A connection waits for its client most of its life: for the next command, or
//! for room to write a result nobody reads. `KILL CONNECTION` has to end both,
//! and must not drop a statement halfway: a write that is under way is waited
//! for. So the kill ends the reads and writes, and the connection's task comes
//! to its end by itself: the next read is the end of the input, as if the client
//! had gone, and a write is an error.

use std::io::{ErrorKind, IoSlice};
use std::net::Shutdown;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{ready, Context, Poll};

use elyra_core::cancel::{Io, QueryCancel};
use socket2::SockRef;
use tokio::io::{AsyncRead, AsyncWrite, Interest, ReadBuf};
use tokio::net::TcpStream;

/// One half of a client's socket. The socket is shared, for the server to see
/// whether the client is still there while a statement of it runs and nothing
/// is read ([`client_gone`]).
pub struct Half(Arc<TcpStream>);

/// The two halves of `socket`: the one to read from, and the one to write to.
pub fn halves(socket: &Arc<TcpStream>) -> (Half, WriteHalf) {
    (Half(socket.clone()), WriteHalf(Half(socket.clone())))
}

/// Whether the client has closed `socket`, or it broke. What was sent before
/// may still be unread. A client that only stopped sending looks the same; no
/// MySQL client does that and waits for an answer.
pub fn client_gone(socket: &TcpStream) -> bool {
    use futures_util::FutureExt;
    match socket.ready(Interest::READABLE).now_or_never() {
        Some(Ok(ready)) => ready.is_read_closed(),
        Some(Err(_)) => true,
        None => false,
    }
}

impl AsyncRead for Half {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        loop {
            ready!(self.0.poll_read_ready(cx))?;
            match self.0.try_read(buf.initialize_unfilled()) {
                Ok(n) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

/// The half to write to, whose end the client is told when it is dropped.
pub struct WriteHalf(Half);

impl WriteHalf {
    fn write<T>(
        &self,
        cx: &mut Context<'_>,
        write: impl Fn(&TcpStream) -> std::io::Result<T>,
    ) -> Poll<std::io::Result<T>> {
        let socket = &self.0 .0;
        loop {
            ready!(socket.poll_write_ready(cx))?;
            match write(socket) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                done => return Poll::Ready(done),
            }
        }
    }
}

impl AsyncWrite for WriteHalf {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.write(cx, |socket| socket.try_write(buf))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        self.write(cx, |socket| socket.try_write_vectored(bufs))
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(self.end())
    }
}

impl WriteHalf {
    fn end(&self) -> std::io::Result<()> {
        SockRef::from(&*self.0 .0).shutdown(Shutdown::Write)
    }
}

impl Drop for WriteHalf {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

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

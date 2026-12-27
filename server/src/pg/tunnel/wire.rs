//! A connection to an SSH server that can be cut from outside.

use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::oneshot,
};

pub trait Socket: AsyncRead + AsyncWrite + Unpin + Send {}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Socket for S {}

struct State {
    /// None once it was cut.
    socket: Option<Box<dyn Socket>>,
    reader: Option<Waker>,
    writer: Option<Waker>,
}

type Shared = Arc<Mutex<State>>;

/// What the library reads and writes.
pub struct Wire {
    state: Shared,
    _open: oneshot::Sender<()>,
}

/// Cuts the wire when it is dropped. The library works in a task of its own, which goes on for as
/// long as a server keeps it busy, even when nobody waits for it any more.
pub struct Cut {
    state: Shared,
    ended: oneshot::Receiver<()>,
}

pub fn wire(socket: impl Socket + 'static) -> (Wire, Cut) {
    let state = State { socket: Some(Box::new(socket)), reader: None, writer: None };
    let state = Arc::new(Mutex::new(state));
    let (open, ended) = oneshot::channel();
    (Wire { state: state.clone(), _open: open }, Cut { state, ended })
}

impl Cut {
    /// Returns when the library has let go of the wire by itself.
    pub async fn ended(&mut self) {
        let _ = (&mut self.ended).await;
    }
}

impl Drop for Cut {
    fn drop(&mut self) {
        let (socket, wakers) = {
            let mut state = lock(&self.state);
            (state.socket.take(), [state.reader.take(), state.writer.take()])
        };
        drop(socket);
        wakers.into_iter().flatten().for_each(Waker::wake);
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Wire {
    fn write<T>(
        &self,
        cx: &mut Context<'_>,
        work: impl FnOnce(Pin<&mut dyn Socket>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        let mut state = lock(&self.state);
        let Some(socket) = &mut state.socket else {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        };
        let result = work(Pin::new(&mut **socket), cx);
        if result.is_pending() {
            state.writer = Some(cx.waker().clone());
        }
        result
    }
}

impl AsyncRead for Wire {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut state = lock(&self.state);
        let Some(socket) = &mut state.socket else {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        };
        let result = Pin::new(&mut **socket).poll_read(cx, buf);
        if result.is_pending() {
            state.reader = Some(cx.waker().clone());
        }
        result
    }
}

impl AsyncWrite for Wire {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.write(cx, |socket, cx| socket.poll_write(cx, buf))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.write(cx, |socket, cx| socket.poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.write(cx, |socket, cx| socket.poll_shutdown(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, duplex, split},
        task::yield_now,
        time::timeout,
    };

    /// The library may have nothing else that wakes it.
    #[tokio::test(start_paused = true)]
    async fn a_cut_wakes_those_who_wait() {
        let (near, mut far) = duplex(10);
        let (wire, mut cut) = wire(near);
        let (mut reader, mut writer) = split(wire);
        let reading = tokio::spawn(async move { reader.read_u8().await });
        let writing = tokio::spawn(async move { writer.write_all(&[0; 100]).await });
        yield_now().await;
        assert!(!reading.is_finished() && !writing.is_finished());
        assert!(timeout(Duration::from_secs(60), cut.ended()).await.is_err());

        drop(cut);
        let both = async { (reading.await.unwrap(), writing.await.unwrap()) };
        let (read, written) = timeout(Duration::from_secs(60), both).await.expect("nobody woke");
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(written.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        let mut rest = Vec::new();
        far.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest.len(), 10, "the socket is closed");
    }
}

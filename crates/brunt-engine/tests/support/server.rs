//! Minimal HTTP/1.1 server whose latency is known exactly.

#![allow(dead_code, reason = "each user of this file needs a part of it")]

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub struct Received {
    /// Number of requests the server received before this one.
    pub index: usize,
    /// Request line and headers.
    pub head: String,
}

pub struct Reply {
    pub delay: Duration,
    pub status: u16,
    /// Complete header lines, each ending with CRLF.
    pub headers: String,
    pub body: String,
}

impl Reply {
    pub fn ok() -> Self {
        Self {
            delay: Duration::ZERO,
            status: 200,
            headers: String::new(),
            body: "ok".into(),
        }
    }

    pub fn after(delay: Duration) -> Self {
        Self {
            delay,
            ..Self::ok()
        }
    }
}

/// Answers all requests to `listener` with what `handler` returns.
pub async fn serve<H>(listener: TcpListener, handler: H) -> io::Result<()>
where
    H: Fn(Received) -> Reply + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    let count = Arc::new(AtomicUsize::new(0));
    loop {
        let (socket, _) = listener.accept().await?;
        let handler = Arc::clone(&handler);
        let count = Arc::clone(&count);
        // An error only means that the client closed the connection.
        tokio::spawn(async move { answer(socket, &*handler, &count).await });
    }
}

async fn answer<H>(mut socket: TcpStream, handler: &H, count: &AtomicUsize) -> io::Result<()>
where
    H: Fn(Received) -> Reply,
{
    socket.set_nodelay(true)?;
    let mut buffer = Vec::with_capacity(4096);
    loop {
        // Test requests have no body, so each ends with its headers.
        let end = loop {
            if let Some(at) = buffer.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                break at + 4;
            }
            if socket.read_buf(&mut buffer).await? == 0 {
                return Ok(());
            }
        };
        let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
        buffer.drain(..end);
        let reply = handler(Received {
            index: count.fetch_add(1, Ordering::SeqCst),
            head,
        });
        if !reply.delay.is_zero() {
            wait(reply.delay).await;
        }
        let Reply {
            status,
            headers,
            body,
            ..
        } = reply;
        let length = body.len();
        let message =
            format!("HTTP/1.1 {status} Test\r\ncontent-length: {length}\r\n{headers}\r\n{body}");
        socket.write_all(message.as_bytes()).await?;
    }
}

async fn wait(delay: Duration) {
    if cfg!(windows) {
        // Tokio's timers are up to 16 ms late there, unlike those of threads.
        let waited = tokio::task::spawn_blocking(move || std::thread::sleep(delay)).await;
        waited.expect("sleeping does not panic");
    } else {
        tokio::time::sleep(delay).await;
    }
}

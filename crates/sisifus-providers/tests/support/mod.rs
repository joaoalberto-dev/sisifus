//! A small HTTP server that the test controls step by step.
//!
//! It starts no task: the test accepts a connection and writes to it, so the order of what
//! happens is the order in the test. Failures panic, because only tests use it.

use std::time::Duration;

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

/// How long to wait for something that should happen at once. Only a failing test waits.
const PATIENCE: Duration = Duration::from_secs(10);

pub(crate) struct Server {
    listener: TcpListener,
}

/// A connection whose request was already read.
pub(crate) struct Connection {
    socket: TcpStream,
    /// The request line and the headers.
    pub(crate) head: String,
    /// `null` if the request has none.
    pub(crate) body: serde_json::Value,
}

impl Server {
    pub(crate) async fn start() -> Self {
        Self {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        }
    }

    pub(crate) fn url(&self) -> String {
        format!("http://{}/v1", self.listener.local_addr().unwrap())
    }

    /// Waits for a connection and reads its request.
    pub(crate) async fn accept(&self) -> Connection {
        let (mut socket, _) = timeout(PATIENCE, self.listener.accept())
            .await
            .expect("the client did not connect")
            .unwrap();
        let mut received = Vec::new();
        let (head, body) = loop {
            assert_ne!(socket.read_buf(&mut received).await.unwrap(), 0);
            let text = String::from_utf8_lossy(&received);
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let Some(length) = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
            else {
                break (head.to_owned(), serde_json::Value::Null);
            };
            let length: usize = length.parse().unwrap();
            if body.len() >= length {
                break (head.to_owned(), serde_json::from_str(body).unwrap());
            }
        };
        Connection { socket, head, body }
    }

    /// Whether a connection is waiting to be accepted.
    pub(crate) async fn has_connection(&self) -> bool {
        timeout(Duration::from_millis(100), self.listener.accept())
            .await
            .is_ok()
    }
}

impl Connection {
    pub(crate) async fn write(&mut self, text: &str) {
        self.socket.write_all(text.as_bytes()).await.unwrap();
    }

    /// Announces a stream of events whose end is the end of the connection.
    pub(crate) async fn start_stream(&mut self) {
        self.write("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
            .await;
    }

    /// Sends a recorded response and closes the connection.
    pub(crate) async fn replay(mut self, recording: &str) {
        let (head, body) = recording.split_once("\r\n\r\n").unwrap();
        // `curl` already joined the chunks of the body, so this header is no longer true.
        let head = head.replace("\r\nTransfer-Encoding: chunked", "");
        self.write(&format!("{head}\r\n\r\n{body}")).await;
    }

    /// Waits until the client closes the connection.
    pub(crate) async fn wait_until_closed(mut self) {
        let mut rest = Vec::new();
        // Closing with unread data is reported as an error, which is just as good.
        let _ = timeout(PATIENCE, self.socket.read_to_end(&mut rest))
            .await
            .expect("the client kept the connection open");
    }
}

//! The network loop around a sans-IO `Client`, shared by the REPL and the end-to-end tests.
//! The phone apps will do the same job in Swift and Kotlin.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use messenger_core::{Client, Event, Output, ServerFrame};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("clock after 1970").as_secs()
}

pub struct Node {
    pub client: Client,
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl Node {
    /// Connects and answers the relay's challenge, which subscribes and re-sends the outbox.
    pub async fn connect(client: Client, url: &str) -> Result<Node, Error> {
        let (ws, _) = connect_async(url).await?;
        let mut node = Node { client, ws };
        let challenge = node.next_frame(Duration::from_secs(5)).await?.ok_or("relay sent no challenge")?;
        node.feed(challenge).await?;
        Ok(node)
    }

    /// Sends what a `Client` call produced and returns its events.
    pub async fn apply(&mut self, out: Output) -> Result<Vec<Event>, Error> {
        for frame in out.frames {
            self.ws.send(Message::text(serde_json::to_string(&frame)?)).await?;
        }
        Ok(out.events)
    }

    /// Hands one frame to the client and sends its replies.
    pub async fn feed(&mut self, frame: ServerFrame) -> Result<Vec<Event>, Error> {
        let out = self.client.handle(frame, now())?;
        self.apply(out).await
    }

    /// The next frame, or `None` if `timeout` passes first. Safe to cancel.
    pub async fn next_frame(&mut self, timeout: Duration) -> Result<Option<ServerFrame>, Error> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, self.ws.next()).await {
                Err(_) => return Ok(None),
                Ok(None) => return Err("relay closed the connection".into()),
                Ok(Some(message)) => {
                    if let Message::Text(text) = message? {
                        return Ok(Some(serde_json::from_str(text.as_str())?));
                    }
                }
            }
        }
    }

    /// Handles frames until `done(events so far)` is true or `timeout` passes.
    pub async fn pump_until(
        &mut self,
        timeout: Duration,
        done: impl Fn(&[Event]) -> bool,
    ) -> Result<Vec<Event>, Error> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut events = Vec::new();
        while !done(&events) {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let Some(frame) = self.next_frame(left).await? else { break };
            events.extend(self.feed(frame).await?);
        }
        Ok(events)
    }

    pub async fn close(mut self) -> Client {
        let _ = self.ws.close(None).await;
        self.client
    }
}

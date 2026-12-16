//! The relay: forwards blobs between live connections and wakes offline inboxes.
//! It stores nothing; everything below lives in memory and goes with the connection.

pub mod push;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use futures_util::{SinkExt, StreamExt};
use messenger_proto::{ClientFrame, ServerFrame, WakeTarget, b64, open_ticket, random_bytes, verify_proof};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};
use tokio_tungstenite::{
    accept_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

pub use messenger_proto::MAX_FRAME_BYTES;
/// Frames queued for a slow reader; past this they're dropped and the sender's outbox re-sends.
const QUEUE: usize = 256;
/// A client that hasn't finished the WebSocket handshake by then is dropped.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Per connection: inboxes it may subscribe or send to, and wakes it may cause, so one client can't
/// fill the relay's memory or use up the push services' quota. Far above what a phone needs.
const MAX_INBOXES: usize = 2_000;
const MAX_WAKES_PER_MINUTE: usize = 20;

pub type WakeFn = Arc<dyn Fn(WakeTarget) + Send + Sync>;

pub struct Config {
    pub secret_key: [u8; 32],
    pub wake: WakeFn,
    pub min_wake_interval: Duration,
    /// A connection silent this long is dead even if TCP hasn't noticed. The relay pings at a third
    /// of it, and phones answer pings, so only lost connections stay silent.
    pub idle_timeout: Duration,
}

#[derive(Default)]
struct Hub {
    next_id: u64,
    conns: HashMap<u64, mpsc::Sender<String>>,
    inboxes: HashMap<String, u64>,
    /// Inbox → connections that sent to it and should hear when it (re)subscribes.
    waiting: HashMap<String, HashSet<u64>>,
    last_wake: HashMap<String, Instant>,
}

impl Hub {
    fn send(&self, conn: u64, frame: &ServerFrame) {
        if let Some(tx) = self.conns.get(&conn) {
            let _ = tx.try_send(serde_json::to_string(frame).expect("plain enum serializes"));
        }
    }

    // shortcut: these scans are linear in connections and inboxes; index by connection past ~100k users.
    fn disconnect(&mut self, conn: u64) {
        self.conns.remove(&conn);
        self.inboxes.retain(|_, c| *c != conn);
        self.waiting.retain(|_, waiters| {
            waiters.remove(&conn);
            !waiters.is_empty()
        });
    }
}

/// What one connection has claimed so far; see `MAX_INBOXES` and `MAX_WAKES_PER_MINUTE`.
#[derive(Default)]
struct Limits {
    inboxes: HashSet<String>,
    wakes: VecDeque<Instant>,
}

impl Limits {
    fn inbox(&mut self, inbox: &str) -> bool {
        self.inboxes.contains(inbox) || (self.inboxes.len() < MAX_INBOXES && self.inboxes.insert(inbox.into()))
    }

    fn wake(&mut self, now: Instant) -> bool {
        while self.wakes.front().is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(60)) {
            self.wakes.pop_front();
        }
        let allowed = self.wakes.len() < MAX_WAKES_PER_MINUTE;
        if allowed {
            self.wakes.push_back(now);
        }
        allowed
    }
}

/// Inbox ids are base64url SHA-256, 43 characters; anything else is refused before it costs memory.
fn is_inbox_id(inbox: &str) -> bool {
    inbox.len() == 43 && inbox.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub async fn serve(listener: TcpListener, config: Config) {
    let config = Arc::new(config);
    let hub = Arc::new(Mutex::new(Hub::default()));
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(connection(stream, hub.clone(), config.clone()));
            }
            // Out of file handles, or a client gone mid-accept: wait a moment, keep serving everyone else.
            Err(e) => {
                eprintln!("accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn connection(stream: TcpStream, hub: Arc<Mutex<Hub>>, config: Arc<Config>) {
    let ws_limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME_BYTES))
        .max_frame_size(Some(MAX_FRAME_BYTES));
    let Ok(Ok(ws)) = timeout(HANDSHAKE_TIMEOUT, accept_async_with_config(stream, Some(ws_limits))).await else {
        return;
    };
    let (mut sink, mut incoming) = ws.split();
    let (tx, mut rx) = mpsc::channel::<String>(QUEUE);
    let nonce = random_bytes::<32>();
    let id = {
        let mut hub = hub.lock().unwrap();
        hub.next_id += 1;
        let id = hub.next_id;
        hub.conns.insert(id, tx);
        hub.send(id, &ServerFrame::Challenge { nonce: b64(nonce) });
        id
    };
    let ping_every = config.idle_timeout / 3;
    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + ping_every, ping_every);
        loop {
            let message = tokio::select! {
                text = rx.recv() => match text {
                    Some(text) => Message::text(text),
                    None => break,
                },
                _ = ping.tick() => Message::Ping(Default::default()),
            };
            if sink.send(message).await.is_err() {
                break;
            }
        }
    });
    let mut limits = Limits::default();
    // Any frame is a sign of life, pongs included.
    while let Ok(Some(Ok(message))) = timeout(config.idle_timeout, incoming.next()).await {
        match message {
            Message::Text(text) => {
                if let Ok(frame) = serde_json::from_str::<ClientFrame>(text.as_str()) {
                    handle(&hub, &config, id, &nonce, &mut limits, frame);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    hub.lock().unwrap().disconnect(id);
    writer.abort();
}

fn handle(hub: &Mutex<Hub>, config: &Config, conn: u64, nonce: &[u8], limits: &mut Limits, frame: ClientFrame) {
    match frame {
        ClientFrame::Subscribe { inboxes } => {
            // Signatures are checked before taking the lock every connection shares.
            let proven: Vec<String> = inboxes
                .iter()
                .filter_map(|proof| verify_proof(proof, nonce))
                .filter(|inbox| limits.inbox(inbox))
                .collect();
            let mut hub = hub.lock().unwrap();
            for inbox in proven {
                hub.inboxes.insert(inbox.clone(), conn);
                for waiter in hub.waiting.remove(&inbox).unwrap_or_default() {
                    hub.send(waiter, &ServerFrame::Online { inbox: inbox.clone() });
                }
            }
        }
        ClientFrame::Send { inbox, blob, ticket } => {
            if !is_inbox_id(&inbox) || !limits.inbox(&inbox) {
                return;
            }
            {
                let mut hub = hub.lock().unwrap();
                // Noted even when delivered: if the inbox's connection was dead, its next subscribe
                // tells this sender to re-send whatever wasn't ACKed.
                hub.waiting.entry(inbox.clone()).or_default().insert(conn);
                if let Some(&to) = hub.inboxes.get(&inbox) {
                    hub.send(to, &ServerFrame::Deliver { inbox, blob });
                    return;
                }
            }
            // Offline: the blob is dropped (the sender keeps it); maybe wake the phone.
            let Some(target) = ticket.and_then(|t| open_ticket(&config.secret_key, &t, unix_now())) else {
                return;
            };
            let now = Instant::now();
            {
                let mut hub = hub.lock().unwrap();
                hub.last_wake.retain(|_, at| now.duration_since(*at) < config.min_wake_interval);
                if hub.last_wake.contains_key(&target.token) || !limits.wake(now) {
                    return;
                }
                hub.last_wake.insert(target.token.clone(), now);
            }
            (config.wake)(target);
        }
    }
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("clock after 1970").as_secs()
}

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use futures_util::{SinkExt, StreamExt};
use messenger_proto::{
    ClientFrame, InboxKey, Platform, ServerFrame, WakeTarget, b64, relay_public_key, seal_ticket, unb64,
};
use messenger_relay::{Config, MAX_FRAME_BYTES, serve};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const SECRET: [u8; 32] = [9; 32];

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

async fn relay() -> (String, mpsc::UnboundedReceiver<WakeTarget>) {
    relay_with(Duration::from_secs(60)).await
}

async fn relay_with(idle_timeout: Duration) -> (String, mpsc::UnboundedReceiver<WakeTarget>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    let wake = Arc::new(move |target| {
        let _ = tx.send(target);
    });
    let config = Config { secret_key: SECRET, wake, min_wake_interval: Duration::from_secs(10), idle_timeout };
    tokio::spawn(serve(listener, config));
    (url, rx)
}

fn ticket(token: &str, expires_at: u64) -> Option<String> {
    let target = WakeTarget { platform: Platform::Dev, token: token.into() };
    Some(seal_ticket(&relay_public_key(&SECRET), &target, expires_at))
}

struct Peer {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    nonce: Vec<u8>,
}

impl Peer {
    async fn connect(url: &str) -> Peer {
        let (ws, _) = connect_async(url).await.unwrap();
        let mut peer = Peer { ws, nonce: Vec::new() };
        let Some(ServerFrame::Challenge { nonce }) = peer.recv().await else { panic!("no challenge") };
        peer.nonce = unb64(&nonce).unwrap();
        peer
    }

    async fn send(&mut self, frame: ClientFrame) {
        self.ws.send(Message::text(serde_json::to_string(&frame).unwrap())).await.unwrap();
        // Let the relay act on it before another connection's frame can overtake it.
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    async fn subscribe(&mut self, inbox: &InboxKey) {
        let proof = inbox.prove(&self.nonce);
        self.send(ClientFrame::Subscribe { inboxes: vec![proof] }).await;
    }

    /// The next frame, or `None` if none comes within 300 ms (pings don't count).
    async fn recv(&mut self) -> Option<ServerFrame> {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(300);
        loop {
            let message = tokio::time::timeout_at(deadline, self.ws.next()).await.ok()??.unwrap();
            if let Message::Text(text) = message {
                return Some(serde_json::from_str(text.as_str()).unwrap());
            }
        }
    }
}

#[tokio::test]
async fn forwards_to_subscribed_inbox() {
    let (url, mut wakes) = relay().await;
    let (mut a, mut b) = (Peer::connect(&url).await, Peer::connect(&url).await);
    let inbox = InboxKey::generate();
    b.subscribe(&inbox).await;
    a.send(ClientFrame::Send { inbox: inbox.id(), blob: b64("hi"), ticket: ticket("b", now() + 60) }).await;
    assert_eq!(b.recv().await, Some(ServerFrame::Deliver { inbox: inbox.id(), blob: b64("hi") }));
    assert!(wakes.try_recv().is_err(), "B is connected: no wake");
}

#[tokio::test]
async fn offline_send_wakes_once_and_notifies_when_online() {
    let (url, mut wakes) = relay().await;
    let mut a = Peer::connect(&url).await;
    let inbox = InboxKey::generate();
    let send = ClientFrame::Send { inbox: inbox.id(), blob: b64("hi"), ticket: ticket("b", now() + 60) };
    a.send(send.clone()).await;
    assert_eq!(wakes.try_recv().unwrap(), WakeTarget { platform: Platform::Dev, token: "b".into() });
    a.send(send.clone()).await;
    assert!(wakes.try_recv().is_err(), "one wake per token per 10 s");

    let mut b = Peer::connect(&url).await;
    b.subscribe(&inbox).await;
    assert_eq!(a.recv().await, Some(ServerFrame::Online { inbox: inbox.id() }));
    assert_eq!(b.recv().await, None, "the relay kept nothing to deliver");
    a.send(send).await;
    assert_eq!(b.recv().await, Some(ServerFrame::Deliver { inbox: inbox.id(), blob: b64("hi") }));
}

#[tokio::test]
async fn expired_or_forged_ticket_does_not_wake() {
    let (url, mut wakes) = relay().await;
    let mut a = Peer::connect(&url).await;
    let inbox = InboxKey::generate();
    a.send(ClientFrame::Send { inbox: inbox.id(), blob: b64("hi"), ticket: ticket("b", now() - 1) }).await;
    a.send(ClientFrame::Send { inbox: inbox.id(), blob: b64("hi"), ticket: Some(b64([1u8; 90])) }).await;
    assert!(wakes.try_recv().is_err());
}

#[tokio::test]
async fn bad_signature_does_not_bind_inbox() {
    let (url, _wakes) = relay().await;
    let (mut a, mut b) = (Peer::connect(&url).await, Peer::connect(&url).await);
    let inbox = InboxKey::generate();
    let proof = inbox.prove(b"another connection's nonce");
    b.send(ClientFrame::Subscribe { inboxes: vec![proof] }).await;
    a.send(ClientFrame::Send { inbox: inbox.id(), blob: b64("hi"), ticket: None }).await;
    assert_eq!(b.recv().await, None);
}

#[tokio::test]
async fn disconnect_unbinds_inbox() {
    let (url, mut wakes) = relay().await;
    let (mut a, mut b) = (Peer::connect(&url).await, Peer::connect(&url).await);
    let inbox = InboxKey::generate();
    b.subscribe(&inbox).await;
    b.ws.close(None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    a.send(ClientFrame::Send { inbox: inbox.id(), blob: b64("hi"), ticket: ticket("b", now() + 60) }).await;
    assert!(wakes.try_recv().is_ok(), "B is gone, so the send wakes it");
}

#[tokio::test]
async fn oversized_frame_closes_the_connection() {
    let (url, _wakes) = relay().await;
    let mut a = Peer::connect(&url).await;
    let _ = a.ws.send(Message::text("x".repeat(MAX_FRAME_BYTES + 1))).await;
    let next = tokio::time::timeout(Duration::from_secs(2), a.ws.next()).await.expect("relay reacts");
    assert!(matches!(next, None | Some(Err(_)) | Some(Ok(Message::Close(_)))), "got {next:?}");
}

#[tokio::test]
async fn a_silent_connection_is_dropped_so_its_phone_gets_woken() {
    let (url, mut wakes) = relay_with(Duration::from_millis(300)).await;
    let (lost, live) = (InboxKey::generate(), InboxKey::generate());
    let mut b = Peer::connect(&url).await;
    b.subscribe(&lost).await;
    let mut c = Peer::connect(&url).await;
    c.subscribe(&live).await;
    // B's phone lost its network and answers no pings. C keeps reading, so it answers them.
    for _ in 0..3 {
        assert_eq!(c.recv().await, None);
    }
    let mut a = Peer::connect(&url).await;
    a.send(ClientFrame::Send { inbox: lost.id(), blob: b64("hi"), ticket: ticket("b", now() + 60) }).await;
    assert!(wakes.try_recv().is_ok(), "B counts as offline now, so it is woken");
    a.send(ClientFrame::Send { inbox: live.id(), blob: b64("hi"), ticket: ticket("c", now() + 60) }).await;
    assert_eq!(c.recv().await, Some(ServerFrame::Deliver { inbox: live.id(), blob: b64("hi") }));
    drop(b);
}

#[tokio::test]
async fn a_sender_hears_when_the_inbox_it_reached_comes_back() {
    let (url, _wakes) = relay().await;
    let (mut a, mut b) = (Peer::connect(&url).await, Peer::connect(&url).await);
    let inbox = InboxKey::generate();
    b.subscribe(&inbox).await;
    a.send(ClientFrame::Send { inbox: inbox.id(), blob: b64("hi"), ticket: None }).await;
    // B's connection was already dead; its phone reconnects later.
    drop(b);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut b = Peer::connect(&url).await;
    b.subscribe(&inbox).await;
    assert_eq!(a.recv().await, Some(ServerFrame::Online { inbox: inbox.id() }), "A re-sends what B never ACKed");
}

#[tokio::test]
async fn one_client_cannot_flood_the_push_services() {
    let (url, mut wakes) = relay().await;
    let mut a = Peer::connect(&url).await;
    // Anyone can seal a ticket; each made-up token would cost a request to Apple or Google.
    for i in 0..25 {
        let ticket = ticket(&format!("made-up-{i}"), now() + 60);
        a.send(ClientFrame::Send { inbox: InboxKey::generate().id(), blob: b64("x"), ticket }).await;
    }
    let mut woken = 0;
    while wakes.try_recv().is_ok() {
        woken += 1;
    }
    assert_eq!(woken, 20, "20 wakes per connection per minute");
    // A name that isn't an inbox id is refused before it costs memory or a wake.
    let mut c = Peer::connect(&url).await;
    c.send(ClientFrame::Send { inbox: "x".repeat(60_000), blob: b64("x"), ticket: ticket("long", now() + 60) }).await;
    assert!(wakes.try_recv().is_err());
}

#[tokio::test]
async fn a_connection_can_only_claim_so_many_inboxes() {
    let (url, _wakes) = relay().await;
    let (mut a, mut b) = (Peer::connect(&url).await, Peer::connect(&url).await);
    for _ in 0..2_000 {
        let send = ClientFrame::Send { inbox: InboxKey::generate().id(), blob: b64("x"), ticket: None };
        a.ws.send(Message::text(serde_json::to_string(&send).unwrap())).await.unwrap();
    }
    let inbox = InboxKey::generate();
    b.subscribe(&inbox).await;
    a.send(ClientFrame::Send { inbox: inbox.id(), blob: b64("hi"), ticket: None }).await;
    assert_eq!(b.recv().await, None, "the 2,001st inbox is refused");
}

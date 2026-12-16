//! A real relay and two clients talking over WebSockets.

use std::{sync::Arc, time::Duration};

use messenger_cli::{Node, now};
use messenger_core::{ChatId, Client, Event, Platform, WakeTarget};
use messenger_proto::{random_bytes, relay_public_key};
use messenger_relay::{Config, serve};
use tokio::{net::TcpListener, sync::mpsc};

const SECRET: [u8; 32] = [9; 32];
const WAIT: Duration = Duration::from_secs(5);

async fn relay() -> (String, mpsc::UnboundedReceiver<WakeTarget>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    let wake = Arc::new(move |target| {
        let _ = tx.send(target);
    });
    let config = Config {
        secret_key: SECRET,
        wake,
        min_wake_interval: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(60),
    };
    tokio::spawn(serve(listener, config));
    (url, rx)
}

fn client(name: &str) -> Client {
    let mut client = Client::open(":memory:", &random_bytes(), relay_public_key(&SECRET)).unwrap();
    client.set_wake_target(WakeTarget { platform: Platform::Dev, token: name.into() }).unwrap();
    client
}

fn got(event: Event) -> impl Fn(&[Event]) -> bool {
    move |events| events.contains(&event)
}

async fn pair(a: &mut Node, b: &mut Node) -> (ChatId, ChatId) {
    let (_, offer, out) = a.client.start_pairing().unwrap();
    a.apply(out).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await; // the relay binds A's new inbox
    let (chat_b, answer, out) = b.client.accept_pairing(&offer, now()).unwrap();
    b.apply(out).await.unwrap();
    // B's hello reaches A before A has scanned B's code; A holds it.
    assert!(a.pump_until(Duration::from_millis(300), |_| false).await.unwrap().is_empty());
    let (chat_a, out) = a.client.finish_pairing(&answer, now()).unwrap();
    assert_eq!(a.apply(out).await.unwrap(), [Event::Paired { chat: chat_a }]);
    b.pump_until(WAIT, got(Event::Paired { chat: chat_b })).await.unwrap();
    (chat_a, chat_b)
}

#[tokio::test]
async fn pair_and_chat_through_relay() {
    let (url, mut wakes) = relay().await;
    let mut a = Node::connect(client("a"), &url).await.unwrap();
    let mut b = Node::connect(client("b"), &url).await.unwrap();
    let (chat_a, chat_b) = pair(&mut a, &mut b).await;
    assert_eq!(a.client.safety_emoji(chat_a).unwrap(), b.client.safety_emoji(chat_b).unwrap());

    let out = a.client.send_text(chat_a, "hello over the relay", now()).unwrap();
    a.apply(out).await.unwrap();
    b.pump_until(WAIT, got(Event::Message { chat: chat_b })).await.unwrap();
    let (messages, out) = b.client.open_chat(chat_b, now()).unwrap();
    b.apply(out).await.unwrap();
    assert_eq!(messages[0].text, "hello over the relay");

    a.pump_until(WAIT, got(Event::Read { chat: chat_a })).await.unwrap();
    b.pump_until(Duration::from_millis(300), |_| false).await.unwrap(); // A's ACK of the receipt
    assert_eq!(a.client.outbox_len(chat_a).unwrap(), 0);
    assert_eq!(b.client.outbox_len(chat_b).unwrap(), 0);
    assert!(wakes.try_recv().is_err(), "both were online: nobody was woken");
}

#[tokio::test]
async fn offline_recipient_is_woken_then_receives() {
    let (url, mut wakes) = relay().await;
    let mut a = Node::connect(client("a"), &url).await.unwrap();
    let mut b = Node::connect(client("b"), &url).await.unwrap();
    let (chat_a, chat_b) = pair(&mut a, &mut b).await;
    let b_client = b.close().await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let out = a.client.send_text(chat_a, "are you there?", now()).unwrap();
    a.apply(out).await.unwrap();
    let woken = tokio::time::timeout(WAIT, wakes.recv()).await.unwrap().unwrap();
    assert_eq!(woken, WakeTarget { platform: Platform::Dev, token: "b".into() });
    assert_eq!(a.client.outbox_len(chat_a).unwrap(), 1, "the relay kept nothing; A did");

    // B's phone wakes and connects; the relay tells A, and A sends again.
    let mut b = Node::connect(b_client, &url).await.unwrap();
    let (_, b_events) = tokio::join!(
        a.pump_until(Duration::from_secs(1), |_| false),
        b.pump_until(WAIT, got(Event::Message { chat: chat_b })),
    );
    assert!(b_events.unwrap().contains(&Event::Message { chat: chat_b }));
    assert_eq!(a.client.outbox_len(chat_a).unwrap(), 0, "B's ACK arrived");
    let (messages, _) = b.client.open_chat(chat_b, now()).unwrap();
    assert_eq!(messages.len(), 1, "delivered once");
}

#[tokio::test]
async fn sender_reconnecting_resends_its_outbox() {
    let (url, _wakes) = relay().await;
    let mut a = Node::connect(client("a"), &url).await.unwrap();
    let mut b = Node::connect(client("b"), &url).await.unwrap();
    let (chat_a, chat_b) = pair(&mut a, &mut b).await;
    let b_client = b.close().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let out = a.client.send_text(chat_a, "sent while you were away", now()).unwrap();
    a.apply(out).await.unwrap();
    let a_client = a.close().await; // A's app goes to sleep too

    let mut b = Node::connect(b_client, &url).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut a = Node::connect(a_client, &url).await.unwrap(); // A opens the app later
    let (_, b_events) = tokio::join!(
        a.pump_until(Duration::from_secs(1), |_| false),
        b.pump_until(WAIT, got(Event::Message { chat: chat_b })),
    );
    assert!(b_events.unwrap().contains(&Event::Message { chat: chat_b }));
    assert_eq!(a.client.outbox_len(chat_a).unwrap(), 0);
}

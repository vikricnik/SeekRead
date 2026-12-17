//! Two or three clients wired together by a loopback "relay" that delivers every send at once.

use std::collections::VecDeque;

use messenger_proto::{MAX_FRAME_BYTES, TICKET_LIFETIME_SECS, b64, random_bytes, relay_public_key};

use crate::*;

const NOW: u64 = 1_800_000_000;
const RELAY_SECRET: [u8; 32] = [7; 32];

fn client(name: &str) -> Client {
    let mut client = Client::open(":memory:", &random_bytes(), relay_public_key(&RELAY_SECRET)).unwrap();
    client.set_wake_target(WakeTarget { platform: Platform::Dev, token: name.into() }).unwrap();
    client
}

/// Delivers every `Send` to all clients (only the inbox owner acts on it), including the replies
/// they produce. Returns each client's events.
fn route(frames: Vec<ClientFrame>, clients: &mut [&mut Client]) -> Vec<Vec<Event>> {
    let mut events = vec![Vec::new(); clients.len()];
    let mut queue = VecDeque::from(frames);
    while let Some(frame) = queue.pop_front() {
        let ClientFrame::Send { inbox, blob, .. } = frame else { continue };
        for (i, client) in clients.iter_mut().enumerate() {
            let out = client.handle(ServerFrame::Deliver { inbox: inbox.clone(), blob: blob.clone() }, NOW).unwrap();
            events[i].extend(out.events);
            queue.extend(out.frames);
        }
    }
    events
}

fn pair(a: &mut Client, b: &mut Client) -> (ChatId, ChatId) {
    let (_, offer, _) = a.start_pairing().unwrap();
    let (chat_b, answer, out) = b.accept_pairing(&offer, NOW).unwrap();
    route(out.frames, &mut [&mut *a, &mut *b]);
    let (chat_a, out) = a.finish_pairing(&answer, NOW).unwrap();
    assert_eq!(out.events, [Event::Paired { chat: chat_a }]);
    let events = route(out.frames, &mut [&mut *a, &mut *b]);
    assert_eq!(events[1], [Event::Paired { chat: chat_b }]);
    (chat_a, chat_b)
}

fn sends(out: &Output) -> Vec<(String, Option<String>)> {
    out.frames
        .iter()
        .filter_map(|f| match f {
            ClientFrame::Send { blob, ticket, .. } => Some((blob.clone(), ticket.clone())),
            ClientFrame::Subscribe { .. } => None,
        })
        .collect()
}

#[test]
fn pairing_completes_and_emoji_match() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, chat_b) = pair(&mut a, &mut b);
    assert_eq!(a.safety_emoji(chat_a).unwrap(), b.safety_emoji(chat_b).unwrap());
    assert!(a.chats().unwrap()[0].paired && b.chats().unwrap()[0].paired);
    assert_eq!(b.outbox_len(chat_b).unwrap(), 0, "the hello was ACKed");
}

#[test]
fn hello_before_answer_is_held() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (_, offer, _) = a.start_pairing().unwrap();
    let (_, answer, out) = b.accept_pairing(&offer, NOW).unwrap();
    let early = route(out.frames, &mut [&mut a]);
    assert!(early[0].is_empty(), "A can't open the hello before scanning B's code");
    let (chat_a, out) = a.finish_pairing(&answer, NOW).unwrap();
    assert_eq!(out.events, [Event::Paired { chat: chat_a }]);
    assert_eq!(sends(&out).len(), 1, "the ACK for the held hello");
}

#[test]
fn garbage_qr_is_refused() {
    let (mut a, mut b) = (client("a"), client("b"));
    assert!(matches!(a.accept_pairing("nope", NOW), Err(Error::BadQr)));
    assert!(matches!(a.finish_pairing("nope", NOW), Err(Error::BadQr)));
    let (_, offer, _) = a.start_pairing().unwrap();
    assert!(matches!(b.finish_pairing(&offer, NOW), Err(Error::BadQr)), "an offer is not an answer");
}

#[test]
fn hello_from_wrong_identity_is_refused() {
    let (mut a, mut b, mut c) = (client("a"), client("b"), client("c"));
    let (_, offer, _) = a.start_pairing().unwrap();
    // C photographed A's code too, but A scans B's answer.
    let (_, _, from_c) = c.accept_pairing(&offer, NOW).unwrap();
    let (chat_b, answer, from_b) = b.accept_pairing(&offer, NOW).unwrap();
    route(from_c.frames, &mut [&mut a]);
    route(from_b.frames, &mut [&mut a]);
    let (chat_a, out) = a.finish_pairing(&answer, NOW).unwrap();
    assert_eq!(out.events, [Event::Paired { chat: chat_a }]);
    let events = route(out.frames, &mut [&mut a, &mut b, &mut c]);
    assert_eq!(events[1], [Event::Paired { chat: chat_b }]);
    assert!(events[2].is_empty(), "C is not paired with A");
}

#[test]
fn text_is_delivered_acked_and_read_once() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, chat_b) = pair(&mut a, &mut b);

    let out = a.send_text(chat_a, "hi", NOW).unwrap();
    let events = route(out.frames, &mut [&mut a, &mut b]);
    assert_eq!(events[1], [Event::Message { chat: chat_b }]);
    assert_eq!(a.outbox_len(chat_a).unwrap(), 0);
    assert_eq!(b.chats().unwrap()[0].unread, 1);

    let (messages, out) = b.open_chat(chat_b, NOW).unwrap();
    assert_eq!(messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["hi"]);
    let events = route(out.frames, &mut [&mut a, &mut b]);
    assert_eq!(events[0], [Event::Read { chat: chat_a }]);
    assert_eq!(b.outbox_len(chat_b).unwrap(), 0, "the receipt was ACKed");

    let (mine, _) = a.open_chat(chat_a, NOW).unwrap();
    assert!(mine[0].outgoing && mine[0].read_by_peer);
    a.leave_chat(chat_a).unwrap();
    b.leave_chat(chat_b).unwrap();
    assert!(a.open_chat(chat_a, NOW).unwrap().0.is_empty());
    assert!(b.open_chat(chat_b, NOW).unwrap().0.is_empty());
}

#[test]
fn unread_and_unread_by_peer_survive_leaving() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, chat_b) = pair(&mut a, &mut b);
    let out = a.send_text(chat_a, "later", NOW).unwrap();
    route(out.frames, &mut [&mut a, &mut b]);
    a.leave_chat(chat_a).unwrap();
    b.purge(NOW).unwrap();
    assert_eq!(a.open_chat(chat_a, NOW).unwrap().0.len(), 1, "B hasn't read it yet");
    assert_eq!(b.chats().unwrap()[0].unread, 1, "B never opened the chat");
    assert_eq!(b.open_chat(chat_b, NOW).unwrap().0.len(), 1);
}

#[test]
fn duplicate_blob_shown_once_and_reacked() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, chat_b) = pair(&mut a, &mut b);
    let out = a.send_text(chat_a, "once", NOW).unwrap();
    let ClientFrame::Send { inbox, blob, .. } = out.frames[0].clone() else { panic!("not a send") };
    let deliver = ServerFrame::Deliver { inbox, blob };
    let first = b.handle(deliver.clone(), NOW).unwrap();
    let second = b.handle(deliver, NOW).unwrap();
    assert_eq!(first.events, [Event::Message { chat: chat_b }]);
    assert!(second.events.is_empty());
    assert_eq!((sends(&first).len(), sends(&second).len()), (1, 1), "ACKed both times");
    route(second.frames, &mut [&mut a]);
    assert_eq!(a.outbox_len(chat_a).unwrap(), 0);
    assert_eq!(b.open_chat(chat_b, NOW).unwrap().0.len(), 1);
}

#[test]
fn receipts_and_acks_never_carry_a_wake_ticket() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, chat_b) = pair(&mut a, &mut b);
    let text = a.send_text(chat_a, "x", NOW).unwrap();
    assert!(sends(&text)[0].1.is_some(), "a text may wake B");
    let ClientFrame::Send { inbox, blob, .. } = text.frames[0].clone() else { panic!("not a send") };
    let ack = b.handle(ServerFrame::Deliver { inbox, blob }, NOW).unwrap();
    assert!(sends(&ack)[0].1.is_none(), "an ACK never wakes");
    let (_, receipt) = b.open_chat(chat_b, NOW).unwrap();
    assert!(sends(&receipt)[0].1.is_none(), "a read receipt never wakes");
}

#[test]
fn too_long_text_is_refused() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, _) = pair(&mut a, &mut b);
    let text = "x".repeat(MAX_TEXT_BYTES + 1);
    assert!(matches!(a.send_text(chat_a, &text, NOW), Err(Error::TooLong)));
    assert_eq!(a.outbox_len(chat_a).unwrap(), 0);
}

#[test]
fn challenge_resends_outbox() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, _) = pair(&mut a, &mut b);
    let first = a.send_text(chat_a, "pending", NOW).unwrap();
    let out = a.handle(ServerFrame::Challenge { nonce: b64([1u8; 32]) }, NOW).unwrap();
    assert!(matches!(out.frames[0], ClientFrame::Subscribe { ref inboxes } if inboxes.len() == 1));
    assert_eq!(sends(&out), sends(&first), "byte-identical re-send, same wake ticket");
}

#[test]
fn online_resends_only_that_chat() {
    let (mut a, mut b, mut c) = (client("a"), client("b"), client("c"));
    let (a_b, _) = pair(&mut a, &mut b);
    let (a_c, _) = pair(&mut a, &mut c);
    a.send_text(a_b, "to b", NOW).unwrap();
    let to_c = a.send_text(a_c, "to c", NOW).unwrap();
    let ClientFrame::Send { inbox, .. } = &to_c.frames[0] else { panic!("not a send") };
    let out = a.handle(ServerFrame::Online { inbox: inbox.clone() }, NOW).unwrap();
    assert_eq!(sends(&out), sends(&to_c));
}

#[test]
fn deleted_chat_ignores_its_inbox() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, chat_b) = pair(&mut a, &mut b);
    b.delete_chat(chat_b).unwrap();
    let out = a.send_text(chat_a, "anyone?", NOW).unwrap();
    let events = route(out.frames, &mut [&mut b]);
    assert!(events[0].is_empty());
    assert!(b.chats().unwrap().is_empty());
}

#[test]
fn reopening_the_database_keeps_keys_and_chats() {
    let dir = std::env::temp_dir().join(format!("messenger-core-test-{}", b64(random_bytes::<6>()).replace('/', "_")));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.db");
    let path = path.to_str().unwrap();
    let key = random_bytes();
    let mut a = Client::open(path, &key, relay_public_key(&RELAY_SECRET)).unwrap();
    let mut b = client("b");
    let (chat_a, chat_b) = pair(&mut a, &mut b);
    drop(a);
    let mut a = Client::open(path, &key, relay_public_key(&RELAY_SECRET)).unwrap();
    let out = a.send_text(chat_a, "still here", NOW).unwrap();
    assert_eq!(route(out.frames, &mut [&mut a, &mut b])[1], [Event::Message { chat: chat_b }]);
    assert!(Client::open(path, &random_bytes(), relay_public_key(&RELAY_SECRET)).is_err(), "wrong key");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nicknames_stay_local_and_survive_old_databases() {
    let dir = std::env::temp_dir().join(format!("messenger-core-test-{}", b64(random_bytes::<6>()).replace('/', "_")));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("n.db");
    let path = path.to_str().unwrap();
    let key = random_bytes();
    let mut a = Client::open(path, &key, relay_public_key(&RELAY_SECRET)).unwrap();
    let mut b = client("b");
    let (chat_a, _) = pair(&mut a, &mut b);

    a.rename_chat(chat_a, "  Bob \n").unwrap();
    assert_eq!(a.chats().unwrap()[0].name.as_deref(), Some("Bob"));
    assert_eq!(b.chats().unwrap()[0].name, None, "never sent to the other phone");
    a.rename_chat(chat_a, " ").unwrap();
    assert_eq!(a.chats().unwrap()[0].name, None, "blank clears it");
    assert!(matches!(a.rename_chat(chat_a + 99, "x"), Err(Error::UnknownChat)));

    // A database from before nicknames gets the column when opened.
    drop(a);
    crate::store::open(path, &key).unwrap().execute_batch("ALTER TABLE chats DROP COLUMN name").unwrap();
    let mut a = Client::open(path, &key, relay_public_key(&RELAY_SECRET)).unwrap();
    assert_eq!(a.chats().unwrap()[0].name, None);
    a.rename_chat(chat_a, "Bob").unwrap();
    assert_eq!(a.chats().unwrap()[0].name.as_deref(), Some("Bob"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_receipt_that_cannot_be_sent_leaves_the_message_unread() {
    let dir = std::env::temp_dir().join(format!("messenger-core-test-{}", b64(random_bytes::<6>()).replace('/', "_")));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("b.db");
    let path = path.to_str().unwrap();
    let key = random_bytes();
    let mut a = client("a");
    let mut b = Client::open(path, &key, relay_public_key(&RELAY_SECRET)).unwrap();
    let (chat_a, chat_b) = pair(&mut a, &mut b);
    let out = a.send_text(chat_a, "hi", NOW).unwrap();
    route(out.frames, &mut [&mut a, &mut b]);

    // B's session can't be loaded, so the receipt can't be encrypted and open_chat fails.
    crate::store::open(path, &key).unwrap().execute("UPDATE chats SET session = 'broken'", []).unwrap();
    assert!(b.open_chat(chat_b, NOW).is_err());
    b.purge(NOW).unwrap();
    assert_eq!(b.chats().unwrap()[0].unread, 1, "never shown, so not read, and the purge kept it");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn big_receipts_and_subscribes_are_split_under_the_frame_limit() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, chat_b) = pair(&mut a, &mut b);
    for i in 0..501 {
        let out = a.send_text(chat_a, &format!("message {i}"), NOW).unwrap();
        route(out.frames, &mut [&mut a, &mut b]);
    }
    let (messages, receipts) = b.open_chat(chat_b, NOW).unwrap();
    assert_eq!(messages.len(), 501);
    assert_eq!(receipts.frames.len(), 2, "500 ids, then 1");
    route(receipts.frames.clone(), &mut [&mut a, &mut b]);
    assert!(a.open_chat(chat_a, NOW).unwrap().0.iter().all(|m| m.read_by_peer), "both receipts arrived");

    for _ in 0..250 {
        a.start_pairing().unwrap();
    }
    let out = a.handle(ServerFrame::Challenge { nonce: b64([1u8; 32]) }, NOW).unwrap();
    let subscribes = out.frames.iter().filter(|f| matches!(f, ClientFrame::Subscribe { .. })).count();
    assert_eq!(subscribes, 2, "251 inboxes, in groups of 200");
    for frame in receipts.frames.iter().chain(&out.frames) {
        assert!(serde_json::to_string(frame).unwrap().len() <= MAX_FRAME_BYTES);
    }
}

#[test]
fn text_is_measured_as_it_travels() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, _) = pair(&mut a, &mut b);
    // 3,000 bytes typed, 18,000 once JSON-escaped.
    assert!(matches!(a.send_text(chat_a, &"\u{1}".repeat(3000), NOW), Err(Error::TooLong)));
    let biggest = a.send_text(chat_a, &"x".repeat(MAX_TEXT_BYTES), NOW).unwrap();
    assert!(serde_json::to_string(&biggest.frames[0]).unwrap().len() <= MAX_FRAME_BYTES);
}

#[test]
fn month_old_undelivered_sends_are_dropped() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, _) = pair(&mut a, &mut b);
    a.send_text(chat_a, "nobody answers", NOW).unwrap(); // never delivered, so never ACKed
    a.purge(NOW + 60).unwrap();
    assert_eq!(a.outbox_len(chat_a).unwrap(), 1, "a fresh send stays");
    a.purge(NOW + TICKET_LIFETIME_SECS + 1).unwrap();
    assert_eq!(a.outbox_len(chat_a).unwrap(), 0);
    assert_eq!(a.pending().unwrap(), 0, "nothing left to stay awake for");
}

#[test]
fn a_changed_qr_secret_means_no_pairing() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (_, offer, _) = a.start_pairing().unwrap();
    let (_, answer, out) = b.accept_pairing(&offer, NOW).unwrap();
    route(out.frames, &mut [&mut a, &mut b]); // B's hello waits on A
    // The secret in B's code isn't the one B used: the post-quantum keys can't match.
    let mut answer: crate::pairing::Answer = crate::pairing::decode(&answer).unwrap();
    answer.s = b64([7u8; 32]);
    let (chat_a, out) = a.finish_pairing(&crate::pairing::encode(&answer), NOW).unwrap();
    assert!(out.events.is_empty(), "B's hello doesn't open");
    assert!(matches!(a.send_text(chat_a, "hi", NOW), Err(Error::NotPaired)));
}

#[test]
fn a_message_overtaken_by_a_newer_one_still_opens() {
    let (mut a, mut b) = (client("a"), client("b"));
    let (chat_a, chat_b) = pair(&mut a, &mut b);
    let first = a.send_text(chat_a, "first", NOW).unwrap();
    let second = a.send_text(chat_a, "second", NOW).unwrap();
    route(second.frames, &mut [&mut a, &mut b]);
    route(first.frames, &mut [&mut a, &mut b]); // a re-send of the older one comes after
    let mut texts: Vec<String> = b.open_chat(chat_b, NOW).unwrap().0.into_iter().map(|m| m.text).collect();
    texts.sort();
    assert_eq!(texts, ["first", "second"]);
    assert_eq!(a.outbox_len(chat_a).unwrap(), 0, "both were ACKed");
}

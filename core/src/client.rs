//! The client state machine. Methods take `now` (Unix seconds) and return frames to send.

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use vodozemac::{
    Curve25519PublicKey,
    olm::{Account, AccountPickle, OlmMessage, Session, SessionConfig, SessionPickle},
};

use messenger_proto::{
    ClientFrame, InboxKey, ServerFrame, TICKET_LIFETIME_SECS, WakeTarget, b64, random_bytes,
    seal_ticket, unb64,
};

use crate::{
    ChatId, ChatView, Error, Event, MAX_TEXT_BYTES, MessageView, Output, Result,
    envelope::{Body, Envelope},
    pairing::{self, Answer, Offer},
    pq::{self, Chain},
    store,
};

/// Dedupe records older than this are dropped; a re-send that late would show twice.
const RECEIVED_TTL_SECS: u64 = 30 * 24 * 60 * 60;
/// Blobs kept per chat while A hasn't scanned B's code yet; only someone who saw A's code can send them.
const MAX_HELD: i64 = 16;
/// Unacknowledged sends are dropped after this: the peer's ticket has expired too, and a lost or
/// deleted chat on the other side would otherwise be re-sent (and woken) forever.
const OUTBOX_TTL_SECS: u64 = TICKET_LIFETIME_SECS;
/// Inboxes per subscribe and ids per read receipt: both frames stay far under `MAX_FRAME_BYTES`.
const SUBSCRIBE_CHUNK: usize = 200;
const RECEIPT_CHUNK: usize = 500;

pub struct Client {
    db: Connection,
    account: Account,
    pickle_key: [u8; 32],
    relay_public_key: [u8; 32],
    /// The current connection's challenge; `None` while offline.
    nonce: Option<Vec<u8>>,
}

fn crypto(e: impl std::fmt::Display) -> Error {
    Error::Crypto(e.to_string())
}

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&hasher.finalize());
    out
}

fn blob_hash(blob: &[u8]) -> String {
    b64(sha256(&[blob]))
}

impl Client {
    pub fn open(path: &str, db_key: &[u8; 32], relay_public_key: [u8; 32]) -> Result<Self> {
        let db = store::open(path, db_key)?;
        let pickle_key = sha256(&[b"pickle", db_key]);
        let stored: Option<String> =
            db.query_row("SELECT pickle FROM account", [], |r| r.get(0)).optional()?;
        let account = match stored {
            Some(pickle) => Account::from_pickle(
                AccountPickle::from_encrypted(&pickle, &pickle_key).map_err(crypto)?,
            ),
            None => Account::new(),
        };
        let client = Self { db, account, pickle_key, relay_public_key, nonce: None };
        client.save_account(&client.db)?;
        Ok(client)
    }

    /// Our own push token. Saved, since it never leaves this phone unsealed.
    pub fn set_wake_target(&mut self, target: WakeTarget) -> Result<()> {
        let json = serde_json::to_string(&target).expect("plain struct serializes");
        self.db.execute(
            "INSERT INTO settings (key, value) VALUES ('wake', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [json],
        )?;
        Ok(())
    }

    // ---- pairing ----

    /// A's side: the new chat (delete it if pairing is cancelled), the code to show, and a subscribe.
    pub fn start_pairing(&mut self) -> Result<(ChatId, String, Output)> {
        let _ = self.account.generate_one_time_keys(1);
        let otk = *self.account.one_time_keys().values().next().ok_or_else(|| crypto("no one-time key"))?;
        self.account.mark_keys_as_published();
        let inbox = InboxKey::generate();
        let secret = random_bytes::<{ pq::SECRET_BYTES }>();
        let tx = self.db.unchecked_transaction()?;
        self.save_account(&tx)?;
        tx.execute(
            "INSERT INTO chats (my_inbox_key, my_inbox, my_inbox_pub, pq_secret) VALUES (?1, ?2, ?3, ?4)",
            params![&inbox.to_bytes()[..], inbox.id(), inbox.public_b64(), &secret[..]],
        )?;
        let chat = tx.last_insert_rowid();
        tx.commit()?;
        let offer = Offer {
            v: pairing::VERSION,
            identity: self.account.curve25519_key().to_base64(),
            otk: otk.to_base64(),
            inbox: inbox.public_b64(),
            s: b64(secret),
        };
        Ok((chat, pairing::encode(&offer), self.subscribe()?))
    }

    /// Either side's scan: an offer is accepted (B gets a code to show back), an answer finishes A's side.
    pub fn scan(&mut self, code: &str, now: u64) -> Result<(ChatId, Option<String>, Output)> {
        match self.accept_pairing(code, now) {
            Ok((chat, answer, out)) => Ok((chat, Some(answer), out)),
            Err(Error::BadQr) => {
                let (chat, out) = self.finish_pairing(code, now)?;
                Ok((chat, None, out))
            }
            Err(e) => Err(e),
        }
    }

    /// B's side, after scanning A's code: B's code to show back, a subscribe and the hello.
    pub fn accept_pairing(&mut self, offer: &str, now: u64) -> Result<(ChatId, String, Output)> {
        let offer: Offer = pairing::decode(offer)?;
        if offer.v != pairing::VERSION {
            return Err(Error::BadQr);
        }
        let identity = Curve25519PublicKey::from_base64(&offer.identity).map_err(|_| Error::BadQr)?;
        let otk = Curve25519PublicKey::from_base64(&offer.otk).map_err(|_| Error::BadQr)?;
        let peer_inbox = pairing::inbox_from(&offer.inbox)?;
        let offer_secret = pairing::secret_from(&offer.s)?;
        let secret = random_bytes::<{ pq::SECRET_BYTES }>();
        let my_identity = self.account.curve25519_key().to_base64();
        // B answers, so it sends on the answer chain and receives on the offer chain.
        let (offer_chain, answer_chain) = Chain::pair(&offer_secret, &secret, &offer.identity, &my_identity);
        let session = self
            .account
            .create_outbound_session(SessionConfig::version_1(), identity, otk)
            .map_err(crypto)?;
        let inbox = InboxKey::generate();
        self.db.execute(
            "INSERT INTO chats (my_inbox_key, my_inbox, my_inbox_pub, peer_identity, peer_inbox, peer_inbox_pub,
                                session, pq_send, pq_recv)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                &inbox.to_bytes()[..],
                inbox.id(),
                inbox.public_b64(),
                offer.identity,
                peer_inbox,
                offer.inbox,
                self.session_pickle(&session),
                answer_chain.to_bytes(),
                offer_chain.to_bytes()
            ],
        )?;
        let chat = self.db.last_insert_rowid();
        let answer =
            Answer { v: pairing::VERSION, identity: my_identity, inbox: inbox.public_b64(), to: peer_inbox, s: b64(secret) };
        let mut out = self.subscribe()?;
        out.frames.extend(self.send_envelope(chat, Body::Hello, now)?);
        Ok((chat, pairing::encode(&answer), out))
    }

    /// A's side, after scanning B's code. Opens B's hello if it already arrived.
    pub fn finish_pairing(&mut self, answer: &str, now: u64) -> Result<(ChatId, Output)> {
        let answer: Answer = pairing::decode(answer)?;
        if answer.v != pairing::VERSION {
            return Err(Error::BadQr);
        }
        Curve25519PublicKey::from_base64(&answer.identity).map_err(|_| Error::BadQr)?;
        let peer_inbox = pairing::inbox_from(&answer.inbox)?;
        let answer_secret = pairing::secret_from(&answer.s)?;
        let (chat, secret): (ChatId, Vec<u8>) = self
            .db
            .query_row(
                "SELECT id, pq_secret FROM chats WHERE my_inbox = ?1 AND peer_identity IS NULL",
                [&answer.to],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Error::BadQr)?;
        let my_identity = self.account.curve25519_key().to_base64();
        // A showed the offer, so it sends on the offer chain and receives on the answer chain.
        let (offer_chain, answer_chain) = Chain::pair(&secret, &answer_secret, &my_identity, &answer.identity);
        self.db.execute(
            "UPDATE chats SET peer_identity = ?1, peer_inbox = ?2, peer_inbox_pub = ?3,
                              pq_send = ?4, pq_recv = ?5, pq_secret = NULL
             WHERE id = ?6",
            params![answer.identity, peer_inbox, answer.inbox, offer_chain.to_bytes(), answer_chain.to_bytes(), chat],
        )?;
        let held: Vec<Vec<u8>> = self
            .db
            .prepare("SELECT blob FROM held WHERE chat_id = ?1 ORDER BY rowid")?
            .query_map([chat], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        self.db.execute("DELETE FROM held WHERE chat_id = ?1", [chat])?;
        let mut out = Output::default();
        for blob in held {
            self.receive(chat, &blob, now, &mut out)?;
        }
        Ok((chat, out))
    }

    /// Four emoji both screens show; they match only if each phone scanned the other's code.
    pub fn safety_emoji(&self, chat: ChatId) -> Result<[&'static str; 4]> {
        let (my_inbox_pub, peer_identity, peer_inbox_pub): (String, Option<String>, Option<String>) = self
            .db
            .query_row(
                "SELECT my_inbox_pub, peer_identity, peer_inbox_pub FROM chats WHERE id = ?1",
                [chat],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::UnknownChat)?;
        let (Some(peer_identity), Some(peer_inbox_pub)) = (peer_identity, peer_inbox_pub) else {
            return Err(Error::NotPaired);
        };
        let mine = format!("{}{my_inbox_pub}", self.account.curve25519_key().to_base64());
        let theirs = format!("{peer_identity}{peer_inbox_pub}");
        Ok(pairing::safety_emoji(mine.as_bytes(), theirs.as_bytes()))
    }

    // ---- relay frames ----

    pub fn handle(&mut self, frame: ServerFrame, now: u64) -> Result<Output> {
        match frame {
            ServerFrame::Challenge { nonce } => {
                self.nonce = Some(unb64(&nonce).ok_or_else(|| crypto("bad challenge"))?);
                let mut out = self.subscribe()?;
                out.frames.extend(self.resend(None)?);
                Ok(out)
            }
            ServerFrame::Online { inbox } => {
                let chat: Option<ChatId> = self
                    .db
                    .query_row("SELECT id FROM chats WHERE peer_inbox = ?1", [&inbox], |r| r.get(0))
                    .optional()?;
                let frames = match chat {
                    Some(chat) => self.resend(Some(chat))?,
                    None => Vec::new(),
                };
                Ok(Output { frames, events: Vec::new() })
            }
            ServerFrame::Deliver { inbox, blob } => {
                let mut out = Output::default();
                let Some(blob) = unb64(&blob) else { return Ok(out) };
                let chat: Option<(ChatId, bool)> = self
                    .db
                    .query_row(
                        "SELECT id, peer_identity IS NULL FROM chats WHERE my_inbox = ?1",
                        [&inbox],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                match chat {
                    None => {} // a deleted chat's inbox
                    Some((chat, true)) => {
                        // B's hello usually beats A's scan of B's code: hold it for finish_pairing.
                        self.db.execute(
                            "INSERT INTO held (chat_id, blob)
                             SELECT ?1, ?2 WHERE (SELECT COUNT(*) FROM held WHERE chat_id = ?1) < ?3",
                            params![chat, blob, MAX_HELD],
                        )?;
                    }
                    Some((chat, false)) => self.receive(chat, &blob, now, &mut out)?,
                }
                Ok(out)
            }
        }
    }

    // ---- messages ----

    pub fn send_text(&mut self, chat: ChatId, text: &str, now: u64) -> Result<Output> {
        // Measured as it travels, JSON-escaped: a control character takes 6 bytes there.
        if serde_json::to_string(text).expect("a string serializes").len() - 2 > MAX_TEXT_BYTES {
            return Err(Error::TooLong);
        }
        let id = b64(random_bytes::<16>());
        let body = Body::Text { id: id.clone(), text: text.into(), sent_at: now };
        let frames = self.send_envelope(chat, body, now)?;
        self.db.execute(
            "INSERT INTO messages (chat_id, id, outgoing, text, sent_at) VALUES (?1, ?2, 1, ?3, ?4)",
            params![chat, id, text, now as i64],
        )?;
        Ok(Output { frames, events: Vec::new() })
    }

    pub fn chats(&self) -> Result<Vec<ChatView>> {
        let mut stmt = self.db.prepare(
            "SELECT c.id, c.paired,
                    (SELECT COUNT(*) FROM messages m WHERE m.chat_id = c.id AND m.outgoing = 0 AND m.seen = 0),
                    c.name
             FROM chats c ORDER BY c.id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ChatView { id: r.get(0)?, paired: r.get(1)?, unread: r.get::<_, i64>(2)? as usize, name: r.get(3)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A nickname on this phone only; it is never sent. A blank name clears it.
    pub fn rename_chat(&mut self, chat: ChatId, name: &str) -> Result<()> {
        let name = Some(name.trim()).filter(|n| !n.is_empty());
        if self.db.execute("UPDATE chats SET name = ?1 WHERE id = ?2", params![name, chat])? == 0 {
            return Err(Error::UnknownChat);
        }
        Ok(())
    }

    /// The chat as shown on screen. Incoming messages count as read now, and the peer gets a receipt.
    pub fn open_chat(&mut self, chat: ChatId, now: u64) -> Result<(Vec<MessageView>, Output)> {
        let rows: Vec<(MessageView, bool)> = self
            .db
            .prepare(
                "SELECT id, outgoing, text, sent_at, read_by_peer, seen FROM messages
                 WHERE chat_id = ?1 ORDER BY sent_at, rowid",
            )?
            .query_map([chat], |r| {
                let view = MessageView {
                    id: r.get(0)?,
                    outgoing: r.get(1)?,
                    text: r.get(2)?,
                    sent_at: r.get::<_, i64>(3)? as u64,
                    read_by_peer: r.get(4)?,
                };
                Ok((view, r.get(5)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let newly_read: Vec<String> =
            rows.iter().filter(|(m, seen)| !m.outgoing && !seen).map(|(m, _)| m.id.clone()).collect();
        let mut out = Output::default();
        if !newly_read.is_empty() {
            // Receipts first: if one fails, nothing is marked read (and purged unseen); the next open retries.
            for ids in newly_read.chunks(RECEIPT_CHUNK) {
                out.frames.extend(self.send_envelope(chat, Body::Read { ids: ids.to_vec() }, now)?);
            }
            self.db.execute("UPDATE messages SET seen = 1 WHERE chat_id = ?1 AND outgoing = 0", [chat])?;
        }
        Ok((rows.into_iter().map(|(m, _)| m).collect(), out))
    }

    /// Call when the chat leaves the screen: read messages are deleted.
    pub fn leave_chat(&mut self, chat: ChatId) -> Result<()> {
        self.delete_read(Some(chat))
    }

    /// Call at launch and when the app goes to the background. Also drops month-old undelivered sends.
    pub fn purge(&mut self, now: u64) -> Result<()> {
        self.db.execute("DELETE FROM received WHERE at < ?1", [now.saturating_sub(RECEIVED_TTL_SECS) as i64])?;
        self.db.execute("DELETE FROM outbox WHERE at < ?1", [now.saturating_sub(OUTBOX_TTL_SECS) as i64])?;
        self.delete_read(None)
    }

    /// Blocks a contact: the inbox goes, and with it every message, ticket and key for the chat.
    pub fn delete_chat(&mut self, chat: ChatId) -> Result<()> {
        if self.db.execute("DELETE FROM chats WHERE id = ?1", [chat])? == 0 {
            return Err(Error::UnknownChat);
        }
        store::truncate_wal(&self.db)
    }

    /// Hellos and messages whose recipient was woken but hasn't ACKed yet: worth staying online for.
    /// Receipts don't count; they wake nobody.
    pub fn pending(&self) -> Result<usize> {
        let n: i64 = self.db.query_row("SELECT COUNT(*) FROM outbox WHERE wake = 1", [], |r| r.get(0))?;
        Ok(n as usize)
    }

    pub fn outbox_len(&self, chat: ChatId) -> Result<usize> {
        let n: i64 = self.db.query_row("SELECT COUNT(*) FROM outbox WHERE chat_id = ?1", [chat], |r| r.get(0))?;
        Ok(n as usize)
    }

    // ---- internals ----

    fn delete_read(&self, chat: Option<ChatId>) -> Result<()> {
        self.db.execute(
            "DELETE FROM messages WHERE (?1 IS NULL OR chat_id = ?1)
             AND ((outgoing = 0 AND seen = 1) OR (outgoing = 1 AND read_by_peer = 1))",
            [chat],
        )?;
        store::truncate_wal(&self.db)
    }

    fn save_account(&self, db: &Connection) -> Result<()> {
        db.execute(
            "INSERT INTO account (id, pickle) VALUES (1, ?1)
             ON CONFLICT (id) DO UPDATE SET pickle = excluded.pickle",
            [self.account.pickle().encrypt(&self.pickle_key)],
        )?;
        Ok(())
    }

    fn load_session(&self, pickle: &str) -> Result<Session> {
        let pickle = SessionPickle::from_encrypted(pickle, &self.pickle_key).map_err(crypto)?;
        Ok(Session::from_pickle(pickle))
    }

    fn session_pickle(&self, session: &Session) -> String {
        session.pickle().encrypt(&self.pickle_key)
    }

    /// A fresh ticket for our own wake target, for the peer to attach when it writes to us.
    fn my_ticket(&self, now: u64) -> Result<Option<String>> {
        let json: Option<String> = self
            .db
            .query_row("SELECT value FROM settings WHERE key = 'wake'", [], |r| r.get(0))
            .optional()?;
        Ok(json
            .and_then(|json| serde_json::from_str::<WakeTarget>(&json).ok())
            .map(|target| seal_ticket(&self.relay_public_key, &target, now + TICKET_LIFETIME_SECS)))
    }

    /// Subscribes for every inbox we own, if connected.
    fn subscribe(&self) -> Result<Output> {
        let mut out = Output::default();
        let Some(nonce) = &self.nonce else { return Ok(out) };
        let keys: Vec<Vec<u8>> = self
            .db
            .prepare("SELECT my_inbox_key FROM chats")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for chunk in keys.chunks(SUBSCRIBE_CHUNK) {
            let inboxes = chunk
                .iter()
                .map(|key| {
                    let key: &[u8; 32] = key.as_slice().try_into().map_err(crypto)?;
                    Ok(InboxKey::from_bytes(key).prove(nonce))
                })
                .collect::<Result<_>>()?;
            out.frames.push(ClientFrame::Subscribe { inboxes });
        }
        Ok(out)
    }

    /// Everything not yet ACKed (one chat, or all), byte-identical to the first send.
    fn resend(&self, chat: Option<ChatId>) -> Result<Vec<ClientFrame>> {
        let mut stmt = self.db.prepare(
            "SELECT c.peer_inbox, c.peer_ticket, o.blob, o.wake FROM outbox o JOIN chats c ON c.id = o.chat_id
             WHERE c.peer_inbox IS NOT NULL AND (?1 IS NULL OR o.chat_id = ?1) ORDER BY o.rowid",
        )?;
        let rows = stmt.query_map([chat], |r| {
            let wake: bool = r.get(3)?;
            Ok(ClientFrame::Send {
                inbox: r.get(0)?,
                blob: b64(r.get::<_, Vec<u8>>(2)?),
                ticket: if wake { r.get(1)? } else { None },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Encrypts `body` and, except for ACKs, keeps the blob in the outbox until the peer ACKs it.
    fn send_envelope(&self, chat: ChatId, body: Body, now: u64) -> Result<Vec<ClientFrame>> {
        type Row = (Option<String>, Option<String>, Option<String>, Option<Vec<u8>>);
        let (peer_inbox, peer_ticket, session, pq_send): Row = self
            .db
            .query_row(
                "SELECT peer_inbox, peer_ticket, session, pq_send FROM chats WHERE id = ?1",
                [chat],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or(Error::UnknownChat)?;
        let (Some(peer_inbox), Some(session), Some(send)) = (peer_inbox, session, pq_send.as_deref().and_then(Chain::from_bytes))
        else {
            return Err(Error::NotPaired);
        };
        let mut session = self.load_session(&session)?;
        let wake = body.wakes();
        // ACKs are never re-sent: if one is lost, the peer re-sends and gets ACKed again.
        let keep = !matches!(body, Body::Ack { .. });
        let envelope = Envelope { body, ticket: self.my_ticket(now)? };
        let plaintext = serde_json::to_vec(&envelope).expect("plain struct serializes");
        let (kind, bytes) = session.encrypt(&plaintext).map_err(crypto)?.to_parts();
        let (blob, send) = pq::seal(send, &[&[kind as u8][..], &bytes].concat());
        // Both ratchets and the outbox change together: reusing a step would reuse a message key.
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "UPDATE chats SET session = ?1, pq_send = ?2 WHERE id = ?3",
            params![self.session_pickle(&session), send.to_bytes(), chat],
        )?;
        if keep {
            tx.execute(
                "INSERT INTO outbox (hash, chat_id, blob, wake, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![blob_hash(&blob), chat, blob, wake, now as i64],
            )?;
        }
        tx.commit()?;
        Ok(vec![ClientFrame::Send { inbox: peer_inbox, blob: b64(&blob), ticket: peer_ticket.filter(|_| wake) }])
    }

    fn receive(&mut self, chat: ChatId, blob: &[u8], now: u64, out: &mut Output) -> Result<()> {
        let hash = blob_hash(blob);
        let duplicate: bool = self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM received WHERE hash = ?1)",
            [&hash],
            |r| r.get(0),
        )?;
        if duplicate {
            // A re-send after a lost ACK: ACK it again, show it once.
            out.frames.extend(self.send_envelope(chat, Body::Ack { hash }, now)?);
            return Ok(());
        }
        let Some(counter) = pq::counter(blob) else { return Ok(()) };
        let (peer_identity, session, paired, pq_recv): (String, Option<String>, bool, Option<Vec<u8>>) =
            self.db.query_row(
                "SELECT peer_identity, session, paired, pq_recv FROM chats WHERE id = ?1",
                [chat],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        let Some(recv) = pq_recv.as_deref().and_then(Chain::from_bytes) else { return Ok(()) };
        let kept: Option<Vec<u8>> = self
            .db
            .query_row("SELECT key FROM pq_skipped WHERE chat_id = ?1 AND counter = ?2", params![chat, counter], |r| {
                r.get(0)
            })
            .optional()?;
        let kept = kept.and_then(|key| key.try_into().ok());
        let Some(opened) = pq::open(recv, blob, kept) else { return Ok(()) };
        let Some((&kind, bytes)) = opened.inner.split_first() else { return Ok(()) };
        let Ok(message) = OlmMessage::from_parts(kind.into(), bytes) else { return Ok(()) };
        let (session, plaintext, new_session) = match (session, &message) {
            (Some(pickle), _) => {
                let mut session = self.load_session(&pickle)?;
                let Ok(plaintext) = session.decrypt(&message) else { return Ok(()) };
                (session, plaintext, false)
            }
            (None, OlmMessage::PreKey(pre_key)) => {
                let identity = Curve25519PublicKey::from_base64(&peer_identity).map_err(crypto)?;
                // vodozemac refuses a hello whose sender key isn't the identity we scanned.
                let Ok(created) =
                    self.account.create_inbound_session(SessionConfig::version_1(), identity, pre_key)
                else {
                    return Ok(());
                };
                (created.session, created.plaintext, true)
            }
            (None, OlmMessage::Normal(_)) => return Ok(()),
        };
        let Ok(envelope) = serde_json::from_slice::<Envelope>(&plaintext) else { return Ok(()) };

        let tx = self.db.unchecked_transaction()?;
        if new_session {
            self.save_account(&tx)?; // its one-time key is used up now
        }
        tx.execute(
            "UPDATE chats SET session = ?1, peer_ticket = COALESCE(?2, peer_ticket), paired = 1, pq_recv = ?3
             WHERE id = ?4",
            params![self.session_pickle(&session), envelope.ticket, opened.recv.to_bytes(), chat],
        )?;
        if kept.is_some() {
            tx.execute("DELETE FROM pq_skipped WHERE chat_id = ?1 AND counter = ?2", params![chat, counter])?;
        }
        for (skipped, key) in &opened.skipped {
            tx.execute(
                "INSERT OR IGNORE INTO pq_skipped (chat_id, counter, key) VALUES (?1, ?2, ?3)",
                params![chat, skipped, &key[..]],
            )?;
        }
        // Keys for messages more than MAX_SKIP behind are dropped: they'd never be accepted anyway.
        tx.execute(
            "DELETE FROM pq_skipped WHERE chat_id = ?1 AND counter + ?2 < ?3",
            params![chat, pq::MAX_SKIP, opened.recv.counter],
        )?;
        tx.execute("INSERT INTO received (hash, chat_id, at) VALUES (?1, ?2, ?3)", params![hash, chat, now as i64])?;
        let event = match &envelope.body {
            Body::Hello => None,
            Body::Ack { hash } => {
                tx.execute("DELETE FROM outbox WHERE chat_id = ?1 AND hash = ?2", params![chat, hash])?;
                None
            }
            Body::Text { id, text, sent_at } => {
                tx.execute(
                    "INSERT OR IGNORE INTO messages (chat_id, id, outgoing, text, sent_at) VALUES (?1, ?2, 0, ?3, ?4)",
                    params![chat, id, text, *sent_at as i64],
                )?;
                Some(Event::Message { chat })
            }
            Body::Read { ids } => {
                for id in ids {
                    tx.execute(
                        "UPDATE messages SET read_by_peer = 1 WHERE chat_id = ?1 AND outgoing = 1 AND id = ?2",
                        params![chat, id],
                    )?;
                }
                Some(Event::Read { chat })
            }
        };
        tx.commit()?;

        if !paired {
            out.events.push(Event::Paired { chat });
        }
        out.events.extend(event);
        if !matches!(envelope.body, Body::Ack { .. }) {
            out.frames.extend(self.send_envelope(chat, Body::Ack { hash }, now)?);
        }
        Ok(())
    }
}

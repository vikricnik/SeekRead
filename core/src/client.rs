//! The client state machine. Methods take `now` (Unix seconds) and return frames to send.

use diesel::{SqliteConnection, dsl::exists, prelude::*};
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
    schema::{account, chats, held, messages, outbox, pq_skipped, received, settings},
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
    db: SqliteConnection,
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

fn save_account(db: &mut SqliteConnection, pickle: &str) -> Result<()> {
    diesel::replace_into(account::table).values((account::id.eq(1), account::pickle.eq(pickle))).execute(db)?;
    Ok(())
}

/// What sending on a chat needs: where to, the wake ticket to attach, and both ratchets.
#[derive(Queryable, Selectable)]
#[diesel(table_name = chats, check_for_backend(diesel::sqlite::Sqlite))]
struct SendState {
    peer_inbox: Option<String>,
    peer_ticket: Option<String>,
    session: Option<String>,
    pq_send: Option<Vec<u8>>,
}

/// What opening a message on a chat needs.
#[derive(Queryable, Selectable)]
#[diesel(table_name = chats, check_for_backend(diesel::sqlite::Sqlite))]
struct ReceiveState {
    peer_identity: Option<String>,
    session: Option<String>,
    paired: bool,
    pq_recv: Option<Vec<u8>>,
}

/// The public keys the safety emoji are made from.
#[derive(Queryable, Selectable)]
#[diesel(table_name = chats, check_for_backend(diesel::sqlite::Sqlite))]
struct EmojiKeys {
    my_inbox_pub: String,
    peer_identity: Option<String>,
    peer_inbox_pub: Option<String>,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = messages, check_for_backend(diesel::sqlite::Sqlite))]
struct MessageRow {
    id: String,
    outgoing: bool,
    text: String,
    sent_at: i64,
    read_by_peer: bool,
    seen: bool,
}

impl Client {
    pub fn open(path: &str, db_key: &[u8; 32], relay_public_key: [u8; 32]) -> Result<Self> {
        let mut db = store::open(path, db_key)?;
        let pickle_key = sha256(&[b"pickle", db_key]);
        let stored: Option<String> = account::table.select(account::pickle).first(&mut db).optional()?;
        let account = match stored {
            Some(pickle) => Account::from_pickle(
                AccountPickle::from_encrypted(&pickle, &pickle_key).map_err(crypto)?,
            ),
            None => Account::new(),
        };
        let mut client = Self { db, account, pickle_key, relay_public_key, nonce: None };
        let pickle = client.account_pickle();
        save_account(&mut client.db, &pickle)?;
        Ok(client)
    }

    /// Our own push token. Saved, since it never leaves this phone unsealed.
    pub fn set_wake_target(&mut self, target: WakeTarget) -> Result<()> {
        let json = serde_json::to_string(&target).expect("plain struct serializes");
        diesel::replace_into(settings::table)
            .values((settings::key.eq("wake"), settings::value.eq(json)))
            .execute(&mut self.db)?;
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
        let pickle = self.account_pickle();
        let chat = self.db.transaction(|db| -> Result<ChatId> {
            save_account(db, &pickle)?;
            Ok(diesel::insert_into(chats::table)
                .values((
                    chats::my_inbox_key.eq(&inbox.to_bytes()[..]),
                    chats::my_inbox.eq(inbox.id()),
                    chats::my_inbox_pub.eq(inbox.public_b64()),
                    chats::pq_secret.eq(&secret[..]),
                ))
                .returning(chats::id)
                .get_result(db)?)
        })?;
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
        let chat = diesel::insert_into(chats::table)
            .values((
                chats::my_inbox_key.eq(&inbox.to_bytes()[..]),
                chats::my_inbox.eq(inbox.id()),
                chats::my_inbox_pub.eq(inbox.public_b64()),
                chats::peer_identity.eq(&offer.identity),
                chats::peer_inbox.eq(&peer_inbox),
                chats::peer_inbox_pub.eq(&offer.inbox),
                chats::session.eq(self.session_pickle(&session)),
                chats::pq_send.eq(answer_chain.to_bytes()),
                chats::pq_recv.eq(offer_chain.to_bytes()),
            ))
            .returning(chats::id)
            .get_result(&mut self.db)?;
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
        let (chat, secret): (ChatId, Option<Vec<u8>>) = chats::table
            .filter(chats::my_inbox.eq(&answer.to))
            .filter(chats::peer_identity.is_null())
            .select((chats::id, chats::pq_secret))
            .first(&mut self.db)
            .optional()?
            .ok_or(Error::BadQr)?;
        let secret = secret.ok_or(Error::BadQr)?;
        let my_identity = self.account.curve25519_key().to_base64();
        // A showed the offer, so it sends on the offer chain and receives on the answer chain.
        let (offer_chain, answer_chain) = Chain::pair(&secret, &answer_secret, &my_identity, &answer.identity);
        diesel::update(chats::table.find(chat))
            .set((
                chats::peer_identity.eq(&answer.identity),
                chats::peer_inbox.eq(&peer_inbox),
                chats::peer_inbox_pub.eq(&answer.inbox),
                chats::pq_send.eq(offer_chain.to_bytes()),
                chats::pq_recv.eq(answer_chain.to_bytes()),
                chats::pq_secret.eq(None::<Vec<u8>>),
            ))
            .execute(&mut self.db)?;
        let blobs: Vec<Vec<u8>> = held::table
            .filter(held::chat_id.eq(chat))
            .order(held::rowid)
            .select(held::blob)
            .load(&mut self.db)?;
        diesel::delete(held::table.filter(held::chat_id.eq(chat))).execute(&mut self.db)?;
        let mut out = Output::default();
        for blob in blobs {
            self.receive(chat, &blob, now, &mut out)?;
        }
        Ok((chat, out))
    }

    /// Four emoji both screens show; they match only if each phone scanned the other's code.
    pub fn safety_emoji(&mut self, chat: ChatId) -> Result<[&'static str; 4]> {
        let keys: EmojiKeys = chats::table
            .find(chat)
            .select(EmojiKeys::as_select())
            .first(&mut self.db)
            .optional()?
            .ok_or(Error::UnknownChat)?;
        let (Some(peer_identity), Some(peer_inbox_pub)) = (keys.peer_identity, keys.peer_inbox_pub) else {
            return Err(Error::NotPaired);
        };
        let mine = format!("{}{}", self.account.curve25519_key().to_base64(), keys.my_inbox_pub);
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
                let chat: Option<ChatId> = chats::table
                    .filter(chats::peer_inbox.eq(&inbox))
                    .select(chats::id)
                    .first(&mut self.db)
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
                let chat: Option<(ChatId, bool)> = chats::table
                    .filter(chats::my_inbox.eq(&inbox))
                    .select((chats::id, chats::peer_identity.is_null()))
                    .first(&mut self.db)
                    .optional()?;
                match chat {
                    None => {} // a deleted chat's inbox
                    Some((chat, true)) => {
                        // B's hello usually beats A's scan of B's code: hold it for finish_pairing.
                        let held_now: i64 =
                            held::table.filter(held::chat_id.eq(chat)).count().get_result(&mut self.db)?;
                        if held_now < MAX_HELD {
                            diesel::insert_into(held::table)
                                .values((held::chat_id.eq(chat), held::blob.eq(&blob)))
                                .execute(&mut self.db)?;
                        }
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
        diesel::insert_into(messages::table)
            .values((
                messages::chat_id.eq(chat),
                messages::id.eq(&id),
                messages::outgoing.eq(true),
                messages::text.eq(text),
                messages::sent_at.eq(now as i64),
            ))
            .execute(&mut self.db)?;
        Ok(Output { frames, events: Vec::new() })
    }

    pub fn chats(&mut self) -> Result<Vec<ChatView>> {
        let unread = messages::table
            .filter(messages::chat_id.eq(chats::id))
            .filter(messages::outgoing.eq(false))
            .filter(messages::seen.eq(false))
            .count()
            .single_value();
        let rows: Vec<(ChatId, bool, Option<i64>, Option<String>)> = chats::table
            .select((chats::id, chats::paired, unread, chats::name))
            .order(chats::id)
            .load(&mut self.db)?;
        Ok(rows
            .into_iter()
            .map(|(id, paired, unread, name)| ChatView { id, paired, unread: unread.unwrap_or(0) as usize, name })
            .collect())
    }

    /// A nickname on this phone only; it is never sent. A blank name clears it.
    pub fn rename_chat(&mut self, chat: ChatId, name: &str) -> Result<()> {
        let name = Some(name.trim()).filter(|n| !n.is_empty());
        if diesel::update(chats::table.find(chat)).set(chats::name.eq(name)).execute(&mut self.db)? == 0 {
            return Err(Error::UnknownChat);
        }
        Ok(())
    }

    /// The chat as shown on screen. Incoming messages count as read now, and the peer gets a receipt.
    pub fn open_chat(&mut self, chat: ChatId, now: u64) -> Result<(Vec<MessageView>, Output)> {
        let rows: Vec<MessageRow> = messages::table
            .filter(messages::chat_id.eq(chat))
            .order((messages::sent_at, messages::rowid))
            .select(MessageRow::as_select())
            .load(&mut self.db)?;
        let newly_read: Vec<String> = rows.iter().filter(|m| !m.outgoing && !m.seen).map(|m| m.id.clone()).collect();
        let mut out = Output::default();
        if !newly_read.is_empty() {
            // Receipts first: if one fails, nothing is marked read (and purged unseen); the next open retries.
            for ids in newly_read.chunks(RECEIPT_CHUNK) {
                out.frames.extend(self.send_envelope(chat, Body::Read { ids: ids.to_vec() }, now)?);
            }
            diesel::update(messages::table.filter(messages::chat_id.eq(chat)).filter(messages::outgoing.eq(false)))
                .set(messages::seen.eq(true))
                .execute(&mut self.db)?;
        }
        let messages = rows
            .into_iter()
            .map(|m| MessageView {
                id: m.id,
                outgoing: m.outgoing,
                text: m.text,
                sent_at: m.sent_at as u64,
                read_by_peer: m.read_by_peer,
            })
            .collect();
        Ok((messages, out))
    }

    /// Call when the chat leaves the screen: read messages are deleted.
    pub fn leave_chat(&mut self, chat: ChatId) -> Result<()> {
        self.delete_read(Some(chat))
    }

    /// Call at launch and when the app goes to the background. Also drops month-old undelivered sends.
    pub fn purge(&mut self, now: u64) -> Result<()> {
        let received_before = now.saturating_sub(RECEIVED_TTL_SECS) as i64;
        diesel::delete(received::table.filter(received::at.lt(received_before))).execute(&mut self.db)?;
        let sent_before = now.saturating_sub(OUTBOX_TTL_SECS) as i64;
        diesel::delete(outbox::table.filter(outbox::at.lt(sent_before))).execute(&mut self.db)?;
        self.delete_read(None)
    }

    /// Blocks a contact: the inbox goes, and with it every message, ticket and key for the chat.
    pub fn delete_chat(&mut self, chat: ChatId) -> Result<()> {
        if diesel::delete(chats::table.find(chat)).execute(&mut self.db)? == 0 {
            return Err(Error::UnknownChat);
        }
        store::truncate_wal(&mut self.db)
    }

    /// Hellos and messages whose recipient was woken but hasn't ACKed yet: worth staying online for.
    /// Receipts don't count; they wake nobody.
    pub fn pending(&mut self) -> Result<usize> {
        let n: i64 = outbox::table.filter(outbox::wake.eq(true)).count().get_result(&mut self.db)?;
        Ok(n as usize)
    }

    pub fn outbox_len(&mut self, chat: ChatId) -> Result<usize> {
        let n: i64 = outbox::table.filter(outbox::chat_id.eq(chat)).count().get_result(&mut self.db)?;
        Ok(n as usize)
    }

    // ---- internals ----

    fn delete_read(&mut self, chat: Option<ChatId>) -> Result<()> {
        let read = (messages::outgoing.eq(false).and(messages::seen.eq(true)))
            .or(messages::outgoing.eq(true).and(messages::read_by_peer.eq(true)));
        match chat {
            Some(chat) => {
                diesel::delete(messages::table.filter(messages::chat_id.eq(chat)).filter(read)).execute(&mut self.db)?
            }
            None => diesel::delete(messages::table.filter(read)).execute(&mut self.db)?,
        };
        store::truncate_wal(&mut self.db)
    }

    fn account_pickle(&self) -> String {
        self.account.pickle().encrypt(&self.pickle_key)
    }

    fn load_session(&self, pickle: &str) -> Result<Session> {
        let pickle = SessionPickle::from_encrypted(pickle, &self.pickle_key).map_err(crypto)?;
        Ok(Session::from_pickle(pickle))
    }

    fn session_pickle(&self, session: &Session) -> String {
        session.pickle().encrypt(&self.pickle_key)
    }

    /// A fresh ticket for our own wake target, for the peer to attach when it writes to us.
    fn my_ticket(&mut self, now: u64) -> Result<Option<String>> {
        let json: Option<String> =
            settings::table.find("wake").select(settings::value).first(&mut self.db).optional()?;
        Ok(json
            .and_then(|json| serde_json::from_str::<WakeTarget>(&json).ok())
            .map(|target| seal_ticket(&self.relay_public_key, &target, now + TICKET_LIFETIME_SECS)))
    }

    /// Subscribes for every inbox we own, if connected.
    fn subscribe(&mut self) -> Result<Output> {
        let mut out = Output::default();
        let Some(nonce) = &self.nonce else { return Ok(out) };
        let keys: Vec<Vec<u8>> = chats::table.select(chats::my_inbox_key).load(&mut self.db)?;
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
    fn resend(&mut self, chat: Option<ChatId>) -> Result<Vec<ClientFrame>> {
        let mut query = outbox::table
            .inner_join(chats::table)
            .filter(chats::peer_inbox.is_not_null())
            .select((chats::peer_inbox.assume_not_null(), chats::peer_ticket, outbox::blob, outbox::wake))
            .order(outbox::rowid)
            .into_boxed();
        if let Some(chat) = chat {
            query = query.filter(outbox::chat_id.eq(chat));
        }
        let rows: Vec<(String, Option<String>, Vec<u8>, bool)> = query.load(&mut self.db)?;
        Ok(rows
            .into_iter()
            .map(|(inbox, ticket, blob, wake)| ClientFrame::Send { inbox, blob: b64(blob), ticket: ticket.filter(|_| wake) })
            .collect())
    }

    /// Encrypts `body` and, except for ACKs, keeps the blob in the outbox until the peer ACKs it.
    fn send_envelope(&mut self, chat: ChatId, body: Body, now: u64) -> Result<Vec<ClientFrame>> {
        let state: SendState = chats::table
            .find(chat)
            .select(SendState::as_select())
            .first(&mut self.db)
            .optional()?
            .ok_or(Error::UnknownChat)?;
        let (Some(peer_inbox), Some(session), Some(send)) =
            (state.peer_inbox, state.session, state.pq_send.as_deref().and_then(Chain::from_bytes))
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
        let pickle = self.session_pickle(&session);
        // Both ratchets and the outbox change together: reusing a step would reuse a message key.
        self.db.transaction(|db| -> Result<()> {
            diesel::update(chats::table.find(chat))
                .set((chats::session.eq(&pickle), chats::pq_send.eq(send.to_bytes())))
                .execute(db)?;
            if keep {
                diesel::insert_into(outbox::table)
                    .values((
                        outbox::hash.eq(blob_hash(&blob)),
                        outbox::chat_id.eq(chat),
                        outbox::blob.eq(&blob),
                        outbox::wake.eq(wake),
                        outbox::at.eq(now as i64),
                    ))
                    .execute(db)?;
            }
            Ok(())
        })?;
        Ok(vec![ClientFrame::Send { inbox: peer_inbox, blob: b64(&blob), ticket: state.peer_ticket.filter(|_| wake) }])
    }

    fn receive(&mut self, chat: ChatId, blob: &[u8], now: u64, out: &mut Output) -> Result<()> {
        let hash = blob_hash(blob);
        let duplicate: bool =
            diesel::select(exists(received::table.filter(received::hash.eq(&hash)))).get_result(&mut self.db)?;
        if duplicate {
            // A re-send after a lost ACK: ACK it again, show it once.
            out.frames.extend(self.send_envelope(chat, Body::Ack { hash }, now)?);
            return Ok(());
        }
        let Some(counter) = pq::counter(blob) else { return Ok(()) };
        let state: ReceiveState =
            chats::table.find(chat).select(ReceiveState::as_select()).first(&mut self.db)?;
        let Some(recv) = state.pq_recv.as_deref().and_then(Chain::from_bytes) else { return Ok(()) };
        let kept: Option<Vec<u8>> = pq_skipped::table
            .find((chat, i64::from(counter)))
            .select(pq_skipped::key)
            .first(&mut self.db)
            .optional()?;
        let kept = kept.and_then(|key| key.try_into().ok());
        let Some(opened) = pq::open(recv, blob, kept) else { return Ok(()) };
        let Some((&kind, bytes)) = opened.inner.split_first() else { return Ok(()) };
        let Ok(message) = OlmMessage::from_parts(kind.into(), bytes) else { return Ok(()) };
        let (session, plaintext, new_session) = match (state.session, &message) {
            (Some(pickle), _) => {
                let mut session = self.load_session(&pickle)?;
                let Ok(plaintext) = session.decrypt(&message) else { return Ok(()) };
                (session, plaintext, false)
            }
            (None, OlmMessage::PreKey(pre_key)) => {
                let Some(identity) = state.peer_identity.as_deref() else { return Ok(()) };
                let identity = Curve25519PublicKey::from_base64(identity).map_err(crypto)?;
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

        // A new session used up its one-time key, so the account changes too.
        let account_pickle = new_session.then(|| self.account_pickle());
        let session_pickle = self.session_pickle(&session);
        let event = self.db.transaction(|db| -> Result<Option<Event>> {
            if let Some(pickle) = &account_pickle {
                save_account(db, pickle)?;
            }
            diesel::update(chats::table.find(chat))
                .set((
                    chats::session.eq(&session_pickle),
                    // A message without a ticket keeps the one we have.
                    envelope.ticket.as_ref().map(|ticket| chats::peer_ticket.eq(ticket)),
                    chats::paired.eq(true),
                    chats::pq_recv.eq(opened.recv.to_bytes()),
                ))
                .execute(db)?;
            if kept.is_some() {
                diesel::delete(pq_skipped::table.find((chat, i64::from(counter)))).execute(db)?;
            }
            for (skipped, key) in &opened.skipped {
                diesel::insert_or_ignore_into(pq_skipped::table)
                    .values((
                        pq_skipped::chat_id.eq(chat),
                        pq_skipped::counter.eq(i64::from(*skipped)),
                        pq_skipped::key.eq(&key[..]),
                    ))
                    .execute(db)?;
            }
            // Keys for messages more than MAX_SKIP behind are dropped: they'd never be accepted anyway.
            diesel::delete(
                pq_skipped::table
                    .filter(pq_skipped::chat_id.eq(chat))
                    .filter((pq_skipped::counter + i64::from(pq::MAX_SKIP)).lt(i64::from(opened.recv.counter))),
            )
            .execute(db)?;
            diesel::insert_into(received::table)
                .values((received::hash.eq(&hash), received::chat_id.eq(chat), received::at.eq(now as i64)))
                .execute(db)?;
            Ok(match &envelope.body {
                Body::Hello => None,
                Body::Ack { hash } => {
                    diesel::delete(outbox::table.filter(outbox::chat_id.eq(chat)).filter(outbox::hash.eq(hash)))
                        .execute(db)?;
                    None
                }
                Body::Text { id, text, sent_at } => {
                    diesel::insert_or_ignore_into(messages::table)
                        .values((
                            messages::chat_id.eq(chat),
                            messages::id.eq(id),
                            messages::outgoing.eq(false),
                            messages::text.eq(text),
                            messages::sent_at.eq(*sent_at as i64),
                        ))
                        .execute(db)?;
                    Some(Event::Message { chat })
                }
                Body::Read { ids } => {
                    diesel::update(
                        messages::table
                            .filter(messages::chat_id.eq(chat))
                            .filter(messages::outgoing.eq(true))
                            .filter(messages::id.eq_any(ids)),
                    )
                    .set(messages::read_by_peer.eq(true))
                    .execute(db)?;
                    Some(Event::Read { chat })
                }
            })
        })?;

        if !state.paired {
            out.events.push(Event::Paired { chat });
        }
        out.events.extend(event);
        if !matches!(envelope.body, Body::Ack { .. }) {
            out.frames.extend(self.send_envelope(chat, Body::Ack { hash }, now)?);
        }
        Ok(())
    }
}

//! The core for Swift and Kotlin: one `Messenger` object around `messenger_core::Client`.
//! Relay frames cross as JSON text, so the apps pass them along without parsing them.

use std::sync::{Arc, Mutex, MutexGuard};

use messenger_core::{
    ChatId, Client, Event, MessageView, Output as CoreOutput, Platform, ServerFrame, WakeTarget,
};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum MessengerError {
    #[error(transparent)]
    Core(#[from] messenger_core::Error),
    #[error("expected a 32-byte key")]
    BadKey,
    #[error("not a relay frame")]
    BadFrame,
}

type Result<T> = std::result::Result<T, MessengerError>;

#[uniffi::remote(Enum)]
pub enum Platform {
    Apns,
    Fcm,
    Dev,
}

#[uniffi::remote(Enum)]
pub enum Event {
    Paired { chat: ChatId },
    Message { chat: ChatId },
    Read { chat: ChatId },
}

#[uniffi::remote(Record)]
pub struct MessageView {
    pub id: String,
    pub outgoing: bool,
    pub text: String,
    pub sent_at: u64,
    pub read_by_peer: bool,
}

/// What a call produced: JSON frames to send to the relay as they are, and events for the UI.
#[derive(uniffi::Record)]
pub struct Output {
    pub frames: Vec<String>,
    pub events: Vec<Event>,
}

impl From<CoreOutput> for Output {
    fn from(out: CoreOutput) -> Self {
        let frames = out.frames.iter().map(|f| serde_json::to_string(f).expect("plain enum serializes"));
        Output { frames: frames.collect(), events: out.events }
    }
}

/// A new chat waiting for the other phone: show `code`; delete `chat` if pairing is cancelled.
#[derive(uniffi::Record)]
pub struct Offer {
    pub chat: ChatId,
    pub code: String,
    pub output: Output,
}

/// After a scan. `reply` is the code to show back when this phone scanned an offer.
#[derive(uniffi::Record)]
pub struct Scanned {
    pub chat: ChatId,
    pub reply: Option<String>,
    /// Both screens show the same four emoji when the codes went the right way.
    pub emoji: String,
    pub output: Output,
}

#[derive(uniffi::Record)]
pub struct Chat {
    pub id: ChatId,
    pub paired: bool,
    pub unread: u64,
    /// The safety emoji; empty until both codes are scanned. They name the chat when `name` is unset.
    pub emoji: String,
    /// The nickname set on this phone, if any.
    pub name: Option<String>,
}

#[derive(uniffi::Record)]
pub struct OpenedChat {
    pub messages: Vec<MessageView>,
    pub output: Output,
}

#[derive(uniffi::Object)]
pub struct Messenger(Mutex<Client>);

#[uniffi::export]
impl Messenger {
    #[uniffi::constructor]
    pub fn open(path: String, db_key: Vec<u8>, relay_public_key: Vec<u8>) -> Result<Arc<Self>> {
        let db_key: [u8; 32] = db_key.try_into().map_err(|_| MessengerError::BadKey)?;
        let relay_key: [u8; 32] = relay_public_key.try_into().map_err(|_| MessengerError::BadKey)?;
        Ok(Arc::new(Self(Mutex::new(Client::open(&path, &db_key, relay_key)?))))
    }

    pub fn set_wake_target(&self, platform: Platform, token: String) -> Result<()> {
        Ok(self.client().set_wake_target(WakeTarget { platform, token })?)
    }

    pub fn start_pairing(&self) -> Result<Offer> {
        let (chat, code, out) = self.client().start_pairing()?;
        Ok(Offer { chat, code, output: out.into() })
    }

    pub fn scan(&self, code: String, now: u64) -> Result<Scanned> {
        let mut client = self.client();
        let (chat, reply, out) = client.scan(&code, now)?;
        let emoji = client.safety_emoji(chat)?.join(" ");
        Ok(Scanned { chat, reply, emoji, output: out.into() })
    }

    pub fn handle(&self, frame: String, now: u64) -> Result<Output> {
        let frame: ServerFrame = serde_json::from_str(&frame).map_err(|_| MessengerError::BadFrame)?;
        Ok(self.client().handle(frame, now)?.into())
    }

    pub fn send_text(&self, chat: ChatId, text: String, now: u64) -> Result<Output> {
        Ok(self.client().send_text(chat, &text, now)?.into())
    }

    pub fn chats(&self) -> Result<Vec<Chat>> {
        let mut client = self.client();
        client
            .chats()?
            .into_iter()
            .map(|c| {
                let emoji = match client.safety_emoji(c.id) {
                    Ok(emoji) => emoji.join(" "),
                    Err(messenger_core::Error::NotPaired) => String::new(),
                    Err(e) => return Err(e.into()),
                };
                Ok(Chat { id: c.id, paired: c.paired, unread: c.unread as u64, emoji, name: c.name })
            })
            .collect()
    }

    /// The chat as shown on screen: its incoming messages count as read now.
    pub fn open_chat(&self, chat: ChatId, now: u64) -> Result<OpenedChat> {
        let (messages, out) = self.client().open_chat(chat, now)?;
        Ok(OpenedChat { messages, output: out.into() })
    }

    pub fn leave_chat(&self, chat: ChatId) -> Result<()> {
        Ok(self.client().leave_chat(chat)?)
    }

    pub fn purge(&self, now: u64) -> Result<()> {
        Ok(self.client().purge(now)?)
    }

    pub fn delete_chat(&self, chat: ChatId) -> Result<()> {
        Ok(self.client().delete_chat(chat)?)
    }

    /// A nickname on this phone only; it is never sent. A blank name clears it.
    pub fn rename_chat(&self, chat: ChatId, name: String) -> Result<()> {
        Ok(self.client().rename_chat(chat, &name)?)
    }

    /// Hellos and messages the other phones were woken for but haven't ACKed yet.
    pub fn pending(&self) -> Result<u64> {
        Ok(self.client().pending()? as u64)
    }
}

impl Messenger {
    /// A panic mid-call leaves the database consistent (every change is a transaction), so carry on.
    fn client(&self) -> MutexGuard<'_, Client> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use messenger_core::ClientFrame;

    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn messenger() -> Arc<Messenger> {
        Messenger::open(":memory:".into(), vec![1; 32], vec![2; 32]).unwrap()
    }

    /// Delivers every send to all messengers (only the inbox owner acts on it), replies included.
    fn route(frames: Vec<String>, all: &[&Arc<Messenger>]) -> Vec<Vec<Event>> {
        let mut events = vec![Vec::new(); all.len()];
        let mut queue = VecDeque::from(frames);
        while let Some(frame) = queue.pop_front() {
            let Ok(ClientFrame::Send { inbox, blob, .. }) = serde_json::from_str(&frame) else { continue };
            let deliver = serde_json::to_string(&ServerFrame::Deliver { inbox, blob }).unwrap();
            for (i, m) in all.iter().enumerate() {
                let out = m.handle(deliver.clone(), NOW).unwrap();
                events[i].extend(out.events);
                queue.extend(out.frames);
            }
        }
        events
    }

    #[test]
    fn bridge_pairs_and_chats_over_json() {
        let (a, b) = (messenger(), messenger());
        let offer = a.start_pairing().unwrap();
        let on_b = b.scan(format!(" {}\n", offer.code), NOW).unwrap(); // the apps pass scans and pastes untrimmed
        let reply = on_b.reply.clone().expect("an offer gets a code to show back");
        route(on_b.output.frames, &[&a, &b]); // B's hello waits on A until A scans B's code
        let on_a = a.scan(reply, NOW).unwrap();
        assert_eq!((on_a.chat, on_a.reply.as_deref()), (offer.chat, None));
        assert_eq!(on_a.emoji, on_b.emoji);
        assert_eq!(on_a.output.events, [Event::Paired { chat: offer.chat }]);
        let events = route(on_a.output.frames, &[&a, &b]);
        assert_eq!(events[1], [Event::Paired { chat: on_b.chat }]);

        let out = a.send_text(offer.chat, "hi".into(), NOW).unwrap();
        assert_eq!(a.pending().unwrap(), 1);
        let events = route(out.frames, &[&a, &b]);
        assert_eq!(events[1], [Event::Message { chat: on_b.chat }]);
        assert_eq!(a.pending().unwrap(), 0, "B's ACK emptied A's outbox");
        assert_eq!(b.open_chat(on_b.chat, NOW).unwrap().messages[0].text, "hi");
        assert_eq!(b.pending().unwrap(), 0, "B's read receipt wakes nobody, so it isn't worth waiting for");
        assert_eq!(b.chats().unwrap()[0].emoji, on_b.emoji);
        b.rename_chat(on_b.chat, "Alice".into()).unwrap();
        assert_eq!(b.chats().unwrap()[0].name.as_deref(), Some("Alice"));

        assert!(matches!(a.handle("nope".into(), NOW), Err(MessengerError::BadFrame)));
        let short_key = Messenger::open(":memory:".into(), vec![1; 31], vec![2; 32]);
        assert!(matches!(short_key, Err(MessengerError::BadKey)));
    }

    #[test]
    fn cancelled_offer_can_be_deleted() {
        let a = messenger();
        let offer = a.start_pairing().unwrap();
        assert_eq!(a.chats().unwrap()[0].emoji, "", "not paired, no emoji yet");
        a.delete_chat(offer.chat).unwrap();
        assert!(a.chats().unwrap().is_empty());
        assert!(matches!(a.scan("not a code".into(), NOW), Err(MessengerError::Core(_))));
        assert!(a.chats().unwrap().is_empty(), "a bad code creates nothing");
    }
}

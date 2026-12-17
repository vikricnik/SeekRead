//! The messenger client without networking: server frames in, frames to send and events out.
//! The iOS and Android apps will drive it through UniFFI; `messenger-cli` drives it over tokio.

mod client;
mod envelope;
mod pairing;
mod pq;
mod schema;
mod store;
#[cfg(test)]
mod tests;

pub use client::Client;
pub use messenger_proto::{ClientFrame, Platform, ServerFrame, WakeTarget};

pub type ChatId = i64;

/// Measured JSON-escaped. Longer texts would exceed the relay's frame limit and be re-sent forever.
pub const MAX_TEXT_BYTES: usize = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database: {0}")]
    Db(#[from] diesel::result::Error),
    #[error("database: {0}")]
    DbOpen(#[from] diesel::ConnectionError),
    #[error("crypto: {0}")]
    Crypto(String),
    #[error("not a valid pairing code")]
    BadQr,
    #[error("no such chat")]
    UnknownChat,
    #[error("chat is not paired yet")]
    NotPaired,
    #[error("message is longer than {MAX_TEXT_BYTES} bytes")]
    TooLong,
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Paired { chat: ChatId },
    Message { chat: ChatId },
    Read { chat: ChatId },
}

/// What a call produced: frames to send to the relay, and events for the UI.
#[derive(Debug, Default)]
pub struct Output {
    pub frames: Vec<ClientFrame>,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageView {
    pub id: String,
    pub outgoing: bool,
    pub text: String,
    pub sent_at: u64,
    pub read_by_peer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatView {
    pub id: ChatId,
    pub paired: bool,
    pub unread: usize,
    /// The nickname set on this phone, if any.
    pub name: Option<String>,
}

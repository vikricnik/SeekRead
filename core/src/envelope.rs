use serde::{Deserialize, Serialize};

/// The plaintext inside every Olm message.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Envelope {
    pub body: Body,
    /// The sender's fresh wake ticket, for the receiver to attach when it writes back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    Hello,
    Text { id: String, text: String, sent_at: u64 },
    Ack { hash: String },
    Read { ids: Vec<String> },
}

impl Body {
    /// Only these may wake the other phone; waking it for an ACK or a read receipt
    /// would show "New message" with nothing behind it.
    pub fn wakes(&self) -> bool {
        matches!(self, Body::Hello | Body::Text { .. })
    }
}

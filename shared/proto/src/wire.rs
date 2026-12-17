//! JSON frames on the client ↔ relay WebSocket. Blobs and nonces are base64.

use serde::{Deserialize, Serialize};

/// The relay closes a connection that sends a larger frame; clients keep every frame under it.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;

/// Relay → client.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    /// Sent once per connection; subscriptions sign this nonce.
    Challenge { nonce: String },
    Deliver { inbox: String, blob: String },
    /// An inbox this connection was waiting for has just subscribed.
    Online { inbox: String },
}

/// Client → relay.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    Subscribe {
        inboxes: Vec<InboxProof>,
    },
    Send {
        inbox: String,
        blob: String,
        /// The recipient's wake ticket; only present when this send may wake them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ticket: Option<String>,
    },
}

/// An inbox public key and its signature over the connection's nonce.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct InboxProof {
    pub key: String,
    pub sig: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_as_tagged_json() {
        let send = ClientFrame::Send { inbox: "i".into(), blob: "b".into(), ticket: None };
        let json = serde_json::to_string(&send).unwrap();
        assert_eq!(json, r#"{"type":"send","inbox":"i","blob":"b"}"#);
        assert_eq!(serde_json::from_str::<ClientFrame>(&json).unwrap(), send);

        let online = ServerFrame::Online { inbox: "i".into() };
        let json = serde_json::to_string(&online).unwrap();
        assert_eq!(json, r#"{"type":"online","inbox":"i"}"#);
        assert_eq!(serde_json::from_str::<ServerFrame>(&json).unwrap(), online);
    }
}

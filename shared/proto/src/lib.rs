//! What clients and the relay share: wire frames, inbox keys and wake tickets.

pub mod inbox;
pub mod ticket;
pub mod wire;

pub use inbox::{InboxKey, inbox_id, verify_proof};
pub use ticket::{
    Platform, TICKET_LIFETIME_SECS, WakeTarget, open_ticket, relay_public_key, seal_ticket,
};
pub use wire::{ClientFrame, InboxProof, MAX_FRAME_BYTES, ServerFrame};

use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_box::aead::{OsRng, rand_core::RngCore};

pub fn b64(bytes: impl AsRef<[u8]>) -> String {
    STANDARD.encode(bytes)
}

pub fn unb64(text: &str) -> Option<Vec<u8>> {
    STANDARD.decode(text).ok()
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

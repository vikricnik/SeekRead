//! The two QR codes and the safety emoji. QR text is base64url of the JSON.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use messenger_proto::{inbox_id, unb64};

use crate::{Error, Result};

/// The code format. Version 2 added `s`, the secret for the post-quantum layer.
pub const VERSION: u8 = 2;

/// A's code: what B needs to start the session and reach A. `s` is a fresh random secret that
/// only ever travels inside the QR code.
#[derive(Serialize, Deserialize)]
pub struct Offer {
    pub v: u8,
    pub identity: String,
    pub otk: String,
    pub inbox: String,
    pub s: String,
}

/// B's code: what A needs to check the hello and reach B. `to` names A's inbox,
/// so A can match it when several pairings are open.
#[derive(Serialize, Deserialize)]
pub struct Answer {
    pub v: u8,
    pub identity: String,
    pub inbox: String,
    pub to: String,
    pub s: String,
}

pub fn encode<T: Serialize>(code: &T) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(code).expect("plain struct serializes"))
}

pub fn decode<T: DeserializeOwned>(text: &str) -> Result<T> {
    let json = URL_SAFE_NO_PAD.decode(text.trim()).map_err(|_| Error::BadQr)?;
    serde_json::from_slice(&json).map_err(|_| Error::BadQr)
}

/// A secret from a QR code: exactly 32 bytes.
pub fn secret_from(b64: &str) -> Result<Vec<u8>> {
    unb64(b64).filter(|s| s.len() == crate::pq::SECRET_BYTES).ok_or(Error::BadQr)
}

/// The inbox id for an inbox public key from a QR code.
pub fn inbox_from(public_b64: &str) -> Result<String> {
    let key = unb64(public_b64).filter(|k| k.len() == 32).ok_or(Error::BadQr)?;
    Ok(inbox_id(&key))
}

const EMOJI: [&str; 64] = [
    "🐶", "🐱", "🦁", "🐴", "🦄", "🐷", "🐘", "🐰", "🐼", "🐓", "🐧", "🐢", "🐟", "🐙", "🦋", "🌷",
    "🌳", "🌵", "🍄", "🌏", "🌙", "☁️", "🔥", "🍌", "🍎", "🍓", "🌽", "🍕", "🎂", "❤️", "😀", "🤖",
    "🎩", "👓", "🔧", "🎅", "👍", "☂️", "⌛", "⏰", "🎁", "💡", "📕", "✏️", "📎", "✂️", "🔒", "🔑",
    "🔨", "☎️", "🏁", "🚂", "🚲", "✈️", "🚀", "🏆", "⚽", "🎸", "🎺", "🔔", "⚓", "🎧", "📁", "📌",
];

/// Both phones show the same four emoji only if each scanned the other's real code.
pub fn safety_emoji(mine: &[u8], theirs: &[u8]) -> [&'static str; 4] {
    let (low, high) = if mine <= theirs { (mine, theirs) } else { (theirs, mine) };
    let hash = Sha256::new().chain_update(low).chain_update(high).finalize();
    [0, 1, 2, 3].map(|i| EMOJI[usize::from(hash[i] % 64)])
}

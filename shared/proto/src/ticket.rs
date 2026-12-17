//! Wake tickets: a push token sealed so only the relay can read it, so the relay saves none.

use crypto_box::{PublicKey, SecretKey, aead::OsRng};
use serde::{Deserialize, Serialize};

use crate::{b64, unb64};

pub const TICKET_LIFETIME_SECS: u64 = 30 * 24 * 60 * 60;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Apns,
    Fcm,
    /// The command-line client: the relay just prints the token.
    Dev,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct WakeTarget {
    pub platform: Platform,
    pub token: String,
}

#[derive(Serialize, Deserialize)]
struct Sealed {
    platform: Platform,
    token: String,
    exp: u64,
}

pub fn relay_public_key(relay_secret_key: &[u8; 32]) -> [u8; 32] {
    SecretKey::from_bytes(*relay_secret_key).public_key().to_bytes()
}

pub fn seal_ticket(relay_public_key: &[u8; 32], target: &WakeTarget, expires_at: u64) -> String {
    let sealed = Sealed { platform: target.platform, token: target.token.clone(), exp: expires_at };
    let plain = serde_json::to_vec(&sealed).expect("plain struct serializes");
    let ticket = PublicKey::from_bytes(*relay_public_key).seal(&mut OsRng, &plain);
    b64(ticket.expect("sealing to a valid key cannot fail"))
}

/// The wake target, unless the ticket is forged, garbled or expired.
pub fn open_ticket(relay_secret_key: &[u8; 32], ticket: &str, now: u64) -> Option<WakeTarget> {
    let plain = SecretKey::from_bytes(*relay_secret_key).unseal(&unb64(ticket)?).ok()?;
    let sealed: Sealed = serde_json::from_slice(&plain).ok()?;
    (sealed.exp > now).then_some(WakeTarget { platform: sealed.platform, token: sealed.token })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: [u8; 32] = [7; 32];
    const NOW: u64 = 1_800_000_000;

    fn target() -> WakeTarget {
        WakeTarget { platform: Platform::Apns, token: "device-token".into() }
    }

    #[test]
    fn ticket_opens_with_relay_key() {
        let ticket = seal_ticket(&relay_public_key(&SECRET), &target(), NOW + 60);
        assert_eq!(open_ticket(&SECRET, &ticket, NOW), Some(target()));
        assert_eq!(open_ticket(&[8; 32], &ticket, NOW), None);
    }

    #[test]
    fn expired_ticket_is_rejected() {
        let ticket = seal_ticket(&relay_public_key(&SECRET), &target(), NOW - 1);
        assert_eq!(open_ticket(&SECRET, &ticket, NOW), None);
    }

    #[test]
    fn garbage_ticket_is_rejected() {
        assert_eq!(open_ticket(&SECRET, "not base64!", NOW), None);
        assert_eq!(open_ticket(&SECRET, &b64([0u8; 80]), NOW), None);
    }
}

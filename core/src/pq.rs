//! The post-quantum layer around every Olm message. Each QR code carries 32 random bytes; both
//! phones derive a key from the two that never crossed the network, so recorded relay traffic stays
//! sealed even for someone who can later break X25519. Every message gets its own key from a one-way
//! hash chain (one chain per direction), and each step is deleted once used.

use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit, Nonce, aead::Aead};
use hkdf::Hkdf;
use sha2::Sha256;

pub const SECRET_BYTES: usize = 32;
/// How far ahead of the expected message one may be. Keys for the messages in between are kept,
/// for when they arrive late (a re-send overtaken by a newer message).
pub const MAX_SKIP: u32 = 1000;

/// One direction's position: the counter of its next message, and that message's chain key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chain {
    pub counter: u32,
    key: [u8; 32],
}

impl Chain {
    /// Both directions' starts, from the two QR secrets: `(offer side sends, answer side sends)`.
    /// The phone that showed the first code sends on the first and receives on the second.
    pub fn pair(offer_secret: &[u8], answer_secret: &[u8], offer_identity: &str, answer_identity: &str) -> (Chain, Chain) {
        let mut root = [0u8; 32];
        Hkdf::<Sha256>::new(Some(b"messenger pq v1"), &[offer_secret, answer_secret].concat())
            .expand(&[offer_identity.as_bytes(), answer_identity.as_bytes()].concat(), &mut root)
            .expect("32 bytes is a valid HKDF length");
        (Chain { counter: 0, key: derive(&root, b"offer") }, Chain { counter: 0, key: derive(&root, b"answer") })
    }

    /// This position's message key, and the next position. Nothing leads back from either.
    fn step(self) -> ([u8; 32], Chain) {
        (derive(&self.key, &[1]), Chain { counter: self.counter + 1, key: derive(&self.key, &[2]) })
    }

    pub fn to_bytes(self) -> Vec<u8> {
        [&self.counter.to_be_bytes()[..], &self.key].concat()
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Chain> {
        let (counter, key) = bytes.split_first_chunk::<4>()?;
        Some(Chain { counter: u32::from_be_bytes(*counter), key: key.try_into().ok()? })
    }
}

/// HKDF-Expand, with `key` as the pseudorandom key.
fn derive(key: &[u8; 32], label: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::from_prk(key)
        .expect("a 32-byte key is long enough")
        .expand(label, &mut out)
        .expect("32 bytes is a valid HKDF length");
    out
}

fn cipher(key: &[u8; 32]) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(&Key::from(*key))
}

/// `counter ‖ ChaCha20-Poly1305(inner)` with the send chain's next key. Each key seals exactly one
/// message (a re-send is the stored blob, never sealed again), so the nonce can be zero.
pub fn seal(send: Chain, inner: &[u8]) -> (Vec<u8>, Chain) {
    let (key, next) = send.step();
    let sealed = cipher(&key).encrypt(&Nonce::default(), inner).expect("sealing into a Vec cannot fail");
    ([&send.counter.to_be_bytes()[..], &sealed].concat(), next)
}

/// The counter a sealed blob carries, to look up a key kept for it.
pub fn counter(blob: &[u8]) -> Option<u32> {
    blob.first_chunk::<4>().map(|counter| u32::from_be_bytes(*counter))
}

/// What opening a blob changes. Saved only once the Olm message inside has opened too.
pub struct Opened {
    pub inner: Vec<u8>,
    /// The receive chain after this message; unchanged when a kept key opened it.
    pub recv: Chain,
    /// Keys of messages skipped on the way, to keep until they arrive.
    pub skipped: Vec<(u32, [u8; 32])>,
}

/// Opens a blob with the receive chain, or with `kept`, the key saved for its counter when a later
/// message arrived first. `None` for a forgery, a replay, or a counter too far ahead.
pub fn open(recv: Chain, blob: &[u8], kept: Option<[u8; 32]>) -> Option<Opened> {
    let counter = counter(blob)?;
    let sealed = &blob[4..];
    if let Some(key) = kept {
        let inner = cipher(&key).decrypt(&Nonce::default(), sealed).ok()?;
        return Some(Opened { inner, recv, skipped: Vec::new() });
    }
    if counter < recv.counter || counter - recv.counter > MAX_SKIP {
        return None;
    }
    let (mut chain, mut skipped) = (recv, Vec::new());
    while chain.counter < counter {
        let (key, next) = chain.step();
        skipped.push((chain.counter, key));
        chain = next;
    }
    let (key, next) = chain.step();
    let inner = cipher(&key).decrypt(&Nonce::default(), sealed).ok()?;
    Some(Opened { inner, recv: next, skipped })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chains() -> (Chain, Chain) {
        Chain::pair(&[1; 32], &[2; 32], "offer identity", "answer identity")
    }

    #[test]
    fn opens_in_order_and_late_once() {
        let (offer, _) = chains();
        let (one, send) = seal(offer, b"one");
        let (_two, send) = seal(send, b"two");
        let (three, _) = seal(send, b"three");
        // The receiver starts where the sender started; the third message arrives first.
        let late = open(offer, &three, None).unwrap();
        assert_eq!(late.inner, b"three");
        assert_eq!(late.skipped.iter().map(|(c, _)| *c).collect::<Vec<_>>(), [0, 1]);
        let kept = late.skipped.iter().find(|(c, _)| *c == 0).map(|(_, key)| *key);
        assert_eq!(open(late.recv, &one, kept).unwrap().inner, b"one");
        assert!(open(late.recv, &three, None).is_none(), "a replay doesn't open");
        assert!(open(late.recv, &one, None).is_none(), "nor does a late one without its kept key");
    }

    #[test]
    fn another_secret_or_a_flipped_bit_does_not_open() {
        let (offer, answer) = chains();
        let (blob, _) = seal(offer, b"hi");
        let (other, _) = Chain::pair(&[1; 32], &[3; 32], "offer identity", "answer identity");
        assert!(open(other, &blob, None).is_none(), "one different secret");
        assert!(open(answer, &blob, None).is_none(), "the other direction's chain");
        let mut flipped = blob.clone();
        *flipped.last_mut().unwrap() ^= 1;
        assert!(open(offer, &flipped, None).is_none());
        let (far, _) = (0..=MAX_SKIP + 1).fold((Vec::new(), offer), |(_, send), _| seal(send, b"x"));
        assert!(open(offer, &far, None).is_none(), "too far ahead");
    }

    #[test]
    fn a_chain_survives_storage() {
        let (offer, _) = chains();
        let (_, next) = seal(offer, b"hi");
        assert_eq!(Chain::from_bytes(&next.to_bytes()), Some(next));
        assert_eq!(next.counter, 1);
    }
}

//! Each chat has its own inbox. The relay only ever learns the inbox's public key.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::{InboxProof, b64, random_bytes, unb64};

pub struct InboxKey(SigningKey);

impl InboxKey {
    pub fn generate() -> Self {
        Self::from_bytes(&random_bytes())
    }

    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(bytes))
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn public_b64(&self) -> String {
        b64(self.0.verifying_key().as_bytes())
    }

    pub fn id(&self) -> String {
        inbox_id(self.0.verifying_key().as_bytes())
    }

    pub fn prove(&self, nonce: &[u8]) -> InboxProof {
        InboxProof { key: self.public_b64(), sig: b64(self.0.sign(nonce).to_bytes()) }
    }
}

pub fn inbox_id(public_key: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(public_key))
}

/// The inbox id, if `proof` signs `nonce` with the key it names.
pub fn verify_proof(proof: &InboxProof, nonce: &[u8]) -> Option<String> {
    let key: [u8; 32] = unb64(&proof.key)?.try_into().ok()?;
    let sig: [u8; 64] = unb64(&proof.sig)?.try_into().ok()?;
    VerifyingKey::from_bytes(&key).ok()?.verify_strict(nonce, &Signature::from_bytes(&sig)).ok()?;
    Some(inbox_id(&key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_verifies_only_for_its_nonce() {
        let key = InboxKey::generate();
        assert_eq!(verify_proof(&key.prove(b"n1"), b"n1"), Some(key.id()));
        assert_eq!(verify_proof(&key.prove(b"n1"), b"n2"), None);
        assert_eq!(InboxKey::from_bytes(&key.to_bytes()).id(), key.id());
    }

    #[test]
    fn proof_naming_another_key_fails() {
        let (mine, theirs) = (InboxKey::generate(), InboxKey::generate());
        let forged = InboxProof { key: theirs.public_b64(), sig: mine.prove(b"n").sig };
        assert_eq!(verify_proof(&forged, b"n"), None);
    }
}

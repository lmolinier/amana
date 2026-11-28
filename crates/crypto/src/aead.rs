use std::fmt;

use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    Key, XChaCha20Poly1305, XNonce,
};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::{random_bytes, CryptoError};

const NONCE_LEN: usize = 24;

/// 256-bit symmetric key. Wiped from memory on drop.
#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct SymmetricKey([u8; 32]);

impl SymmetricKey {
    pub fn generate() -> Self {
        Self(random_bytes())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl PartialEq for SymmetricKey {
    fn eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

impl Eq for SymmetricKey {}

impl fmt::Debug for SymmetricKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SymmetricKey(<redacted>)")
    }
}

/// Encrypts `plaintext`. Output: `nonce (24 bytes) || ciphertext || tag`.
///
/// `aad` is authenticated but not encrypted: it binds the message to its context
/// (object type, space, epoch...). The same `aad` is required for decryption.
pub fn seal(key: &SymmetricKey, plaintext: &[u8], aad: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key.as_bytes()));
    let nonce_bytes: [u8; NONCE_LEN] = random_bytes();
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("XChaCha20-Poly1305 encryption does not fail for in-memory inputs");
    let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    out
}

/// Decrypts the output of [`seal`].
pub fn open(key: &SymmetricKey, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < NONCE_LEN {
        return Err(CryptoError::Decrypt);
    }
    let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key.as_bytes()));
    cipher
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| CryptoError::Decrypt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let key = SymmetricKey::generate();
        let sealed = seal(&key, b"secret", b"ctx");
        assert_eq!(open(&key, &sealed, b"ctx").unwrap(), b"secret");
    }

    #[test]
    fn two_seals_of_same_input_differ() {
        let key = SymmetricKey::generate();
        assert_ne!(seal(&key, b"x", b""), seal(&key, b"x", b""));
    }

    #[test]
    fn wrong_key_is_rejected() {
        let sealed = seal(&SymmetricKey::generate(), b"secret", b"");
        assert_eq!(
            open(&SymmetricKey::generate(), &sealed, b""),
            Err(CryptoError::Decrypt)
        );
    }

    #[test]
    fn wrong_context_is_rejected() {
        let key = SymmetricKey::generate();
        let sealed = seal(&key, b"secret", b"a");
        assert_eq!(open(&key, &sealed, b"b"), Err(CryptoError::Decrypt));
    }

    #[test]
    fn tampering_is_detected() {
        let key = SymmetricKey::generate();
        let mut sealed = seal(&key, b"secret", b"");
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert_eq!(open(&key, &sealed, b""), Err(CryptoError::Decrypt));
    }

    #[test]
    fn truncated_input_is_rejected() {
        let key = SymmetricKey::generate();
        assert_eq!(open(&key, &[0u8; 10], b""), Err(CryptoError::Decrypt));
    }

    #[test]
    fn debug_does_not_leak_key() {
        let key = SymmetricKey::from_bytes([7; 32]);
        assert!(!format!("{key:?}").contains('7'));
    }
}

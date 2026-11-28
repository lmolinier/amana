//! Primitives cryptographiques d'Amana.
//!
//! Ce crate n'invente aucune primitive: il assemble des bibliothèques établies
//! derrière une API étroite et typée.
//!
//! | Besoin                    | Choix                                   |
//! |---------------------------|-----------------------------------------|
//! | Hash / identifiants       | BLAKE3                                  |
//! | Chiffrement symétrique    | XChaCha20-Poly1305 (nonce aléatoire)    |
//! | Signatures                | Ed25519 (`verify_strict`)               |
//! | Enveloppe de clé          | HPKE (RFC 9180), X25519 + HKDF + ChaCha |
//! | Dérivation de sous-clés   | HKDF-SHA256                             |
//!
//! Aucune entrée-sortie ici, hors la lecture du générateur aléatoire du système.

pub mod aead;
pub mod error;
pub mod hash;
pub mod kdf;
pub mod seal;
pub mod sign;

pub use aead::SymmetricKey;
pub use error::CryptoError;
pub use hash::{Hash, Hasher};
pub use seal::{ExchangePublic, ExchangeSecret};
pub use sign::{Signature, SigningKey, VerifyingKey};

/// Octets aléatoires issus du générateur du système d'exploitation.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    use chacha20poly1305::aead::{rand_core::RngCore, OsRng};
    let mut out = [0u8; N];
    OsRng.fill_bytes(&mut out);
    out
}

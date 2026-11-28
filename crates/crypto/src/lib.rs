//! Amana cryptographic primitives.
//!
//! This crate invents no primitives: it assembles established libraries
//! behind a narrow, typed API.
//!
//! | Need                      | Choice                                  |
//! |---------------------------|-----------------------------------------|
//! | Hash / identifiers        | BLAKE3                                  |
//! | Symmetric encryption     | XChaCha20-Poly1305 (random nonce)       |
//! | Signatures                | Ed25519 (`verify_strict`)               |
//! | Key envelope              | HPKE (RFC 9180), X25519 + HKDF + ChaCha |
//! | Subkey derivation         | HKDF-SHA256                             |
//!
//! No I/O here, apart from reading the system random number generator.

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

/// Random bytes from the operating system's generator.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    use chacha20poly1305::aead::{rand_core::RngCore, OsRng};
    let mut out = [0u8; N];
    OsRng.fill_bytes(&mut out);
    out
}

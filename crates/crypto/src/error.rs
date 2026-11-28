/// Cryptographic errors. Deliberately terse: do not help an attacker.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    /// Decryption refused: wrong key, tampered data or different context.
    #[error("decryption failed")]
    Decrypt,
    /// Invalid signature.
    #[error("invalid signature")]
    InvalidSignature,
    /// Malformed key or data.
    #[error("invalid format: {0}")]
    InvalidFormat(&'static str),
    /// Key envelope failure.
    #[error("invalid key envelope")]
    Seal,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("invalid recovery phrase")]
    InvalidMnemonic,
    #[error("invalid signature")]
    InvalidSignature,
    #[error("certificate expired")]
    Expired,
    #[error("invalid device name (1 to 64 characters)")]
    InvalidDeviceName,
    #[error("serialization failed")]
    Encoding,
}

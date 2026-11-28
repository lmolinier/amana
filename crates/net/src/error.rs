use crate::{wire::ErrorKind, AuthError};

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The peer answered with an error.
    #[error("rejected by the peer ({kind:?}): {message}")]
    Remote { kind: ErrorKind, message: String },
    #[error("peer not authorized: {0}")]
    Auth(#[from] AuthError),
    #[error("message too large")]
    TooLarge,
    #[error("timeout")]
    Timeout,
    #[error("the peer returned bytes that do not match the requested identifier")]
    HashMismatch,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl NetError {
    /// Did the peer refuse us for lack of rights?
    pub fn is_not_authorized(&self) -> bool {
        matches!(
            self,
            NetError::Auth(_)
                | NetError::Remote {
                    kind: ErrorKind::NotAuthorized,
                    ..
                }
        )
    }
}

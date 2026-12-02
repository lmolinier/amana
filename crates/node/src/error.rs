use amana_community::CommunityError;
use amana_identity::IdentityError;
use amana_library::LibraryError;

#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    #[error("wrong passphrase, or corrupted vault")]
    WrongPassphrase,
    #[error("this directory already contains a node")]
    AlreadyInitialized,
    #[error("no node in this directory (run `amana init`)")]
    NotInitialized,
    #[error("the node is already in use by another process")]
    Locked,
    #[error("unknown space: {0}")]
    NoSuchSpace(String),
    #[error("a space with this name already exists: {0}")]
    SpaceExists(String),
    #[error("unknown community: {0}")]
    NoSuchCommunity(String),
    #[error("a community with this name already exists: {0}")]
    CommunityExists(String),
    #[error("unknown account: {0}")]
    NoSuchAccount(String),
    #[error("the account {0} is locked: its owner must unlock it (`amana remote unlock`)")]
    AccountLocked(String),
    #[error("not authorized")]
    NotAuthorized,
    #[error("storage quota exceeded ({used} bytes used out of {quota})")]
    QuotaExceeded { used: u64, quota: u64 },
    #[error("invalid value: {0}")]
    Invalid(String),
    #[error("corrupted local data: {0}")]
    Corrupted(String),
    #[error("network: {0}")]
    Network(String),
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error(transparent)]
    Community(#[from] CommunityError),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl NodeError {
    /// Stable code for clients (CLI, web interface).
    pub fn code(&self) -> &'static str {
        match self {
            NodeError::WrongPassphrase => "wrong_passphrase",
            NodeError::AlreadyInitialized
            | NodeError::SpaceExists(_)
            | NodeError::CommunityExists(_) => "exists",
            NodeError::NotInitialized => "not_initialized",
            NodeError::Locked => "locked",
            NodeError::NoSuchSpace(_)
            | NodeError::NoSuchCommunity(_)
            | NodeError::NoSuchAccount(_) => "not_found",
            NodeError::AccountLocked(_) => "account_locked",
            NodeError::NotAuthorized => "forbidden",
            NodeError::Invalid(_) => "invalid",
            NodeError::QuotaExceeded { .. } => "quota",
            NodeError::Network(_) => "network",
            NodeError::Library(LibraryError::NotFound(_)) => "not_found",
            NodeError::Library(LibraryError::InvalidPath(_)) => "invalid",
            NodeError::Library(LibraryError::NotOwner) => "forbidden",
            NodeError::Library(LibraryError::AlreadyExists(_)) => "exists",
            NodeError::Library(
                LibraryError::MoveIntoItself(_) | LibraryError::NotADirectory(_),
            ) => "invalid",
            NodeError::Library(LibraryError::Conflict) => "conflict",
            _ => "internal",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The codes are a contract with clients: they are frozen, and every error has a message.
    #[test]
    fn error_codes_are_stable_and_every_error_is_explained() {
        let cases: Vec<(NodeError, &str)> = vec![
            (NodeError::WrongPassphrase, "wrong_passphrase"),
            (NodeError::AlreadyInitialized, "exists"),
            (NodeError::SpaceExists("a".into()), "exists"),
            (NodeError::CommunityExists("a".into()), "exists"),
            (NodeError::NotInitialized, "not_initialized"),
            (NodeError::Locked, "locked"),
            (NodeError::NoSuchSpace("a".into()), "not_found"),
            (NodeError::NoSuchCommunity("a".into()), "not_found"),
            (NodeError::Invalid("x".into()), "invalid"),
            (NodeError::NoSuchAccount("a".into()), "not_found"),
            (NodeError::AccountLocked("a".into()), "account_locked"),
            (NodeError::NotAuthorized, "forbidden"),
            (NodeError::QuotaExceeded { used: 2, quota: 1 }, "quota"),
            (NodeError::Network("x".into()), "network"),
            (NodeError::Corrupted("x".into()), "internal"),
            (NodeError::Library(LibraryError::NotOwner), "forbidden"),
            (
                NodeError::Library(LibraryError::AlreadyExists("x".into())),
                "exists",
            ),
            (
                NodeError::Library(LibraryError::MoveIntoItself("x".into())),
                "invalid",
            ),
            (NodeError::Library(LibraryError::Conflict), "conflict"),
            (
                NodeError::Library(LibraryError::InvalidPath("x".into())),
                "invalid",
            ),
            (NodeError::Io(std::io::Error::other("disk")), "internal"),
        ];
        for (error, code) in cases {
            assert_eq!(error.code(), code, "{error}");
            assert!(!error.to_string().is_empty());
        }
    }
}

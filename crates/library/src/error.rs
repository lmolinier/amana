use amana_crypto::CryptoError;
use amana_storage::StorageError;

use crate::{head::HeadStoreError, Epoch};

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("invalid path: {0}")]
    InvalidPath(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("not a file: {0}")]
    NotAFile(String),
    #[error("not a directory: {0}")]
    NotADirectory(String),
    #[error("a directory already exists at this location: {0}")]
    IsADirectory(String),
    #[error("already exists: {0}")]
    AlreadyExists(String),
    #[error("a folder cannot be moved into itself: {0}")]
    MoveIntoItself(String),
    #[error("only the space owner can write")]
    NotOwner,
    #[error("key for epoch {0:?} missing: this data is not accessible to you")]
    MissingKey(Epoch),
    #[error("this document belongs to another space")]
    WrongSpace,
    #[error("this grant is not meant for you")]
    GrantNotForYou,
    #[error("invalid grant")]
    InvalidGrant,
    #[error("unknown reader")]
    UnknownReader,
    #[error("invalid head")]
    InvalidHead,
    #[error("conflict: the space changed in the meantime, try again")]
    Conflict,
    #[error("corrupted data: {0}")]
    Corrupted(String),
    #[error("invalid chunking parameters")]
    InvalidChunking,
    #[error("serialization failed")]
    Encoding,
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    HeadStore(HeadStoreError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<HeadStoreError> for LibraryError {
    fn from(e: HeadStoreError) -> Self {
        match e {
            HeadStoreError::Conflict => LibraryError::Conflict,
            other => LibraryError::HeadStore(other),
        }
    }
}

impl From<amana_shared_kernel::canonical::CanonicalError> for LibraryError {
    fn from(_: amana_shared_kernel::canonical::CanonicalError) -> Self {
        LibraryError::Encoding
    }
}

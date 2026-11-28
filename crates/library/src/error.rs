use amana_crypto::CryptoError;
use amana_storage::StorageError;

use crate::{head::HeadStoreError, Epoch};

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("chemin invalide: {0}")]
    InvalidPath(String),
    #[error("introuvable: {0}")]
    NotFound(String),
    #[error("ce n'est pas un fichier: {0}")]
    NotAFile(String),
    #[error("ce n'est pas un dossier: {0}")]
    NotADirectory(String),
    #[error("un dossier existe déjà à cet emplacement: {0}")]
    IsADirectory(String),
    #[error("seul le propriétaire de l'espace peut écrire")]
    NotOwner,
    #[error("clé de l'époque {0:?} absente: ces données ne vous sont pas accessibles")]
    MissingKey(Epoch),
    #[error("ce document concerne un autre espace")]
    WrongSpace,
    #[error("ce partage ne vous est pas destiné")]
    GrantNotForYou,
    #[error("partage invalide")]
    InvalidGrant,
    #[error("lecteur inconnu")]
    UnknownReader,
    #[error("head invalide")]
    InvalidHead,
    #[error("conflit: l'espace a changé entre-temps, réessayez")]
    Conflict,
    #[error("données corrompues: {0}")]
    Corrupted(String),
    #[error("paramètres de découpage invalides")]
    InvalidChunking,
    #[error("sérialisation impossible")]
    Encoding,
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    HeadStore(HeadStoreError),
    #[error("erreur d'entrée-sortie: {0}")]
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

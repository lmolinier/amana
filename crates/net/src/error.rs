use crate::{wire::ErrorKind, AuthError};

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("connexion impossible: {0}")]
    Connect(String),
    #[error("erreur de protocole: {0}")]
    Protocol(String),
    /// Le pair a répondu par une erreur.
    #[error("refusé par le pair ({kind:?}): {message}")]
    Remote { kind: ErrorKind, message: String },
    #[error("pair non autorisé: {0}")]
    Auth(#[from] AuthError),
    #[error("message trop volumineux")]
    TooLarge,
    #[error("délai dépassé")]
    Timeout,
    #[error("le pair a renvoyé des octets qui ne correspondent pas à l'identifiant demandé")]
    HashMismatch,
    #[error("erreur d'entrée-sortie: {0}")]
    Io(#[from] std::io::Error),
}

impl NetError {
    /// Le pair nous a-t-il refusé faute de droits ?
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

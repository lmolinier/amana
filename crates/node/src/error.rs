use amana_community::CommunityError;
use amana_identity::IdentityError;
use amana_library::LibraryError;

#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    #[error("phrase secrète incorrecte, ou coffre corrompu")]
    WrongPassphrase,
    #[error("ce répertoire contient déjà un nœud")]
    AlreadyInitialized,
    #[error("aucun nœud dans ce répertoire (lancez `amana init`)")]
    NotInitialized,
    #[error("le nœud est déjà utilisé par un autre processus")]
    Locked,
    #[error("espace inconnu: {0}")]
    NoSuchSpace(String),
    #[error("un espace porte déjà ce nom: {0}")]
    SpaceExists(String),
    #[error("communauté inconnue: {0}")]
    NoSuchCommunity(String),
    #[error("une communauté porte déjà ce nom: {0}")]
    CommunityExists(String),
    #[error("valeur invalide: {0}")]
    Invalid(String),
    #[error("données locales corrompues: {0}")]
    Corrupted(String),
    #[error("réseau: {0}")]
    Network(String),
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error(transparent)]
    Community(#[from] CommunityError),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error("erreur d'entrée-sortie: {0}")]
    Io(#[from] std::io::Error),
}

impl NodeError {
    /// Code stable pour les clients (CLI, interface web).
    pub fn code(&self) -> &'static str {
        match self {
            NodeError::WrongPassphrase => "wrong_passphrase",
            NodeError::AlreadyInitialized
            | NodeError::SpaceExists(_)
            | NodeError::CommunityExists(_) => "exists",
            NodeError::NotInitialized => "not_initialized",
            NodeError::Locked => "locked",
            NodeError::NoSuchSpace(_) | NodeError::NoSuchCommunity(_) => "not_found",
            NodeError::Invalid(_) => "invalid",
            NodeError::Network(_) => "network",
            NodeError::Library(LibraryError::NotFound(_)) => "not_found",
            NodeError::Library(LibraryError::InvalidPath(_)) => "invalid",
            NodeError::Library(LibraryError::NotOwner) => "forbidden",
            NodeError::Library(LibraryError::Conflict) => "conflict",
            _ => "internal",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Les codes sont un contrat avec les clients: on les fige, et chaque erreur a un message.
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
            (NodeError::Network("x".into()), "network"),
            (NodeError::Corrupted("x".into()), "internal"),
            (NodeError::Library(LibraryError::NotOwner), "forbidden"),
            (NodeError::Library(LibraryError::Conflict), "conflict"),
            (
                NodeError::Library(LibraryError::InvalidPath("x".into())),
                "invalid",
            ),
            (NodeError::Io(std::io::Error::other("disque")), "internal"),
        ];
        for (error, code) in cases {
            assert_eq!(error.code(), code, "{error}");
            assert!(!error.to_string().is_empty());
        }
    }
}

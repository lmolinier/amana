/// Erreurs cryptographiques. Volontairement peu détaillées: ne pas aider un attaquant.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    /// Déchiffrement refusé: mauvaise clé, données altérées ou contexte différent.
    #[error("déchiffrement impossible")]
    Decrypt,
    /// Signature invalide.
    #[error("signature invalide")]
    InvalidSignature,
    /// Clé ou donnée de forme incorrecte.
    #[error("format invalide: {0}")]
    InvalidFormat(&'static str),
    /// Échec de l'enveloppe de clé.
    #[error("enveloppe de clé invalide")]
    Seal,
}

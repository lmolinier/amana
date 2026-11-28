#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("phrase de récupération invalide")]
    InvalidMnemonic,
    #[error("signature invalide")]
    InvalidSignature,
    #[error("certificat expiré")]
    Expired,
    #[error("nom d'appareil invalide (1 à 64 caractères)")]
    InvalidDeviceName,
    #[error("sérialisation impossible")]
    Encoding,
}

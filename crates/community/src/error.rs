#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommunityError {
    #[error("nom de communauté invalide (1 à 64 caractères)")]
    InvalidName,
    #[error("action réservée aux administrateurs")]
    NotAdmin,
    #[error("action réservée au fondateur")]
    NotFounder,
    #[error("signature invalide")]
    InvalidSignature,
    #[error("ce document concerne une autre communauté")]
    WrongCommunity,
    #[error("l'émetteur n'a pas l'autorité nécessaire")]
    IssuerNotAuthorized,
    #[error("invitation inconnue ou déjà utilisée")]
    UnknownInvitation,
    #[error("invitation expirée")]
    InvitationExpired,
    #[error("preuve de connaissance du jeton invalide")]
    InvalidInvitationProof,
    #[error("seul l'administrateur qui a invité peut admettre ce demandeur")]
    NotTheInviter,
    #[error("ce certificat ne vous est pas destiné")]
    CertificateNotForYou,
    #[error("déjà membre")]
    AlreadyMember,
    #[error("membre révoqué")]
    MemberRevoked,
    #[error("membre inconnu")]
    UnknownMember,
    #[error("le fondateur ne peut pas être retiré")]
    CannotRevokeFounder,
    #[error("certificat expiré")]
    Expired,
    #[error("identité de communauté incohérente avec son origine")]
    InvalidRoot,
    #[error("sérialisation impossible")]
    Encoding,
}

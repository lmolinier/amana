#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommunityError {
    #[error("invalid community name (1 to 64 characters)")]
    InvalidName,
    #[error("action restricted to admins")]
    NotAdmin,
    #[error("action restricted to the founder")]
    NotFounder,
    #[error("invalid signature")]
    InvalidSignature,
    #[error("this document belongs to another community")]
    WrongCommunity,
    #[error("the issuer does not have the required authority")]
    IssuerNotAuthorized,
    #[error("unknown or already used invitation")]
    UnknownInvitation,
    #[error("invitation expired")]
    InvitationExpired,
    #[error("invalid proof of knowledge of the token")]
    InvalidInvitationProof,
    #[error("only the admin who invited can admit this applicant")]
    NotTheInviter,
    #[error("this certificate is not addressed to you")]
    CertificateNotForYou,
    #[error("already a member")]
    AlreadyMember,
    #[error("member revoked")]
    MemberRevoked,
    #[error("unknown member")]
    UnknownMember,
    #[error("the founder cannot be removed")]
    CannotRevokeFounder,
    #[error("the founder is always an administrator")]
    CannotDemoteFounder,
    #[error("this member is not an administrator")]
    NotAnAdmin,
    #[error("certificate expired")]
    Expired,
    #[error("community identity inconsistent with its origin")]
    InvalidRoot,
    #[error("serialization failed")]
    Encoding,
}

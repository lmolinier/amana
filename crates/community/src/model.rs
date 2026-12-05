use std::fmt;

use amana_crypto::{random_bytes, Hash, Signature};
use amana_identity::{MemberId, MemberIdentity, MemberPublic};
use amana_shared_kernel::{canonical, Timestamp};
use serde::{Deserialize, Serialize};

use crate::CommunityError;

pub(crate) const CTX_MEMBERSHIP: &str = "amana/v1/membership-cert";
pub(crate) const CTX_REVOCATION: &str = "amana/v1/membership-revocation";
pub(crate) const CTX_DEMOTION: &str = "amana/v1/admin-demotion";
pub(crate) const CTX_JOIN: &str = "amana/v1/join-request";
const MAX_NAME_LEN: usize = 64;

/// A community's identifier, computed from its [`CommunityRoot`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CommunityId(Hash);

impl CommunityId {
    pub const fn as_hash(&self) -> &Hash {
        &self.0
    }
}

impl fmt::Debug for CommunityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CommunityId({})", self.0.short())
    }
}

impl fmt::Display for CommunityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// Origin of a community. This is the root of trust.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommunityRoot {
    pub founder: MemberId,
    pub name: String,
    pub nonce: [u8; 16],
}

impl CommunityRoot {
    pub(crate) fn new(founder: MemberId, name: &str) -> Result<Self, CommunityError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_LEN {
            return Err(CommunityError::InvalidName);
        }
        Ok(Self {
            founder,
            name: name.to_string(),
            nonce: random_bytes(),
        })
    }

    pub fn id(&self) -> CommunityId {
        CommunityId(Hash::of_parts(&[
            b"amana/v1/community",
            self.founder.verifying_key().as_bytes(),
            self.name.as_bytes(),
            &self.nonce,
        ]))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Role {
    Member,
    Admin,
}

/// Signed content of a membership certificate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembershipBody {
    pub community: CommunityId,
    pub member: MemberId,
    pub role: Role,
    pub issued_at: Timestamp,
    pub expires_at: Option<Timestamp>,
    pub issuer: MemberId,
}

/// "This admin attests that this member belongs to the community."
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembershipCert {
    pub body: MembershipBody,
    pub signature: Signature,
}

impl MembershipCert {
    pub(crate) fn issue(
        issuer: &MemberIdentity,
        community: CommunityId,
        member: MemberId,
        role: Role,
        now: Timestamp,
        ttl_secs: Option<u64>,
    ) -> Result<Self, CommunityError> {
        let body = MembershipBody {
            community,
            member,
            role,
            issued_at: now,
            expires_at: ttl_secs.map(|t| now.plus_secs(t)),
            issuer: issuer.id(),
        };
        let bytes = canonical::encode(&body).map_err(|_| CommunityError::Encoding)?;
        let signature = issuer.sign(CTX_MEMBERSHIP, &bytes);
        Ok(Self { body, signature })
    }

    /// Verifies only the issuer's signature (not their authority).
    pub fn verify_signature(&self) -> Result<(), CommunityError> {
        let bytes = canonical::encode(&self.body).map_err(|_| CommunityError::Encoding)?;
        self.body
            .issuer
            .verify(CTX_MEMBERSHIP, &bytes, &self.signature)
            .map_err(|_| CommunityError::InvalidSignature)
    }

    pub fn is_expired(&self, now: Timestamp) -> bool {
        self.body.expires_at.is_some_and(|exp| now >= exp)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevocationBody {
    pub community: CommunityId,
    pub member: MemberId,
    pub revoked_at: Timestamp,
    pub issuer: MemberId,
}

/// Permanent removal of a member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revocation {
    pub body: RevocationBody,
    pub signature: Signature,
}

impl Revocation {
    pub(crate) fn issue(
        issuer: &MemberIdentity,
        community: CommunityId,
        member: MemberId,
        now: Timestamp,
    ) -> Result<Self, CommunityError> {
        let body = RevocationBody {
            community,
            member,
            revoked_at: now,
            issuer: issuer.id(),
        };
        let bytes = canonical::encode(&body).map_err(|_| CommunityError::Encoding)?;
        let signature = issuer.sign(CTX_REVOCATION, &bytes);
        Ok(Self { body, signature })
    }

    pub fn verify_signature(&self) -> Result<(), CommunityError> {
        let bytes = canonical::encode(&self.body).map_err(|_| CommunityError::Encoding)?;
        self.body
            .issuer
            .verify(CTX_REVOCATION, &bytes, &self.signature)
            .map_err(|_| CommunityError::InvalidSignature)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemotionBody {
    pub community: CommunityId,
    pub member: MemberId,
    pub demoted_at: Timestamp,
    pub issuer: MemberId,
}

/// An administrator becomes an ordinary member again (signed by the founder). Unlike a
/// revocation the member stays in the community; like a revocation it takes effect from its date:
/// what the administrator did before stays valid.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Demotion {
    pub body: DemotionBody,
    pub signature: Signature,
}

impl Demotion {
    pub(crate) fn issue(
        issuer: &MemberIdentity,
        community: CommunityId,
        member: MemberId,
        now: Timestamp,
    ) -> Result<Self, CommunityError> {
        let body = DemotionBody {
            community,
            member,
            demoted_at: now,
            issuer: issuer.id(),
        };
        let bytes = canonical::encode(&body).map_err(|_| CommunityError::Encoding)?;
        let signature = issuer.sign(CTX_DEMOTION, &bytes);
        Ok(Self { body, signature })
    }

    pub fn verify_signature(&self) -> Result<(), CommunityError> {
        let bytes = canonical::encode(&self.body).map_err(|_| CommunityError::Encoding)?;
        self.body
            .issuer
            .verify(CTX_DEMOTION, &bytes, &self.signature)
            .map_err(|_| CommunityError::InvalidSignature)
    }
}

/// Invitation to be passed out of band. **Contains a secret** (the token).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invitation {
    pub root: CommunityRoot,
    pub inviter: MemberPublic,
    /// Admin certificates known to the inviter, so that the new member
    /// can verify the chain of trust up to the founder.
    pub admin_certs: Vec<MembershipCert>,
    pub token: [u8; 32],
    pub expires_at: Timestamp,
}

impl fmt::Debug for Invitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invitation")
            .field("community", &self.root.id())
            .field("inviter", &self.inviter.id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl Invitation {
    pub fn community_id(&self) -> CommunityId {
        self.root.id()
    }

    /// Public identifier of the invitation (hash of the token), used to look it up.
    pub fn invitation_id(&self) -> Hash {
        invitation_id(&self.token)
    }
}

pub(crate) fn invitation_id(token: &[u8; 32]) -> Hash {
    Hash::of_parts(&[b"amana/v1/invitation-id", token])
}

/// Signed content of a join request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRequestBody {
    pub community: CommunityId,
    pub applicant: MemberPublic,
    pub invitation_id: Hash,
    /// MAC of the token over (community, applicant): proves the applicant knows the token.
    pub proof: Hash,
}

/// Join request from a prospective member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRequest {
    pub body: JoinRequestBody,
    pub signature: Signature,
}

pub(crate) fn join_proof(
    token: &[u8; 32],
    community: &CommunityId,
    applicant: &MemberPublic,
) -> Hash {
    Hash::keyed(
        token,
        &[
            b"amana/v1/join-proof",
            community.as_hash().as_bytes(),
            applicant.id.verifying_key().as_bytes(),
            applicant.exchange.as_bytes(),
        ],
    )
}

impl JoinRequest {
    pub fn new(
        invitation: &Invitation,
        applicant: &MemberIdentity,
    ) -> Result<Self, CommunityError> {
        let community = invitation.community_id();
        let public = applicant.public();
        let body = JoinRequestBody {
            community,
            applicant: public,
            invitation_id: invitation.invitation_id(),
            proof: join_proof(&invitation.token, &community, &public),
        };
        let bytes = canonical::encode(&body).map_err(|_| CommunityError::Encoding)?;
        let signature = applicant.sign(CTX_JOIN, &bytes);
        Ok(Self { body, signature })
    }

    /// The applicant's fingerprint, to be confirmed by the admin before admission.
    pub fn applicant_fingerprint(&self) -> String {
        self.body.applicant.fingerprint()
    }

    pub(crate) fn verify_signature(&self) -> Result<(), CommunityError> {
        let bytes = canonical::encode(&self.body).map_err(|_| CommunityError::Encoding)?;
        self.body
            .applicant
            .id
            .verify(CTX_JOIN, &bytes, &self.signature)
            .map_err(|_| CommunityError::InvalidSignature)
    }
}

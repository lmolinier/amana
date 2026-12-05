//! Contexte **Community**: the circle of trust.
//!
//! A community decides *who may host and exchange chunks*. It grants no
//! access to data: that goes through space keys (Library context).
//!
//! # Trust model
//!
//! - The **founder** is the root of trust (like a certificate authority).
//!   The community identifier is computed from the founder's public key, the name and a
//!   nonce: it cannot be forged without changing the identifier.
//! - The founder appoints the **admins**. An admin can invite,
//!   admit and remove ordinary members. Only the founder removes an
//!   admin, and nobody removes the founder. Only the founder demotes an admin (a [`Demotion`]:
//!   it takes effect from its date, what the admin did before stays valid), and the founder is
//!   always an admin: a community never has none.
//! - Each member holds a [`MembershipCert`] signed by an admin. Peers
//!   verify each other with [`Community::authorize_peer`], with no central server.
//! - Revocations are **monotonic**: a revoked key cannot come back.
//!
//! # Invitation
//!
//! 1. An admin creates an [`Invitation`] (single-use secret token, to be passed
//!    out of band, for example as a QR code).
//! 2. The prospective member replies with a [`JoinRequest`] that proves knowledge of the token
//!    and possession of their key.
//! 3. The admin compares the applicant's fingerprint
//!    ([`amana_identity::MemberPublic::fingerprint`]) with the one announced aloud
//!    or via QR, then calls [`Community::admit`].
//! 4. The new member verifies the received certificate with [`Community::join`].

mod community;
mod error;
mod model;

pub use community::{Community, CommunityEvent, CommunityUpdate, CommunityV1};
pub use error::CommunityError;
pub use model::{
    CommunityId, CommunityRoot, Demotion, DemotionBody, Invitation, JoinRequest, JoinRequestBody,
    MembershipBody, MembershipCert, Revocation, RevocationBody, Role,
};

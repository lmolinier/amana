//! Who is the peer on the other end, and what is it allowed to do?

use amana_community::{CommunityId, MembershipCert};
use amana_identity::{DeviceCert, DeviceId, MemberId};
use serde::{Deserialize, Serialize};

use crate::wire::PROTOCOL_VERSION;

/// Opening message, exchanged in both directions at the start of each connection.
///
/// It proves **who** is speaking: the device (transport key) belongs to a member (device
/// certificate signed by that member), who belongs to communities (certificates signed by their
/// admins).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hello {
    pub version: u16,
    pub device: DeviceCert,
    pub memberships: Vec<MembershipCert>,
}

impl Hello {
    pub fn new(device: DeviceCert, memberships: Vec<MembershipCert>) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            device,
            memberships,
        }
    }
}

/// What an authenticated peer can do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerAccess {
    pub member: MemberId,
    pub device: DeviceId,
    /// Communities we have in common, certificate verified.
    pub communities: Vec<CommunityId>,
    /// This peer is a reader of one of **my** spaces (received share).
    pub reads_my_spaces: bool,
    /// I read at least one space owned by this peer.
    pub owns_spaces_i_read: bool,
    /// Another device of the **same member as me** (for example my phone).
    pub same_member: bool,
}

impl PeerAccess {
    pub fn is_community_member(&self) -> bool {
        !self.communities.is_empty()
    }

    /// Read the chunks and versions I hold.
    pub fn can_read(&self) -> bool {
        self.same_member || self.is_community_member() || self.reads_my_spaces
    }

    /// Entrust me with chunks to host (cross backup).
    pub fn can_host(&self) -> bool {
        self.same_member || self.is_community_member()
    }

    /// May I request chunks and versions from this peer? (Client side; not to be confused with
    /// [`PeerAccess::can_read`], which says what **it** can read from **me**.)
    pub fn can_fetch_from(&self) -> bool {
        self.same_member || self.is_community_member() || self.owns_spaces_i_read
    }

    pub fn shares_community(&self, community: &CommunityId) -> bool {
        self.communities.contains(community)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("unsupported protocol version: {0}")]
    UnsupportedVersion(u16),
    #[error("invalid device certificate")]
    InvalidDeviceCert,
    #[error("the certificate does not match the connected device")]
    DeviceMismatch,
    #[error("no trust relationship with this peer")]
    NotAuthorized,
}

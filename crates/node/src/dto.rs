//! Transfer objects: what the node shows to its clients (CLI, web interface).
//!
//! They never contain a key or a secret.

use amana_community::{Community, Role};
use amana_identity::MemberId;
use amana_library::{EntryInfo, EntryKind, FileInfo, HeadInfo, Space};
use amana_shared_kernel::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusInfo {
    pub member_id: String,
    pub fingerprint: String,
    pub spaces: usize,
    pub communities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceSummary {
    pub name: String,
    pub id: String,
    /// `true` if this node is the owner (can write).
    pub owned: bool,
    pub epoch: u32,
}

impl SpaceSummary {
    pub(crate) fn of(name: &str, space: &Space, me: &MemberId) -> Self {
        Self {
            name: name.to_string(),
            id: space.id().to_string(),
            owned: space.is_owned_by(me),
            epoch: space.current_epoch().as_u32(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSummary {
    pub size: u64,
    pub chunks: usize,
    pub content_hash: String,
    pub modified: u64,
}

impl From<FileInfo> for FileSummary {
    fn from(info: FileInfo) -> Self {
        Self {
            size: info.size,
            chunks: info.chunk_count,
            content_hash: info.content_hash.to_string(),
            modified: info.modified.as_secs(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryDto {
    pub name: String,
    /// `"file"` or `"dir"`.
    pub kind: String,
    pub size: Option<u64>,
    pub modified: Option<u64>,
}

impl From<EntryInfo> for EntryDto {
    fn from(e: EntryInfo) -> Self {
        Self {
            name: e.name,
            kind: match e.kind {
                EntryKind::File => "file",
                EntryKind::Directory => "dir",
            }
            .to_string(),
            size: e.size,
            modified: e.modified.map(Timestamp::as_secs),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionDto {
    pub version: String,
    pub seq: u64,
    pub timestamp: u64,
    pub author: String,
}

impl From<HeadInfo> for VersionDto {
    fn from(h: HeadInfo) -> Self {
        Self {
            version: h.version.to_string(),
            seq: h.seq,
            timestamp: h.timestamp.as_secs(),
            author: h.author.short(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommunitySummary {
    pub name: String,
    pub id: String,
    pub members: usize,
    /// Role of this node: `"admin"`, `"member"` or `"revoked"`.
    pub my_role: String,
}

impl CommunitySummary {
    pub(crate) fn of(community: &Community, me: &MemberId, now: Timestamp) -> Self {
        Self {
            name: community.name().to_string(),
            id: community.id().to_string(),
            members: community.roster(now).len(),
            my_role: if community.is_revoked(me, now) {
                "revoked"
            } else {
                match community.role_of(me, now) {
                    Some(Role::Admin) => "admin",
                    _ => "member",
                }
            }
            .to_string(),
        }
    }
}

/// Public identity of this node, to hand out in order to receive a grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityInfo {
    pub member_id: String,
    pub fingerprint: String,
    /// `amana-member:…` token to give to whoever wants to share a space with you.
    pub member_token: String,
}

/// A token to hand over, with the instruction that goes with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenInfo {
    pub token: String,
    pub note: String,
}

/// Result of `community join`: the request to send back to the administrator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinStarted {
    pub token: String,
    /// Fingerprint of this node, to announce to the administrator through another channel.
    pub fingerprint: String,
    pub community: String,
}

/// What the administrator must verify before admitting an applicant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinInfo {
    pub fingerprint: String,
    /// Name of the target community, if this node knows it.
    pub community: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberDto {
    pub member_id: String,
    pub role: String,
    pub is_me: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub applied: usize,
    pub rejected: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReaderDto {
    pub member_id: String,
    pub fingerprint: String,
}

/// Grant created: the token to hand over and the recipient's fingerprint to verify.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareInfo {
    pub token: String,
    pub recipient_fingerprint: String,
}

/// New grant to hand to a reader who stays, after a key rotation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegrantDto {
    pub member_id: String,
    pub fingerprint: String,
    pub token: String,
}

/// A known peer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    /// Network identifier of the device (public key in hexadecimal).
    pub device: String,
    /// Member it belongs to, known after a successful connection.
    pub member: Option<String>,
    pub label: String,
    pub connected: bool,
    /// Does this peer agree to host for us?
    pub can_host: bool,
    /// Path of the current connection: `direct`, `relay` or `unknown`.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetInfo {
    pub device: String,
    /// `amana-peer:…` ticket to give so that another node connects to this one.
    pub ticket: String,
    pub addresses: Vec<String>,
    /// NAT traversal relay in use, if any.
    #[serde(default)]
    pub relay: Option<String>,
    /// Addresses reachable from the Internet (automatic or manual port forwarding).
    #[serde(default)]
    pub public_addresses: Vec<String>,
    /// Configured rendezvous service, and the state of the last publication.
    #[serde(default)]
    pub rendezvous: Option<RendezvousStatus>,
    pub peers: Vec<PeerInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RendezvousStatus {
    pub url: String,
    /// Last successful publication (Unix seconds).
    pub last_published: Option<u64>,
    /// Last error, if the last attempt failed.
    pub last_error: Option<String>,
}

/// Result of replicating a space to a host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostReport {
    pub host: String,
    pub space: String,
    pub heads_sent: usize,
    pub chunks_sent: usize,
    pub bytes_sent: u64,
    /// Nothing to send: the host already has the latest version.
    pub skipped: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub peers_reached: usize,
    pub unreachable: Vec<String>,
    pub rosters_applied: usize,
    pub heads_fetched: usize,
    pub replications: Vec<HostReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullReport {
    pub heads_fetched: usize,
    pub chunks_fetched: usize,
    pub already_local: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedOwner {
    pub member: String,
    pub used: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostingInfo {
    /// Quota offered to each member, in bytes.
    pub quota: u64,
    pub owners: Vec<HostedOwner>,
}

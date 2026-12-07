//! Transfer objects: what the node shows to its clients (CLI, web interface).
//!
//! They never contain a key or a secret.

use amana_community::{Community, Role};
use amana_identity::MemberId;
use amana_library::{EntryInfo, EntryKind, FileInfo, HeadInfo, Space};
use amana_shared_kernel::Timestamp;
use serde::{Deserialize, Serialize};

pub use amana_remote::{
    DiskInfo, EntryDto, FileSummary, HostedUsage, HostingUsage, ReaderInfo, ShareReport,
    SpaceSummary, StatusInfo, StorageUsage, UsageInfo, VersionDto,
};

/// A device key authorized to use the remote control channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteClientInfo {
    /// Device key (hexadecimal).
    pub device: String,
    pub label: String,
    /// Unix seconds.
    pub added: u64,
    /// When this device gave the node a secret to unlock the account with (Unix seconds), if it
    /// did. Filled in when listing; not part of what is stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlock_key: Option<u64>,
}

pub(crate) fn space_summary(name: &str, space: &Space, me: &MemberId) -> SpaceSummary {
    SpaceSummary {
        name: name.to_string(),
        id: space.id().to_string(),
        owned: space.is_owned_by(me),
        epoch: space.current_epoch().as_u32(),
    }
}

pub(crate) fn file_summary(info: FileInfo) -> FileSummary {
    FileSummary {
        size: info.size,
        chunks: info.chunk_count,
        content_hash: info.content_hash.to_string(),
        modified: info.modified.as_secs(),
    }
}

pub(crate) fn entry_dto(e: EntryInfo) -> EntryDto {
    EntryDto {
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

/// A folder entry with the hash of its content: for the node's own users (hooks, the web
/// interface), not part of the remote protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryDetail {
    pub name: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<u64>,
    /// Hash of the content, for a file.
    pub content_hash: Option<String>,
}

pub(crate) fn entry_detail(e: EntryInfo) -> EntryDetail {
    EntryDetail {
        is_dir: e.kind == EntryKind::Directory,
        name: e.name,
        size: e.size,
        modified: e.modified.map(Timestamp::as_secs),
        content_hash: e.content_hash.map(|h| h.to_string()),
    }
}

pub(crate) fn version_dto(h: HeadInfo) -> VersionDto {
    VersionDto {
        version: h.version.to_string(),
        seq: h.seq,
        timestamp: h.timestamp.as_secs(),
        author: h.author.short(),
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
    /// The founder is always an administrator and cannot be demoted or removed.
    #[serde(default)]
    pub is_founder: bool,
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
    /// The distributed route directory: nodes known, whether this node serves it.
    #[serde(default)]
    pub directory: Option<DirectoryStatus>,
    pub peers: Vec<PeerInfo>,
    /// State of the connection to the relay: connected, or why not (refused token, unreachable).
    #[serde(default)]
    pub relays: Vec<RelayDebug>,
    /// Devices that connected to the control channel (phones, command lines), newest first, with
    /// the path each one really uses. The paths come from the transport, so they are right behind
    /// a reverse proxy, which only shows its own address.
    #[serde(default)]
    pub clients: Vec<ClientDebug>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayDebug {
    pub url: String,
    pub connected: bool,
    pub error: Option<String>,
    /// The relay refused this node: the reason it gave.
    pub denied: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathDebug {
    pub selected: bool,
    /// `direct` or `relay`.
    pub kind: String,
    /// `ip:port`, or the relay's URL.
    pub addr: String,
    pub rtt_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientDebug {
    pub device: String,
    /// Unix seconds.
    pub since: u64,
    /// `None`: still connected.
    pub ended: Option<u64>,
    /// Was the device's key accepted? `false` explains a client that connects but gets nothing.
    pub authorized: bool,
    pub requests: u64,
    pub paths: Vec<PathDebug>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryStatus {
    /// Directory nodes this node knows.
    pub nodes: usize,
    /// This node answers directory requests from anyone.
    pub serving: bool,
    /// Last time this node's route was accepted by at least one directory node (Unix seconds).
    pub last_published: Option<u64>,
    /// How many nodes accepted it the last time.
    pub copies: usize,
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

/// An account that was reserved: the token is given to the person, once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentInfo {
    pub name: String,
    /// `amana-enroll:` token to hand over through a trusted channel.
    pub token: String,
    /// Unix seconds.
    pub expires: u64,
    /// The community the account will join.
    pub community: String,
}

/// A pairing code that was issued: shown once, to the person who asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingInfo {
    pub account: String,
    /// `amana-pair:` token to hand to the device being connected.
    pub token: String,
    /// Unix seconds.
    pub expires: u64,
}

/// One account, as the administrator sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub name: String,
    pub admin: bool,
    /// `open`, `locked` (its owner must unlock it) or `pending` (not enrolled yet).
    pub state: String,
    pub member_id: Option<String>,
    pub spaces: Option<usize>,
    /// Bytes stored for the account's own member.
    pub stored: u64,
    pub storage_quota: Option<u64>,
    /// Bytes the account hosts for other members.
    pub hosted: u64,
    pub hosting_cap: Option<u64>,
    /// Client keys authorized for the account.
    pub clients: usize,
    /// Spaces the owner placed under the administrator's care.
    pub managed: Vec<String>,
    /// Refusals for lack of room (since the daemon started).
    pub refused: u64,
}

/// The limits all accounts share.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolInfo {
    pub used: u64,
    pub cap: Option<u64>,
    pub min_free: Option<u64>,
    pub disk: Option<DiskInfo>,
}

/// Something that happened to an account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventDto {
    /// Unix seconds.
    pub at: u64,
    pub account: String,
    pub text: String,
}

/// What one account used on a given day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSample {
    pub name: String,
    pub stored: u64,
    pub hosted: u64,
}

/// A daily picture of the disk and of every account, kept to show how usage evolves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSample {
    /// Unix seconds.
    pub at: u64,
    pub disk_total: Option<u64>,
    pub disk_free: Option<u64>,
    /// Bytes hosted for other members by all accounts.
    pub pool_used: u64,
    pub accounts: Vec<AccountSample>,
}

/// The administrator's view of the daemon: accounts, shared limits, recent events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountsInfo {
    pub community: Option<String>,
    pub pool: PoolInfo,
    pub accounts: Vec<AccountInfo>,
    pub events: Vec<EventDto>,
    /// One sample per day, oldest first (the last 30).
    pub history: Vec<UsageSample>,
}

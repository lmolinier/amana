//! Wire API of the **remote control channel**: what a thin client may ask a node, and what the
//! node answers.
//!
//! Messages are encoded with the canonical (binary) serialization. The enums are externally
//! tagged, which that format requires.
//!
//! The vocabulary is deliberately small: it is the whole authority of a remote client. There is
//! no request that returns a space key, a seed or a community secret; reading a file yields the
//! per-chunk keys of that file only (see [`RemoteRequest::FilesPlan`]).

use amana_community::MembershipCert;
use amana_identity::DeviceCert;
use amana_library::FileRecord;
use amana_shared_kernel::canonical;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

// ----- Transfer objects shared with the local control protocol -------------------------------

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSummary {
    pub size: u64,
    pub chunks: usize,
    pub content_hash: String,
    pub modified: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryDto {
    pub name: String,
    /// `"file"` or `"dir"`.
    pub kind: String,
    pub size: Option<u64>,
    pub modified: Option<u64>,
}

/// A file of a space, found by walking all its folders.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEntryDto {
    /// Path from the root of the space, `/`-separated.
    pub path: String,
    pub size: u64,
    pub modified: u64,
    pub content_hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionDto {
    pub version: String,
    pub seq: u64,
    pub timestamp: u64,
    pub author: String,
}

/// Size and free space of a disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskInfo {
    pub total: u64,
    pub free: u64,
}

/// What a node stores for its own member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageUsage {
    /// Bytes of chunks on disk (own spaces, their versions, read cache).
    pub used: u64,
    /// The quota, if one is set.
    pub quota: Option<u64>,
    pub chunks: usize,
    /// Bytes of deleted chunks still occupying packs (freed by `amana pack`).
    pub dead_bytes: u64,
    /// Writes refused because the quota was reached (since the daemon started).
    pub refused: u64,
}

/// One member whose backups a node hosts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedUsage {
    pub member: String,
    pub used: u64,
    /// Their quota (the default, or one set for them).
    pub quota: u64,
}

/// What a node keeps for other members.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostingUsage {
    /// Bytes hosted by this node.
    pub used: u64,
    /// Quota offered to members without a quota of their own.
    pub member_default: u64,
    /// Most this node hosts, if set.
    pub total_cap: Option<u64>,
    /// Bytes hosted by every node sharing the pool (several accounts of one daemon).
    pub pool_used: u64,
    pub pool_cap: Option<u64>,
    /// Free disk space that hosting must leave.
    pub min_free: Option<u64>,
    /// Uploads refused because a limit was reached (since the daemon started).
    pub refused: u64,
    pub owners: Vec<HostedUsage>,
}

/// Disk and quota picture of a node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageInfo {
    pub disk: Option<DiskInfo>,
    pub spaces: usize,
    pub storage: StorageUsage,
    pub hosting: HostingUsage,
    pub sent_bytes: u64,
    pub received_bytes: u64,
}

/// What a person receives when they enroll: shown once, and the node keeps no copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollInfo {
    pub account: String,
    /// The 24 words that recover the account's identity.
    pub recovery_phrase: String,
    pub member_id: String,
    pub fingerprint: String,
}

/// A reader of a space, with the account name when it is one of the daemon's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReaderInfo {
    pub member_id: String,
    pub fingerprint: String,
    pub account: Option<String>,
}

/// A grant that could not be delivered in-process: to be handed over by hand.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualGrant {
    pub member_id: String,
    /// `amana-grant:` token, accepted with `amana space accept`.
    pub token: String,
}

/// What a share or an unshare did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareReport {
    /// Accounts that received a grant, already accepted.
    pub shared: Vec<String>,
    /// Accounts left out because they are locked: share again once they unlock.
    pub skipped: Vec<String>,
    /// Grants for readers outside this daemon.
    pub manual: Vec<ManualGrant>,
}

const ENROLL_PREFIX: &str = "amana-enroll:";

/// The token an administrator hands to a person so they can enroll: a single-use code and the
/// address of the node to enroll with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnrollToken {
    pub code: String,
    /// The node's `amana-peer:` ticket.
    pub ticket: String,
}

impl EnrollToken {
    pub fn encode(&self) -> String {
        format!("{ENROLL_PREFIX}{}:{}", self.code, self.ticket)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.trim().strip_prefix(ENROLL_PREFIX)?;
        let (code, ticket) = rest.split_once(':')?;
        if code.is_empty() || !ticket.starts_with("amana-peer:") {
            return None;
        }
        Some(Self {
            code: code.to_string(),
            ticket: ticket.to_string(),
        })
    }
}

impl EnrollToken {
    /// The token behind what a person scanned or pasted: a raw `amana-enroll:` token, or the
    /// invitation link of the web page, which carries the code and the node's ticket in its
    /// fragment (`https://host/#invite=<code>&node=<ticket>`).
    pub fn from_invitation(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(token) = Self::parse(text) {
            return Some(token);
        }
        let fragment = text.split_once('#')?.1;
        let (mut code, mut ticket) = (None, None);
        for part in fragment.split('&') {
            let (key, value) = part.split_once('=')?;
            match key {
                "invite" => code = Some(percent_decode(value)),
                "node" => ticket = Some(percent_decode(value)),
                _ => {}
            }
        }
        Self::parse(&format!("{ENROLL_PREFIX}{}:{}", code?, ticket?))
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const PAIR_PREFIX: &str = "amana-pair:";

/// What an account's owner hands to one of their own devices to connect it: a single-use code
/// and the node's `amana-peer:` ticket, which carries the node's key. The device only ever talks
/// to the node that key belongs to, so there is nothing else to check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairToken {
    pub code: String,
    pub ticket: String,
}

impl PairToken {
    pub fn encode(&self) -> String {
        format!("{PAIR_PREFIX}{}:{}", self.code, self.ticket)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.trim().strip_prefix(PAIR_PREFIX)?;
        let (code, ticket) = rest.split_once(':')?;
        if code.is_empty() || !ticket.starts_with("amana-peer:") {
            return None;
        }
        Some(Self {
            code: code.to_string(),
            ticket: ticket.to_string(),
        })
    }
}

/// Longest label of an authorized client.
pub const MAX_REMOTE_LABEL: usize = 40;

// ----- The remote API ------------------------------------------------------------------------

/// A peer that the node trusts and that the client may download chunks from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanPeer {
    /// Transport identity (hexadecimal) of the peer.
    pub device: String,
    /// Network address, as an `amana-peer:` ticket.
    pub ticket: String,
}

/// What a client needs to join the swarm as a device of the node's member.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    /// Short-lived certificate for the client's device key, signed by the member.
    pub device_cert: DeviceCert,
    /// The member's community certificates (peers check them against their own rosters).
    pub memberships: Vec<MembershipCert>,
    /// Peers vouched for by the node, **including the node itself**.
    pub peers: Vec<PlanPeer>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum RemoteRequest {
    Status,
    SpaceList,
    SpaceCreate {
        name: String,
    },
    FilesLs {
        space: String,
        path: String,
    },
    FilesRm {
        space: String,
        path: String,
    },
    FilesHistory {
        space: String,
    },
    /// Upload: the body of the call is the file content.
    FilesPut {
        space: String,
        path: String,
    },
    /// The chunk list of a file (with each chunk's key), to download it from the swarm.
    FilesPlan {
        space: String,
        path: String,
    },
    /// Certificate and peers needed to talk to the swarm directly.
    Session,
    /// First contact of a new account: the single-use code, and the passphrase the person
    /// chooses. Accepted from any key, but only with a valid code.
    Enroll {
        code: String,
        passphrase: String,
    },
    /// Unlocks the account of this client key after a daemon restart.
    Unlock {
        passphrase: String,
    },
    /// Disk and quota picture of the account.
    Usage,
    /// Shares one of my spaces (read-only) with accounts of this daemon (`all` for everybody).
    SpaceShare {
        space: String,
        accounts: Vec<String>,
        history: bool,
    },
    /// Stops sharing one of my spaces with these accounts (the space key rotates).
    SpaceUnshare {
        space: String,
        accounts: Vec<String>,
    },
    SpaceReaders {
        space: String,
    },
    /// Places one of my spaces under the administrator's care, or takes it back.
    SpaceManage {
        space: String,
        managed: bool,
    },
    /// Creates an empty folder (and the folders above it).
    FilesMkdir {
        space: String,
        path: String,
    },
    /// Renames or moves a file or a folder; nothing is replaced.
    FilesMv {
        space: String,
        from: String,
        to: String,
    },
    /// Every file of the space, in every folder, with the hash of its content (what names the
    /// thumbnails of the pictures). Added after the others: the variants are positional.
    FilesTree {
        space: String,
    },
    /// A new device claims the account that issued this single-use pairing code. Accepted from
    /// any key, but only with a valid code.
    Pair {
        code: String,
        /// How the account's owner will recognize this device.
        label: String,
    },
    /// Asks how to reach this node through its relay, for a device that cannot connect directly
    /// (a phone on mobile data). Only devices authorized on the node itself get an answer.
    RelayInfo,
    /// A new device claims an account with its name and passphrase, as an alternative to a pairing
    /// code. Accepted from any key, but only with the right passphrase. The reply is `Paired`.
    /// Added after the others: the variants are positional.
    Login {
        account: String,
        passphrase: String,
        /// How the account's owner will recognize this device.
        label: String,
    },
    /// A device of the account gives the node a secret of its own (64 hexadecimal characters,
    /// random, kept by the device): the node can then unlock the account for this device alone,
    /// after a restart, without the passphrase. Removing the device from the node removes it.
    DeviceSlot {
        secret: String,
    },
    /// Unlocks the account of this client key after a daemon restart, with the secret given to
    /// [`RemoteRequest::DeviceSlot`] instead of the passphrase. Succeeds when it is already
    /// unlocked.
    UnlockWithSecret {
        secret: String,
    },
    /// The device leaves the account: the node forgets its authorization and its unlock secret,
    /// as if its owner had removed it from the node's devices. The reply is `Done`.
    Logout,
    /// The pictures of a space (any folder but the node's own `.thumbnails` and `.albums`), by
    /// path, a page at a time: the files after `after` (empty: from the first), at most `limit`.
    /// A gallery of tens of thousands of pictures does not fit in one message. The reply is
    /// `Pictures`. Added after the others: the variants are positional.
    FilesPictures {
        space: String,
        after: String,
        limit: u32,
    },
    /// The thumbnails of several pictures in one reply, by the hash of their content (at most 96
    /// of them): a gallery asks for a screenful at once, not one round trip for each. `size` is
    /// the longest side wanted in pixels (the node shrinks the stored thumbnail, and keeps what
    /// it made for a while); 0 is the thumbnail as stored. The reply is `Thumbnails`. Added after
    /// the others: the variants are positional.
    FilesThumbnails {
        space: String,
        hashes: Vec<String>,
        size: u16,
    },
    /// The records of one kind of index (`places`…) of a space, a page at a time: `after` is the
    /// number of records already received (0: from the first), at most `limit`. Only the records
    /// that say something are sent. The reply is `IndexRecords`. Added after the others: the
    /// variants are positional.
    IndexRecords {
        space: String,
        kind: String,
        after: u64,
        limit: u32,
    },
    /// The pictures of a space that answer a search (words: a date, a place, a folder, a camera…),
    /// a page at a time: `after` is the number of hits already received, at most `limit`. The node
    /// works it out from its indexes. The reply is `SearchHits`. Added after the others: the
    /// variants are positional.
    Search {
        space: String,
        query: String,
        after: u64,
        limit: u32,
    },
    /// What the background work (thumbnails, indexes) of the account is doing; the administrator
    /// sees that of every account. The reply is `Jobs`. Added after the others.
    Jobs,
    /// Pauses a kind of background work (`thumbnails`, `places`…), or all of it: administrator
    /// only, the daemon's work is shared. The reply is `Jobs`.
    JobsPause {
        kind: Option<String>,
    },
    /// Lifts a pause (administrator only). The reply is `Jobs`.
    JobsResume {
        kind: Option<String>,
    },
    /// Number of the newest version of a space, without the history that leads to it: what a
    /// client polling for changes asks. The reply is `Latest`. Added after the others.
    FilesLatest {
        space: String,
    },
    /// The pictures of a space that were modified last (at most `count`, newest first), from a
    /// fresh walk of the space: what a screen that shows the last few does not need the whole list
    /// for. The reply is `Pictures` (without a next page). Added after the others.
    FilesPicturesRecent {
        space: String,
        count: u32,
    },
    /// Where each index stands in each space: how many pictures there are, how many have their
    /// record, how many of those say something. The reply is `IndexStatus`. Added after the others.
    IndexStatus,
    /// Looks for the work that is waiting (thumbnails and indexes) and does it now, without waiting
    /// for the next change (administrator only). The reply is `Jobs`.
    JobsRun,
    /// Forgets the records of a kind of index and makes them again (administrator only). The reply
    /// is `Jobs`.
    JobsRebuild {
        kind: String,
    },
    /// Uploads several files in **one** version of the space: a version is a file to read,
    /// replicate and keep for ever, and a phone that backs up thousands of small photos would
    /// make one for each. The body of the call is the content of the files one after the other,
    /// `size` bytes for each, in the order listed; the reply is `Files`. All or nothing: if the
    /// body ends early or a file cannot be stored, no version is published. Added after the others.
    FilesPutMany {
        space: String,
        files: Vec<PutFile>,
    },
    /// The description of one picture (when it was taken, camera, exposure, position, size…) as the
    /// node made it, by the hash of its content: the JSON of the sheet entry. The reply is
    /// `PictureMeta`. Added after the others.
    FilesPictureMeta {
        space: String,
        hash: String,
    },
}

/// A file of a [`RemoteRequest::FilesPutMany`]: where it goes and how many bytes of the body are
/// its content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutFile {
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum RemoteReply {
    Status(StatusInfo),
    Spaces(Vec<SpaceSummary>),
    Space(SpaceSummary),
    Entries(Vec<EntryDto>),
    History(Vec<VersionDto>),
    File(FileSummary),
    Plan(FileRecord),
    Session(Session),
    Done,
    Enrolled(EnrollInfo),
    Usage(UsageInfo),
    Shared(ShareReport),
    Readers(Vec<ReaderInfo>),
    Tree(Vec<TreeEntryDto>),
    /// The device is now authorized, for this account.
    Paired(String),
    /// The relay of the node, if it uses one.
    Relay(Option<RelayInfo>),
    /// A page of pictures, and the path to ask after when there are more.
    Pictures {
        entries: Vec<TreeEntryDto>,
        next: Option<String>,
    },
    /// The thumbnails that were found (hash, JPEG) and the hashes that have none (yet). A hash in
    /// neither was left for later because the reply was full: ask for it again.
    Thumbnails {
        found: Vec<(String, Vec<u8>)>,
        missing: Vec<String>,
    },
    /// A page of records (picture hash, body), and where the next one starts (`None`: the last).
    IndexRecords {
        records: Vec<(String, Vec<u8>)>,
        next: Option<u64>,
    },
    /// A page of the content hashes of the pictures found, and where the next page starts.
    SearchHits {
        hashes: Vec<String>,
        next: Option<u64>,
    },
    Jobs(JobsView),
    /// The number of the newest version, `None` if the space has none.
    Latest(Option<u64>),
    IndexStatus(Vec<IndexStat>),
    /// The files of a `FilesPutMany`, in the order asked.
    Files(Vec<FileSummary>),
    /// The description of a picture (JSON), empty when the node has none.
    PictureMeta(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    /// Stopped by a pause, with work left.
    Paused,
    /// Nothing left to do.
    Idle,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobInfo {
    /// Which account of the daemon (the start of its identity).
    pub account: String,
    /// `thumbnails`, `places`, `facts`, `geo`…
    pub kind: String,
    pub space: String,
    pub state: JobState,
    /// Of the last pass: what is made, what failed, what there was to do.
    pub done: u64,
    pub failed: u64,
    pub total: u64,
    #[serde(default)]
    pub error: Option<String>,
    /// Unix seconds: when the pass started, and when the job last ended or stopped.
    pub started: u64,
    pub finished: u64,
}

/// Where one kind of index stands in one space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexStat {
    /// Which account of the daemon (the start of its identity).
    pub account: String,
    pub kind: String,
    pub space: String,
    /// Whether it is on in this space.
    pub enabled: bool,
    /// Pictures that have a thumbnail: the ones an index is made for.
    pub pictures: u64,
    /// Pictures that have their record (of the current version of the indexer).
    pub done: u64,
    /// Of those, the records that say something (a position, a place, a date…): the others are
    /// "looked at, nothing to note".
    pub with_data: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsView {
    /// Every kind is paused.
    pub paused_all: bool,
    pub paused: Vec<String>,
    pub jobs: Vec<JobInfo>,
}

/// How a device reaches the node through its relay. The token is the node's own secret for the
/// relay, so it is only given to devices the owner authorized.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayInfo {
    pub url: String,
    pub quic_port: Option<u16>,
    pub auth_token: Option<String>,
    /// PEM certificates to trust in addition to the system roots (a private relay).
    pub ca_pem: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum RemoteResponse {
    Ok(RemoteReply),
    Err(String),
}

#[derive(Debug, thiserror::Error)]
#[error("malformed remote message")]
pub struct DecodeError;

pub fn encode<T: Serialize>(value: &T) -> Vec<u8> {
    canonical::encode(value).expect("remote messages are always serializable")
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, DecodeError> {
    canonical::decode(bytes).map_err(|_| DecodeError)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pictures_page_is_appended_after_the_older_variants() {
        // The variants are positional: an older node must keep reading what it knew.
        assert_eq!(encode(&RemoteRequest::Status), vec![0]);
        let page = RemoteRequest::FilesPictures {
            space: "photos".into(),
            after: "a/b.jpg".into(),
            limit: 500,
        };
        let back: RemoteRequest = decode(&encode(&page)).unwrap();
        assert!(
            matches!(back, RemoteRequest::FilesPictures { space, after, limit }
            if space == "photos" && after == "a/b.jpg" && limit == 500)
        );
    }

    #[test]
    fn the_search_request_is_appended_and_round_trips() {
        let ask = RemoteRequest::Search {
            space: "photos".into(),
            query: "tunisie août 2024".into(),
            after: 0,
            limit: 500,
        };
        let back: RemoteRequest = decode(&encode(&ask)).unwrap();
        assert!(
            matches!(back, RemoteRequest::Search { query, limit: 500, .. } if query == "tunisie août 2024")
        );
        let reply = RemoteReply::SearchHits {
            hashes: vec!["ab".into()],
            next: None,
        };
        let back: RemoteReply = decode(&encode(&reply)).unwrap();
        assert!(matches!(back, RemoteReply::SearchHits { next: None, .. }));
    }

    #[test]
    fn the_index_request_is_appended_and_round_trips() {
        let ask = RemoteRequest::IndexRecords {
            space: "photos".into(),
            kind: "places".into(),
            after: 40,
            limit: 100,
        };
        let back: RemoteRequest = decode(&encode(&ask)).unwrap();
        assert!(
            matches!(back, RemoteRequest::IndexRecords { kind, after: 40, .. } if kind == "places")
        );
        let reply = RemoteReply::IndexRecords {
            records: vec![("ab".into(), vec![1])],
            next: Some(41),
        };
        let back: RemoteReply = decode(&encode(&reply)).unwrap();
        assert!(matches!(
            back,
            RemoteReply::IndexRecords { next: Some(41), .. }
        ));
    }

    #[test]
    fn the_thumbnails_request_is_appended_and_round_trips() {
        let ask = RemoteRequest::FilesThumbnails {
            space: "photos".into(),
            hashes: vec!["ab12".into(), "cd34".into()],
            size: 256,
        };
        let back: RemoteRequest = decode(&encode(&ask)).unwrap();
        assert!(
            matches!(back, RemoteRequest::FilesThumbnails { hashes, size, .. }
            if hashes == ["ab12", "cd34"] && size == 256)
        );
        let reply = RemoteReply::Thumbnails {
            found: vec![("ab12".into(), vec![1, 2, 3])],
            missing: vec!["cd34".into()],
        };
        let back: RemoteReply = decode(&encode(&reply)).unwrap();
        assert!(matches!(back, RemoteReply::Thumbnails { found, missing }
            if found == [("ab12".to_string(), vec![1u8, 2, 3])] && missing == ["cd34"]));
    }

    #[test]
    fn requests_and_responses_round_trip() {
        let request = RemoteRequest::FilesPut {
            space: "docs".into(),
            path: "a/b.txt".into(),
        };
        let back: RemoteRequest = decode(&encode(&request)).unwrap();
        assert!(matches!(back, RemoteRequest::FilesPut { space, path }
            if space == "docs" && path == "a/b.txt"));

        let request = RemoteRequest::FilesPutMany {
            space: "docs".into(),
            files: vec![PutFile {
                path: "a.jpg".into(),
                size: 12,
            }],
        };
        let back: RemoteRequest = decode(&encode(&request)).unwrap();
        assert!(matches!(back, RemoteRequest::FilesPutMany { space, files }
            if space == "docs" && files == [PutFile { path: "a.jpg".into(), size: 12 }]));

        let response = RemoteResponse::Err("nope".into());
        let back: RemoteResponse = decode(&encode(&response)).unwrap();
        assert!(matches!(back, RemoteResponse::Err(m) if m == "nope"));
    }

    #[test]
    fn enrollment_tokens_round_trip_and_reject_other_text() {
        let token = EnrollToken {
            code: "ab12-cd34".into(),
            ticket: "amana-peer:AAAA".into(),
        };
        assert_eq!(EnrollToken::parse(&token.encode()), Some(token.clone()));
        assert_eq!(
            EnrollToken::parse(&format!("  {}\n", token.encode())),
            Some(token)
        );
        for bad in [
            "",
            "amana-peer:AAAA",
            "amana-enroll:",
            "amana-enroll:code",
            "amana-enroll::amana-peer:AAAA",
            "amana-enroll:code:not-a-ticket",
        ] {
            assert_eq!(EnrollToken::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn an_invitation_is_a_token_or_the_link_of_the_web_page() {
        let token = "amana-enroll:ab12-cd34:amana-peer:AAAA";
        let expected = EnrollToken::parse(token);
        assert!(expected.is_some());
        assert_eq!(EnrollToken::from_invitation(token), expected);
        // The ticket is percent-encoded in the link (its colon becomes %3A).
        let link = "https://amana.example.org/#invite=ab12-cd34&node=amana-peer%3AAAAA";
        assert_eq!(EnrollToken::from_invitation(link), expected);
        assert_eq!(
            EnrollToken::from_invitation(&format!(" {link}\n")),
            expected
        );
        for bad in [
            "",
            "https://amana.example.org/",
            "https://amana.example.org/#invite=ab12-cd34",
            "https://amana.example.org/#node=amana-peer%3AAAAA",
            "https://amana.example.org/#invite=a&node=not-a-ticket",
            "amana-pair:ab12-cd34:amana-peer:AAAA",
        ] {
            assert_eq!(EnrollToken::from_invitation(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn pairing_tokens_round_trip_and_are_not_enrollment_tokens() {
        let token = PairToken {
            code: "ab12-cd34".into(),
            ticket: "amana-peer:AAAA".into(),
        };
        assert_eq!(PairToken::parse(&token.encode()), Some(token.clone()));
        assert_eq!(
            PairToken::parse(&format!("  {}\n", token.encode())),
            Some(token)
        );
        assert_eq!(PairToken::parse("amana-enroll:code:amana-peer:AAAA"), None);
        assert_eq!(EnrollToken::parse("amana-pair:code:amana-peer:AAAA"), None);
        for bad in [
            "",
            "amana-pair:",
            "amana-pair:code",
            "amana-pair::amana-peer:A",
            "amana-pair:c:x",
        ] {
            assert_eq!(PairToken::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn new_requests_were_appended_so_old_ones_keep_their_encoding() {
        // The enums are encoded by position: the first requests must not move.
        assert_eq!(encode(&RemoteRequest::Status), vec![0]);
        assert_eq!(encode(&RemoteRequest::Session), vec![8]);
        assert_eq!(encode(&RemoteReply::Done), vec![8]);
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(decode::<RemoteRequest>(&[0xff, 0xff, 0xff]).is_err());
        assert!(decode::<RemoteRequest>(&[]).is_err());
    }
}

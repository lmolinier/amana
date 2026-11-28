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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionDto {
    pub version: String,
    pub seq: u64,
    pub timestamp: u64,
    pub author: String,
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
    fn requests_and_responses_round_trip() {
        let request = RemoteRequest::FilesPut {
            space: "docs".into(),
            path: "a/b.txt".into(),
        };
        let back: RemoteRequest = decode(&encode(&request)).unwrap();
        assert!(matches!(back, RemoteRequest::FilesPut { space, path }
            if space == "docs" && path == "a/b.txt"));

        let response = RemoteResponse::Err("nope".into());
        let back: RemoteResponse = decode(&encode(&response)).unwrap();
        assert!(matches!(back, RemoteResponse::Err(m) if m == "nope"));
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(decode::<RemoteRequest>(&[0xff, 0xff, 0xff]).is_err());
        assert!(decode::<RemoteRequest>(&[]).is_err());
    }
}

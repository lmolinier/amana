//! The port through which the network accesses the node's data.
//!
//! `amana-net` knows neither the disk nor the node's state: it calls this trait. The methods
//! are synchronous and fast (local accesses); the network runs them outside its async tasks.

use amana_community::{CommunityId, CommunityUpdate};
use amana_crypto::Hash;
use amana_identity::{DeviceId, MemberId};
use amana_library::{Head, SpaceId};
use amana_storage::ChunkId;

use crate::{wire::PutProgress, AuthError, Hello, PeerAccess};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error("not authorized")]
    NotAuthorized,
    #[error("hosting quota exceeded ({used} bytes used out of {quota})")]
    QuotaExceeded { used: u64, quota: u64 },
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("conflict")]
    Conflict,
    #[error("internal error: {0}")]
    Internal(String),
}

pub trait Backend: Send + Sync + 'static {
    /// Our own opening message.
    fn hello(&self) -> Hello;

    /// Decides what `remote` (authenticated by the transport) can do, based on its `hello`.
    fn authorize(&self, remote: &DeviceId, hello: &Hello) -> Result<PeerAccess, AuthError>;

    /// Does the granted access still hold? Called on every request: a revocation also cuts
    /// connections that are already open.
    fn revalidate(&self, access: &PeerAccess) -> bool;

    /// Can this peer read the versions of this space?
    fn may_read_space(&self, access: &PeerAccess, space: &SpaceId) -> bool;

    fn get_chunk(&self, id: &ChunkId) -> Result<Option<Vec<u8>>, BackendError>;

    /// A piece of a chunk: `(total size, bytes [offset, offset + len))`. `None` if absent.
    /// The implementation must avoid reading the whole chunk for each piece.
    fn get_chunk_range(
        &self,
        id: &ChunkId,
        offset: u64,
        len: usize,
    ) -> Result<Option<(u64, Vec<u8>)>, BackendError>;

    /// Which of these chunks do we host **for `owner`**? A chunk merely present in our cache does
    /// not count: hosting is a commitment (it counts toward the quota).
    fn have_chunks(&self, owner: &MemberId, ids: &[ChunkId]) -> Result<Vec<bool>, BackendError>;

    /// Page (sorted) of the chunks hosted for `owner`, after `after` (exclusive): at most `limit`
    /// identifiers, and `true` if more remain.
    fn list_hosted(
        &self,
        owner: &MemberId,
        after: Option<&ChunkId>,
        limit: usize,
    ) -> Result<(Vec<ChunkId>, bool), BackendError>;

    /// Forgets these chunks hosted for `owner`. Returns how many were removed.
    fn drop_hosted(&self, owner: &MemberId, ids: &[ChunkId]) -> Result<usize, BackendError>;

    /// Forgets the versions of a space hosted for `owner` (the space was deleted).
    fn drop_space(&self, _owner: &MemberId, _space: &SpaceId) -> Result<(), BackendError> {
        Ok(())
    }

    /// Presence proof of a chunk hosted for `owner`: see [`crate::challenge_proof`].
    ///
    /// `None` if the chunk is not hosted, or if it is corrupted on disk (the host then deletes
    /// it: hosting must be able to heal itself). `Invalid` if the window exceeds the chunk.
    fn prove_chunk(
        &self,
        owner: &MemberId,
        id: &ChunkId,
        nonce: &[u8; 32],
        offset: u64,
        len: u32,
    ) -> Result<Option<amana_crypto::Hash>, BackendError>;

    /// Receives a piece of a chunk to host for `owner`.
    ///
    /// Pieces arrive in order; if `offset` is not where we currently are (resuming after an
    /// interruption), we simply answer where to resume. When the chunk is complete, its hash is
    /// verified before hosting it. The quota is reserved from the first piece.
    fn put_chunk_part(
        &self,
        owner: &MemberId,
        id: ChunkId,
        total: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<PutProgress, BackendError>;

    /// Latest version of this space that we host **for `owner`**.
    fn head_tip(
        &self,
        owner: &MemberId,
        space: &SpaceId,
    ) -> Result<Option<(u64, Hash)>, BackendError>;

    fn heads_after(
        &self,
        space: &SpaceId,
        after_seq: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Head>, BackendError>;

    /// Hosts versions for `owner` (already verified by the network: signature, author).
    fn put_heads(&self, owner: &MemberId, heads: &[Head]) -> Result<(), BackendError>;

    fn roster(&self, community: &CommunityId) -> Result<Vec<CommunityUpdate>, BackendError>;
    /// Applies roster updates. Returns (applied, rejected).
    fn apply_roster(
        &self,
        community: &CommunityId,
        updates: Vec<CommunityUpdate>,
    ) -> Result<(usize, usize), BackendError>;

    /// (bytes used, quota) of the hosting offered to `owner`.
    fn hosting_status(&self, owner: &MemberId) -> (u64, u64);
}

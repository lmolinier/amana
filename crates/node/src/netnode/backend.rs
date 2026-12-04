//! The node as seen from the network: implementation of the `Backend` port.

use super::*;

// ----- The node as seen from the network --------------------------------------------

/// Implementation of the `Backend` port: what the network can ask of the node.
///
/// It only holds a weak reference: the network does not prevent the node from stopping.
pub(crate) struct NodeBackend {
    pub(crate) node: Weak<Node>,
    pub(crate) device_cert: amana_identity::DeviceCert,
}

impl NodeBackend {
    fn node(&self) -> Result<Arc<Node>, BackendError> {
        self.node
            .upgrade()
            .ok_or_else(|| BackendError::Internal("the node is stopped".into()))
    }
}

fn internal(e: impl std::fmt::Display) -> BackendError {
    BackendError::Internal(e.to_string())
}

impl Backend for NodeBackend {
    fn hello(&self) -> Hello {
        match self.node() {
            Ok(node) => {
                let me = node.identity.id();
                let memberships = node
                    .state()
                    .communities
                    .iter()
                    .filter_map(|c| c.certificate_of(&me).cloned())
                    .collect();
                Hello::new(node.device_cert.clone(), memberships)
            }
            Err(_) => Hello::new(self.device_cert.clone(), Vec::new()),
        }
    }

    fn authorize(&self, remote: &DeviceId, hello: &Hello) -> Result<PeerAccess, AuthError> {
        let node = self.node().map_err(|_| AuthError::NotAuthorized)?;
        if hello.version != PROTOCOL_VERSION {
            return Err(AuthError::UnsupportedVersion(hello.version));
        }
        let now = node.clock.now();
        hello
            .device
            .verify(now)
            .map_err(|_| AuthError::InvalidDeviceCert)?;
        if hello.device.body.device != *remote {
            return Err(AuthError::DeviceMismatch);
        }
        let member = hello.device.body.member;
        let me = node.identity.id();
        let state = node.state();

        let same_member = member == me;
        let mut communities: Vec<CommunityId> = Vec::new();
        for community in &state.communities {
            let shared = same_member
                || hello.memberships.iter().any(|cert| {
                    cert.body.member == member
                        && cert.body.community == community.id()
                        && community.authorize_peer(cert, now).is_ok()
                });
            if shared && !communities.contains(&community.id()) {
                communities.push(community.id());
            }
        }
        let reads_my_spaces = state
            .spaces
            .values()
            .any(|s| s.is_owned_by(&me) && s.readers().any(|r| r.id == member));
        let owns_spaces_i_read = state
            .spaces
            .values()
            .any(|s| !s.is_owned_by(&me) && s.owner() == member);

        if !(same_member || !communities.is_empty() || reads_my_spaces || owns_spaces_i_read) {
            return Err(AuthError::NotAuthorized);
        }
        Ok(PeerAccess {
            member,
            device: *remote,
            communities,
            reads_my_spaces,
            owns_spaces_i_read,
            same_member,
        })
    }

    fn revalidate(&self, access: &PeerAccess) -> bool {
        self.node()
            .map(|node| node.access_valid(access))
            .unwrap_or(false)
    }

    fn may_read_space(&self, access: &PeerAccess, space: &SpaceId) -> bool {
        if access.same_member || access.is_community_member() {
            return true;
        }
        let Ok(node) = self.node() else { return false };
        let me = node.identity.id();
        let state = node.state();
        state.spaces.values().any(|s| {
            s.id() == *space && s.is_owned_by(&me) && s.readers().any(|r| r.id == access.member)
        })
    }

    fn get_chunk(&self, id: &ChunkId) -> Result<Option<Vec<u8>>, BackendError> {
        let node = self.node()?;
        match node.local_chunks.get(id) {
            Ok(bytes) => {
                node.local_chunks.touch(id);
                return Ok(Some(bytes));
            }
            Err(amana_storage::StorageError::NotFound(_)) => {}
            Err(e) => return Err(internal(e)),
        }
        Ok(node.hosting.get_chunk(id))
    }

    fn get_chunk_range(
        &self,
        id: &ChunkId,
        offset: u64,
        len: usize,
    ) -> Result<Option<(u64, Vec<u8>)>, BackendError> {
        let node = self.node()?;
        if let Some(found) = node
            .local_chunks
            .read_range(id, offset, len)
            .map_err(internal)?
        {
            if offset == 0 {
                node.local_chunks.touch(id); // one served to a peer counts as used
            }
            return Ok(Some(found));
        }
        Ok(node.hosting.read_range(id, offset, len))
    }

    fn have_chunks(&self, owner: &MemberId, ids: &[ChunkId]) -> Result<Vec<bool>, BackendError> {
        let hosted = self.node()?.hosting.hosted(&owner.to_string())?;
        Ok(ids
            .iter()
            .map(|id| hosted.chunks.has(id).unwrap_or(false))
            .collect())
    }

    fn list_hosted(
        &self,
        owner: &MemberId,
        after: Option<&ChunkId>,
        limit: usize,
    ) -> Result<(Vec<ChunkId>, bool), BackendError> {
        self.node()?
            .hosting
            .hosted(&owner.to_string())?
            .list(after, limit)
    }

    fn drop_hosted(&self, owner: &MemberId, ids: &[ChunkId]) -> Result<usize, BackendError> {
        self.node()?
            .hosting
            .hosted(&owner.to_string())?
            .drop_chunks(ids)
    }

    fn drop_space(&self, owner: &MemberId, space: &SpaceId) -> Result<(), BackendError> {
        self.node()?
            .hosting
            .hosted(&owner.to_string())?
            .heads
            .remove_space(space)
            .map_err(internal)
    }

    fn prove_chunk(
        &self,
        owner: &MemberId,
        id: &ChunkId,
        nonce: &[u8; 32],
        offset: u64,
        len: u32,
    ) -> Result<Option<amana_crypto::Hash>, BackendError> {
        self.node()?
            .hosting
            .hosted(&owner.to_string())?
            .prove(id, nonce, offset, len)
    }

    fn put_chunk_part(
        &self,
        owner: &MemberId,
        id: ChunkId,
        total: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<PutProgress, BackendError> {
        self.node()?
            .hosting
            .put_chunk_part(&owner.to_string(), id, total, offset, bytes)
    }

    fn head_tip(
        &self,
        owner: &MemberId,
        space: &SpaceId,
    ) -> Result<Option<(u64, Hash)>, BackendError> {
        let hosted = self.node()?.hosting.hosted(&owner.to_string())?;
        Ok(hosted
            .heads
            .latest(space)
            .map_err(internal)?
            .map(|h| (h.body.seq, h.hash())))
    }

    fn heads_after(
        &self,
        space: &SpaceId,
        after_seq: Option<u64>,
        limit: usize,
    ) -> Result<Vec<amana_library::Head>, BackendError> {
        let node = self.node()?;
        let mut history = node.heads.history(space).map_err(internal)?;
        if history.is_empty() {
            if let Some(hosted) = node.hosting.heads_for(space) {
                history = hosted.heads.history(space).map_err(internal)?;
            }
        }
        Ok(history
            .into_iter()
            .filter(|h| after_seq.is_none_or(|s| h.body.seq > s))
            .take(limit)
            .collect())
    }

    fn put_heads(
        &self,
        owner: &MemberId,
        heads: &[amana_library::Head],
    ) -> Result<(), BackendError> {
        self.node()?.hosting.put_heads(&owner.to_string(), heads)
    }

    fn roster(&self, community: &CommunityId) -> Result<Vec<CommunityUpdate>, BackendError> {
        self.node()?
            .roster_updates(community)
            .ok_or(BackendError::NotAuthorized)
    }

    fn apply_roster(
        &self,
        community: &CommunityId,
        updates: Vec<CommunityUpdate>,
    ) -> Result<(usize, usize), BackendError> {
        self.node()?
            .apply_roster_updates(community, updates)
            .map_err(internal)
    }

    fn hosting_status(&self, owner: &MemberId) -> (u64, u64) {
        match self.node() {
            Ok(node) => node.hosting.status(&owner.to_string()),
            Err(_) => (0, 0),
        }
    }
}

//! A fake node: an in-memory `Backend` with a real identity, real communities and real
//! certificates. Faithful enough to exercise the network's whole access policy.
#![allow(dead_code)]

use std::{
    collections::{BTreeSet, HashMap},
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use amana_community::{Community, CommunityId, CommunityUpdate};
use amana_crypto::Hash;
use amana_identity::{DeviceCert, DeviceId, DeviceIdentity, MemberId, MemberIdentity, MemberSeed};
use amana_library::{Head, HeadStore, MemoryHeadStore, SpaceId};
use amana_net::{
    AuthError, Backend, BackendError, Hello, Network, NetworkConfig, PeerAccess, PutProgress,
    Timeouts,
};
use amana_shared_kernel::{Clock, SystemClock};
use amana_storage::{ChunkId, ChunkStore, MemoryChunkStore};

pub struct FakeNode {
    pub member: MemberIdentity,
    pub device: DeviceIdentity,
    pub device_cert: Mutex<DeviceCert>,
    pub communities: Mutex<Vec<Community>>,
    /// Members who read my spaces (granted shares).
    pub my_readers: Mutex<BTreeSet<MemberId>>,
    /// Spaces I own, readable by my readers.
    pub my_spaces: Mutex<BTreeSet<SpaceId>>,
    /// Owners of the spaces I read (received shares).
    pub reads_from: Mutex<BTreeSet<MemberId>>,
    /// Accepts anyone (malicious server, to test client-side verification).
    pub lenient: AtomicBool,
    /// Replaces my opening message (spoofing, for tests).
    pub hello_override: Mutex<Option<Hello>>,
    pub chunks: MemoryChunkStore,
    pub heads: MemoryHeadStore,
    /// Hosting: bytes used per owner.
    pub hosted: Mutex<HashMap<MemberId, u64>>,
    /// Hosting: chunks and spaces entrusted by each owner.
    pub hosted_chunks: Mutex<HashMap<MemberId, BTreeSet<ChunkId>>>,
    pub hosted_spaces: Mutex<HashMap<MemberId, BTreeSet<SpaceId>>>,
    /// Delays each piece read by this many milliseconds (stalled server).
    pub stall_ms: AtomicU64,
    /// Log of requested pieces: (offset, length).
    pub range_log: Mutex<Vec<(u64, usize)>>,
    /// Log of uploaded pieces: (offset, length), empty probes included.
    pub put_log: Mutex<Vec<(u64, usize)>>,
    /// Corrupts the served bytes (lying peer).
    pub corrupt_chunks: AtomicBool,
    /// Uploads in progress (pieces already received).
    pub partials: Mutex<HashMap<(MemberId, ChunkId), Vec<u8>>>,
    pub quota: u64,
    clock: SystemClock,
}

impl FakeNode {
    pub fn new() -> Arc<Self> {
        Self::with_quota(1024 * 1024)
    }

    pub fn with_quota(quota: u64) -> Arc<Self> {
        let member = MemberSeed::generate().identity();
        let device = DeviceIdentity::generate();
        let cert = member
            .certify_device(device.id(), "test", SystemClock.now(), None)
            .unwrap();
        Arc::new(Self {
            member,
            device,
            device_cert: Mutex::new(cert),
            communities: Mutex::default(),
            my_readers: Mutex::default(),
            my_spaces: Mutex::default(),
            reads_from: Mutex::default(),
            lenient: AtomicBool::new(false),
            hello_override: Mutex::new(None),
            chunks: MemoryChunkStore::new(),
            heads: MemoryHeadStore::new(),
            hosted: Mutex::default(),
            hosted_chunks: Mutex::default(),
            hosted_spaces: Mutex::default(),
            stall_ms: AtomicU64::new(0),
            range_log: Mutex::default(),
            put_log: Mutex::default(),
            corrupt_chunks: AtomicBool::new(false),
            partials: Mutex::default(),
            quota,
            clock: SystemClock,
        })
    }

    pub fn device_id(&self) -> amana_identity::DeviceId {
        self.device.id()
    }

    pub fn id(&self) -> MemberId {
        self.member.id()
    }

    pub async fn start(self: &Arc<Self>) -> Network {
        self.start_with(Timeouts::default()).await
    }

    pub async fn start_with(self: &Arc<Self>, timeouts: Timeouts) -> Network {
        self.start_on(SocketAddr::from(([127, 0, 0, 1], 0)), timeouts)
            .await
    }

    /// Listens on IPv6 loopback only: this node can only reach an IPv4 node through a gateway
    /// (see `Proxy::bridge`).
    pub async fn start_v6(self: &Arc<Self>, timeouts: Timeouts) -> Network {
        self.start_on("[::1]:0".parse().unwrap(), timeouts).await
    }

    /// Like `start`, with a remote control handler.
    pub async fn start_controlled(
        self: &Arc<Self>,
        handler: Arc<dyn amana_net::ControlHandler>,
    ) -> Network {
        let mut config = NetworkConfig::new(*self.device.expose_seed());
        config.listen = vec![SocketAddr::from(([127, 0, 0, 1], 0))];
        config.portmap = false;
        config.control = Some(amana_net::ControlHook(handler));
        Network::start(config, self.clone()).await.unwrap()
    }

    /// Like `start`, serving the route directory with `handler`.
    pub async fn start_directory(
        self: &Arc<Self>,
        handler: Arc<dyn amana_net::DirectoryHandler>,
    ) -> Network {
        let mut config = NetworkConfig::new(*self.device.expose_seed());
        config.listen = vec![SocketAddr::from(([127, 0, 0, 1], 0))];
        config.portmap = false;
        config.directory = Some(amana_net::DirectoryHook(handler));
        Network::start(config, self.clone()).await.unwrap()
    }

    /// Like `start_with`/`start_v6`, with a relay.
    pub async fn start_relayed(
        self: &Arc<Self>,
        v6: bool,
        timeouts: Timeouts,
        relay: amana_net::RelaySettings,
    ) -> Network {
        let listen = if v6 {
            "[::1]:0".parse().unwrap()
        } else {
            SocketAddr::from(([127, 0, 0, 1], 0))
        };
        self.start_config(listen, timeouts, Some(relay)).await
    }

    async fn start_on(self: &Arc<Self>, listen: SocketAddr, timeouts: Timeouts) -> Network {
        self.start_config(listen, timeouts, None).await
    }

    async fn start_config(
        self: &Arc<Self>,
        listen: SocketAddr,
        timeouts: Timeouts,
        relay: Option<amana_net::RelaySettings>,
    ) -> Network {
        let mut config = NetworkConfig::new(*self.device.expose_seed());
        config.listen = vec![listen];
        config.timeouts = timeouts;
        config.relay = relay;
        // Tests do not hit the real router on the local network.
        config.portmap = false;
        if std::env::var("AMANA_TEST_CONGESTION").as_deref() == Ok("cubic") {
            config.congestion = amana_net::Congestion::Cubic;
        }
        Network::start(config, self.clone()).await.unwrap()
    }

    /// Founds a community and admits the `others` (they receive the full community).
    pub fn found_family(self: &Arc<Self>, others: &[&Arc<FakeNode>]) {
        let now = self.clock.now();
        let mut mine = Community::found(&self.member, "Family", now).unwrap();
        for other in others {
            let inv = mine.invite(&self.member, now, 3600).unwrap();
            let req = amana_community::JoinRequest::new(&inv, &other.member).unwrap();
            let cert = mine.admit(&self.member, &req, now).unwrap();
            let theirs = Community::join(&inv, cert, &other.member, now).unwrap();
            other.communities.lock().unwrap().push(theirs);
        }
        self.communities.lock().unwrap().push(mine);
    }

    pub fn apply_roster_for_test(
        &self,
        community: &CommunityId,
        updates: Vec<CommunityUpdate>,
    ) -> (usize, usize) {
        Backend::apply_roster(self, community, updates).unwrap()
    }

    fn memberships(&self) -> Vec<amana_community::MembershipCert> {
        self.communities
            .lock()
            .unwrap()
            .iter()
            .filter_map(|c| c.certificate_of(&self.member.id()).cloned())
            .collect()
    }
}

impl Backend for FakeNode {
    fn hello(&self) -> Hello {
        if let Some(h) = self.hello_override.lock().unwrap().clone() {
            return h;
        }
        Hello::new(self.device_cert.lock().unwrap().clone(), self.memberships())
    }

    fn authorize(&self, remote: &DeviceId, hello: &Hello) -> Result<PeerAccess, AuthError> {
        let now = self.clock.now();
        hello
            .device
            .verify(now)
            .map_err(|_| AuthError::InvalidDeviceCert)?;
        if hello.device.body.device != *remote {
            return Err(AuthError::DeviceMismatch);
        }
        let member = hello.device.body.member;
        let mut shared = Vec::new();
        for community in self.communities.lock().unwrap().iter() {
            for cert in &hello.memberships {
                if cert.body.member == member
                    && cert.body.community == community.id()
                    && community.authorize_peer(cert, now).is_ok()
                {
                    shared.push(community.id());
                }
            }
        }
        let reads_my_spaces = self.my_readers.lock().unwrap().contains(&member);
        let owns_spaces_i_read = self.reads_from.lock().unwrap().contains(&member);
        if shared.is_empty()
            && !reads_my_spaces
            && !owns_spaces_i_read
            && !self.lenient.load(Ordering::SeqCst)
        {
            return Err(AuthError::NotAuthorized);
        }
        Ok(PeerAccess {
            member,
            device: *remote,
            communities: shared,
            reads_my_spaces,
            owns_spaces_i_read,
            same_member: false,
        })
    }

    fn revalidate(&self, access: &PeerAccess) -> bool {
        let now = self.clock.now();
        let communities = self.communities.lock().unwrap();
        let still_member = access.communities.iter().any(|id| {
            communities
                .iter()
                .any(|c| c.id() == *id && !c.is_revoked(&access.member, now))
        });
        still_member
            || self.lenient.load(Ordering::SeqCst)
            || (access.reads_my_spaces && self.my_readers.lock().unwrap().contains(&access.member))
            || (access.owns_spaces_i_read
                && self.reads_from.lock().unwrap().contains(&access.member))
    }

    fn may_read_space(&self, access: &PeerAccess, space: &SpaceId) -> bool {
        access.is_community_member() || self.my_spaces.lock().unwrap().contains(space)
    }

    fn get_chunk(&self, id: &ChunkId) -> Result<Option<Vec<u8>>, BackendError> {
        match self.chunks.get(id) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(amana_storage::StorageError::NotFound(_)) => Ok(None),
            Err(e) => Err(BackendError::Internal(e.to_string())),
        }
    }

    fn get_chunk_range(
        &self,
        id: &ChunkId,
        offset: u64,
        len: usize,
    ) -> Result<Option<(u64, Vec<u8>)>, BackendError> {
        self.range_log.lock().unwrap().push((offset, len));
        let stall = self.stall_ms.load(Ordering::SeqCst);
        if stall > 0 {
            std::thread::sleep(std::time::Duration::from_millis(stall));
        }
        let Some(bytes) = self.get_chunk(id)? else {
            return Ok(None);
        };
        let total = bytes.len() as u64;
        let start = (offset as usize).min(bytes.len());
        let end = start.saturating_add(len).min(bytes.len());
        let mut part = bytes[start..end].to_vec();
        if self.corrupt_chunks.load(Ordering::SeqCst) && !part.is_empty() {
            part[0] ^= 0xFF;
        }
        Ok(Some((total, part)))
    }

    fn have_chunks(&self, owner: &MemberId, ids: &[ChunkId]) -> Result<Vec<bool>, BackendError> {
        let hosted = self.hosted_chunks.lock().unwrap();
        let mine = hosted.get(owner);
        Ok(ids
            .iter()
            .map(|id| mine.is_some_and(|set| set.contains(id)))
            .collect())
    }

    fn list_hosted(
        &self,
        owner: &MemberId,
        after: Option<&ChunkId>,
        limit: usize,
    ) -> Result<(Vec<ChunkId>, bool), BackendError> {
        let hosted = self.hosted_chunks.lock().unwrap();
        let all: Vec<ChunkId> = hosted
            .get(owner)
            .map(|set| {
                set.iter()
                    .filter(|id| after.is_none_or(|a| *id > a))
                    .copied()
                    .collect()
            })
            .unwrap_or_default();
        let more = all.len() > limit;
        Ok((all.into_iter().take(limit).collect(), more))
    }

    fn drop_space(&self, owner: &MemberId, space: &SpaceId) -> Result<(), BackendError> {
        if let Some(set) = self.hosted_spaces.lock().unwrap().get_mut(owner) {
            set.remove(space);
        }
        Ok(())
    }

    fn drop_hosted(&self, owner: &MemberId, ids: &[ChunkId]) -> Result<usize, BackendError> {
        let mut hosted = self.hosted_chunks.lock().unwrap();
        let Some(set) = hosted.get_mut(owner) else {
            return Ok(0);
        };
        let mut n = 0;
        for id in ids {
            if set.remove(id) {
                let _ = self.chunks.delete(id);
                n += 1;
            }
        }
        Ok(n)
    }

    fn prove_chunk(
        &self,
        owner: &MemberId,
        id: &ChunkId,
        nonce: &[u8; 32],
        offset: u64,
        len: u32,
    ) -> Result<Option<amana_crypto::Hash>, BackendError> {
        let hosted = self
            .hosted_chunks
            .lock()
            .unwrap()
            .get(owner)
            .is_some_and(|set| set.contains(id));
        if !hosted {
            return Ok(None);
        }
        let Ok(bytes) = self.chunks.get(id) else {
            return Ok(None);
        };
        let end = offset
            .checked_add(len as u64)
            .filter(|end| *end <= bytes.len() as u64)
            .ok_or_else(|| BackendError::Invalid("window outside the chunk".into()))?;
        Ok(Some(amana_net::challenge_proof(
            nonce,
            id,
            offset,
            &bytes[offset as usize..end as usize],
        )))
    }

    fn put_chunk_part(
        &self,
        owner: &MemberId,
        id: ChunkId,
        total: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<PutProgress, BackendError> {
        self.put_log.lock().unwrap().push((offset, bytes.len()));
        let already = self
            .hosted_chunks
            .lock()
            .unwrap()
            .get(owner)
            .is_some_and(|set| set.contains(&id));
        if already {
            return Ok(PutProgress {
                next_offset: total,
                complete: true,
                newly: false,
            });
        }
        let mut partials = self.partials.lock().unwrap();
        if !partials.contains_key(&(*owner, id)) {
            let used = self.hosted.lock().unwrap().get(owner).copied().unwrap_or(0);
            if used + total > self.quota {
                return Err(BackendError::QuotaExceeded {
                    used,
                    quota: self.quota,
                });
            }
        }
        let partial = partials.entry((*owner, id)).or_default();
        let have = partial.len() as u64;
        if offset != have {
            // Resume: say where we currently are.
            return Ok(PutProgress {
                next_offset: have,
                complete: false,
                newly: false,
            });
        }
        partial.extend_from_slice(bytes);
        if (partial.len() as u64) < total {
            return Ok(PutProgress {
                next_offset: partial.len() as u64,
                complete: false,
                newly: false,
            });
        }
        let complete = partials.remove(&(*owner, id)).unwrap();
        if !id.matches(&complete) {
            return Err(BackendError::Invalid(
                "the bytes do not match the identifier".into(),
            ));
        }
        self.chunks
            .put(id, &complete)
            .map_err(|e| BackendError::Invalid(e.to_string()))?;
        self.hosted_chunks
            .lock()
            .unwrap()
            .entry(*owner)
            .or_default()
            .insert(id);
        *self.hosted.lock().unwrap().entry(*owner).or_insert(0) += total;
        Ok(PutProgress {
            next_offset: total,
            complete: true,
            newly: true,
        })
    }

    fn head_tip(
        &self,
        owner: &MemberId,
        space: &SpaceId,
    ) -> Result<Option<(u64, Hash)>, BackendError> {
        let hosts_it = self
            .hosted_spaces
            .lock()
            .unwrap()
            .get(owner)
            .is_some_and(|set| set.contains(space));
        if !hosts_it {
            return Ok(None);
        }
        Ok(self
            .heads
            .latest(space)
            .map_err(|e| BackendError::Internal(e.to_string()))?
            .map(|h| (h.body.seq, h.hash())))
    }

    fn heads_after(
        &self,
        space: &SpaceId,
        after_seq: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Head>, BackendError> {
        Ok(self
            .heads
            .history(space)
            .map_err(|e| BackendError::Internal(e.to_string()))?
            .into_iter()
            .filter(|h| after_seq.is_none_or(|s| h.body.seq > s))
            .take(limit)
            .collect())
    }

    fn put_heads(&self, owner: &MemberId, heads: &[Head]) -> Result<(), BackendError> {
        for head in heads {
            self.hosted_spaces
                .lock()
                .unwrap()
                .entry(*owner)
                .or_default()
                .insert(head.body.space);
            // Already known: no effect.
            if self
                .heads
                .get(&head.body.space, &head.hash())
                .ok()
                .flatten()
                .is_some()
            {
                continue;
            }
            self.heads
                .append(head)
                .map_err(|_| BackendError::Conflict)?;
        }
        Ok(())
    }

    fn roster(&self, community: &CommunityId) -> Result<Vec<CommunityUpdate>, BackendError> {
        self.communities
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.id() == *community)
            .map(|c| c.export_updates())
            .ok_or(BackendError::NotAuthorized)
    }

    fn apply_roster(
        &self,
        community: &CommunityId,
        updates: Vec<CommunityUpdate>,
    ) -> Result<(usize, usize), BackendError> {
        let mut communities = self.communities.lock().unwrap();
        let c = communities
            .iter_mut()
            .find(|c| c.id() == *community)
            .ok_or(BackendError::NotAuthorized)?;
        let report = c.apply_many(updates, self.clock.now());
        Ok((report.applied, report.rejected.len()))
    }

    fn hosting_status(&self, owner: &MemberId) -> (u64, u64) {
        (
            self.hosted.lock().unwrap().get(owner).copied().unwrap_or(0),
            self.quota,
        )
    }
}

/// A local relay over plain HTTP (peer traffic stays end-to-end encrypted).
pub async fn local_relay() -> (iroh_relay::server::Server, String) {
    let mut relay = iroh_relay::server::testing::relay_config();
    relay.tls = None;
    let mut config = iroh_relay::server::ServerConfig::default();
    config.relay = Some(relay);
    let server = iroh_relay::server::Server::spawn(config).await.unwrap();
    let url = format!("http://{}", server.http_addr().unwrap());
    (server, url)
}

/// Local relay over plain HTTP on a fixed port (to restart it at the same address).
pub async fn local_relay_on(port: u16) -> iroh_relay::server::Server {
    let mut relay = iroh_relay::server::testing::relay_config();
    relay.tls = None;
    relay.http_bind_addr = ([127, 0, 0, 1], port).into();
    let mut config = iroh_relay::server::ServerConfig::default();
    config.relay = Some(relay);
    iroh_relay::server::Server::spawn(config).await.unwrap()
}

/// Incompressible pseudo-random data (encryption output is not compressible either). Seeds
/// `2k` and `2k+1` yield the same bytes.
pub fn blob(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

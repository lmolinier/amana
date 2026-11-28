//! The client as a (silent) member of the swarm.
//!
//! It asks, it never answers: every request a peer could send it is refused. Its trust in a
//! peer comes from the node: the peers listed in the [`Session`] are vouched for, and each must
//! still prove, with a valid device certificate, that the transport key it connected with is
//! the one the certificate names.

use std::{
    collections::HashSet,
    sync::RwLock,
    time::{SystemTime, UNIX_EPOCH},
};

use amana_community::CommunityId;
use amana_crypto::Hash;
use amana_identity::{DeviceId, MemberId, MemberSeed};
use amana_library::{Head, SpaceId};
use amana_net::{AuthError, Backend, BackendError, Hello, PeerAccess, PutProgress};
use amana_remote::Session;
use amana_shared_kernel::Timestamp;
use amana_storage::ChunkId;

pub(crate) struct ClientBackend {
    state: RwLock<State>,
}

struct State {
    hello: Hello,
    member: Option<MemberId>,
    vouched: HashSet<DeviceId>,
}

fn now() -> Timestamp {
    Timestamp::from_secs(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
}

impl ClientBackend {
    pub(crate) fn new(device: DeviceId) -> Self {
        // Until the node hands out a certificate, say nothing true: a throwaway member vouches
        // for this device for a minute. No peer accepts it, and no peer is contacted before the
        // real certificate is installed.
        let placeholder = MemberSeed::generate()
            .identity()
            .certify_device(device, "unenrolled", now(), Some(60))
            .expect("valid placeholder certificate");
        Self {
            state: RwLock::new(State {
                hello: Hello::new(placeholder, Vec::new()),
                member: None,
                vouched: HashSet::new(),
            }),
        }
    }

    /// Adopts the certificate and the vouched peers of a session.
    pub(crate) fn install(&self, session: &Session) {
        let vouched = session
            .peers
            .iter()
            .filter_map(|p| {
                let bytes = hex::decode(&p.device).ok()?;
                Some(DeviceId::from_bytes(<[u8; 32]>::try_from(bytes).ok()?))
            })
            .collect();
        let mut state = self.state.write().expect("client state");
        state.member = Some(session.device_cert.body.member);
        state.hello = Hello::new(session.device_cert.clone(), session.memberships.clone());
        state.vouched = vouched;
    }
}

const REFUSED: BackendError = BackendError::NotAuthorized;

impl Backend for ClientBackend {
    fn hello(&self) -> Hello {
        self.state.read().expect("client state").hello.clone()
    }

    fn authorize(&self, remote: &DeviceId, hello: &Hello) -> Result<PeerAccess, AuthError> {
        if hello.version != amana_net::wire::PROTOCOL_VERSION {
            return Err(AuthError::UnsupportedVersion(hello.version));
        }
        hello
            .device
            .verify(now())
            .map_err(|_| AuthError::InvalidDeviceCert)?;
        if hello.device.body.device != *remote {
            return Err(AuthError::DeviceMismatch);
        }
        let state = self.state.read().expect("client state");
        if !state.vouched.contains(remote) {
            return Err(AuthError::NotAuthorized);
        }
        let member = hello.device.body.member;
        Ok(PeerAccess {
            member,
            device: *remote,
            communities: Vec::new(),
            reads_my_spaces: false,
            // The node vouches for this peer: we may ask it for chunks.
            owns_spaces_i_read: true,
            same_member: state.member == Some(member),
        })
    }

    fn revalidate(&self, access: &PeerAccess) -> bool {
        self.state
            .read()
            .expect("client state")
            .vouched
            .contains(&access.device)
    }

    fn may_read_space(&self, _: &PeerAccess, _: &SpaceId) -> bool {
        false
    }
    fn get_chunk(&self, _: &ChunkId) -> Result<Option<Vec<u8>>, BackendError> {
        Err(REFUSED)
    }
    fn get_chunk_range(
        &self,
        _: &ChunkId,
        _: u64,
        _: usize,
    ) -> Result<Option<(u64, Vec<u8>)>, BackendError> {
        Err(REFUSED)
    }
    fn have_chunks(&self, _: &MemberId, _: &[ChunkId]) -> Result<Vec<bool>, BackendError> {
        Err(REFUSED)
    }
    fn list_hosted(
        &self,
        _: &MemberId,
        _: Option<&ChunkId>,
        _: usize,
    ) -> Result<(Vec<ChunkId>, bool), BackendError> {
        Err(REFUSED)
    }
    fn drop_hosted(&self, _: &MemberId, _: &[ChunkId]) -> Result<usize, BackendError> {
        Err(REFUSED)
    }
    fn prove_chunk(
        &self,
        _: &MemberId,
        _: &ChunkId,
        _: &[u8; 32],
        _: u64,
        _: u32,
    ) -> Result<Option<Hash>, BackendError> {
        Err(REFUSED)
    }
    fn put_chunk_part(
        &self,
        _: &MemberId,
        _: ChunkId,
        _: u64,
        _: u64,
        _: &[u8],
    ) -> Result<PutProgress, BackendError> {
        Err(REFUSED)
    }
    fn head_tip(&self, _: &MemberId, _: &SpaceId) -> Result<Option<(u64, Hash)>, BackendError> {
        Err(REFUSED)
    }
    fn heads_after(
        &self,
        _: &SpaceId,
        _: Option<u64>,
        _: usize,
    ) -> Result<Vec<Head>, BackendError> {
        Err(REFUSED)
    }
    fn put_heads(&self, _: &MemberId, _: &[Head]) -> Result<(), BackendError> {
        Err(REFUSED)
    }
    fn roster(
        &self,
        _: &CommunityId,
    ) -> Result<Vec<amana_community::CommunityUpdate>, BackendError> {
        Err(REFUSED)
    }
    fn apply_roster(
        &self,
        _: &CommunityId,
        _: Vec<amana_community::CommunityUpdate>,
    ) -> Result<(usize, usize), BackendError> {
        Err(REFUSED)
    }
    fn hosting_status(&self, _: &MemberId) -> (u64, u64) {
        (0, 0)
    }
}

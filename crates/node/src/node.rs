use amana_shared_kernel::{LockExt, RwLockExt};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{atomic::AtomicUsize, Arc, Mutex, MutexGuard, RwLock, RwLockWriteGuard},
};

use amana_community::{Community, CommunityUpdate, Invitation, JoinRequest, MembershipCert, Role};
use amana_crypto::{aead, SymmetricKey};
use amana_identity::{
    DeviceCert, DeviceId, DeviceIdentity, MemberId, MemberIdentity, MemberPublic, MemberSeed,
};
use amana_library::{ChunkingConfig, Grant, HeadStore, HistoryAccess, Library, Space, SpaceId};
use amana_net::EndpointAddr;
use amana_shared_kernel::{canonical, Clock, SystemClock};
use amana_storage::ChunkStore;
use amana_store_fs::private::{create_private_dir, write_atomic_private};
use amana_store_fs::FsChunkStore;
use serde::{Deserialize, Serialize};

use crate::{
    dto::{
        CommunitySummary, EntryDto, FileSummary, IdentityInfo, ImportReport, JoinInfo, JoinStarted,
        MemberDto, ReaderDto, RegrantDto, ShareInfo, SpaceSummary, StatusInfo, TokenInfo,
        VersionDto, {entry_detail, entry_dto, file_summary, space_summary, version_dto},
    },
    fs_heads::FsHeadStore,
    hooks::FileEvent,
    hosting::{HostingRegistry, DEFAULT_HOSTING_QUOTA},
    netnode::NetState,
    netstore::NetChunkStore,
    tokens::{self, Kind},
    vault::{self, KdfParams},
    NodeError,
};

pub(crate) const VAULT_FILE: &str = "identity.vault";
const CHUNKS_DIR: &str = "chunks";
const HEADS_DIR: &str = "heads";
const STATE_DIR: &str = "state";
const STATE_FILE: &str = "state.bin";
const LOCK_FILE: &str = "lock";
const HOSTED_DIR: &str = "hosted";
const DEFAULT_REPLICATION_FACTOR: usize = 2;
const STATE_LABEL: &str = "state";
const STATE_AAD: &[u8] = b"amana/v1/node-state";
const MAX_NAME_CHARS: usize = 64;
/// Files one upload may put in a single version.
const MAX_FILES_PER_VERSION: usize = 1000;
/// What an upload holds while its file is cut into chunks: the chunk being read, and its encrypted
/// copy (twice the largest chunk), reserved from the memory pool of the process so that many uploads
/// at once cannot fill the machine.
const INGEST_MEMORY: u64 = 8 * 1024 * 1024;
const MIN_INVITATION_SECS: u64 = 60;
const MAX_INVITATION_SECS: u64 = 30 * 24 * 3600;
const MAX_ROSTER_UPDATES: usize = 10_000;
const MIN_MEMBER_PREFIX: usize = 8;

/// Local state of the node, encrypted at rest with a key derived from the seed.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct State {
    pub(crate) spaces: BTreeMap<String, Space>,
    pub(crate) communities: Vec<Community>,
    /// Accepted invitations awaiting the administrator's certificate.
    /// **Contain the invitation's secret token.**
    pub(crate) pending_joins: Vec<Invitation>,
    /// Seed of **this device's** key: its network identity. **Secret.**
    pub(crate) device_seed: Option<[u8; 32]>,
    pub(crate) device_cert: Option<DeviceCert>,
    /// Peers to connect to.
    pub(crate) peers: Vec<PeerRecord>,
}

/// A registered peer: its network address and a display name.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PeerRecord {
    pub(crate) addr: EndpointAddr,
    pub(crate) label: String,
}

/// An Amana node: the member's identity, their spaces, their communities, and their data.
///
/// ```text
/// <directory>/
/// ├─ identity.vault   seed encrypted by the passphrase (Argon2id)
/// ├─ state/state.bin  spaces and communities, encrypted (key derived from the seed)
/// ├─ chunks/          encrypted chunks
/// ├─ heads/           signed versions of each space
/// └─ lock             lock: one process at a time
/// ```
///
/// A `Node` holds the directory lock for as long as it exists.
pub struct Node {
    dir: PathBuf,
    pub(crate) identity: MemberIdentity,
    state_key: SymmetricKey,
    pub(crate) state: Mutex<State>,
    /// Numbers the states handed to `persist` (taken under the state lock, so in the order of the
    /// changes), and the number of the last one on disk: see `persist`.
    persist_seq: std::sync::atomic::AtomicU64,
    persisted: Mutex<u64>,
    /// Serializes the publication of a version: one writer per space, hence no internal conflict.
    /// Held for a short time only (never while waiting for a client).
    write_lock: Mutex<()>,
    /// Uploads in progress hold it shared while they store their chunks, before they publish them;
    /// what must not run meanwhile (garbage collection would delete those chunks, as long as no
    /// version refers to them) holds it exclusively: see `exclusive_guard`. Always taken before
    /// `write_lock`.
    ingest_gate: RwLock<()>,
    pub(crate) heads: Arc<FsHeadStore>,
    pub(crate) library: Library,
    pub(crate) clock: Arc<dyn Clock>,
    /// Network identity of this device and its certificate (signed by the member).
    pub(crate) device: DeviceIdentity,
    pub(crate) device_cert: DeviceCert,
    /// Local storage, without network: what we serve to peers.
    pub(crate) local_chunks: Arc<FsChunkStore>,
    /// Storage as seen by the library: local first, then peers.
    pub(crate) net_store: Arc<NetChunkStore>,
    /// What we host for other members.
    pub(crate) hosting: HostingRegistry,
    pub(crate) replication_factor: AtomicUsize,
    pub(crate) net: RwLock<Option<Arc<NetState>>>,
    /// Device keys authorized to use the remote control channel.
    pub(crate) remote_clients: Mutex<Vec<crate::dto::RemoteClientInfo>>,
    /// Disk I/O budget of background tasks, and their persistent state.
    pub(crate) retention: Mutex<crate::retention::RetentionPolicy>,
    /// What retention keeps of each of our spaces, brought up to date version by version.
    pub(crate) reachable: Mutex<HashMap<SpaceId, Arc<Mutex<amana_library::ReachableIndex>>>>,
    pub(crate) budget: Arc<crate::budget::DiskBudget>,
    pub(crate) maint: Mutex<crate::maintenance::MaintenanceFile>,
    pub(crate) maint_tx: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    /// Queue of the hooks (see `hooks`): set once they are started.
    pub(crate) hooks_tx: Mutex<Option<std::sync::mpsc::Sender<crate::hooks::FileEvent>>>,
    /// The hooks running on this node: asked where their work stands.
    pub(crate) hooks: Mutex<Vec<Arc<dyn crate::hooks::Hook>>>,
    pub(crate) maint_stop: Arc<std::sync::atomic::AtomicBool>,
    /// Consecutive audits in which a host was caught failing (per member).
    pub(crate) host_strikes: Mutex<HashMap<MemberId, u32>>,
    /// Pairing codes waiting to be used (on the administrator's node, for every account).
    pub(crate) pairings: crate::pairing::Pairings,
    /// Failed logins of devices that claim an account with its passphrase.
    pub(crate) login_attempts: crate::attempts::Attempts,
    /// The seed this node was opened with, wiped when it is dropped: what a device slot seals.
    /// The identity's keys, which are derived from it, are in memory all the same.
    pub(crate) seed: Option<MemberSeed>,
    /// Other accounts of this daemon (set on the administrator's node only).
    pub(crate) accounts: std::sync::OnceLock<Arc<crate::accounts::Accounts>>,
    /// Quotas: own storage, hosting for others.
    pub(crate) quotas: Mutex<crate::quota::QuotaPolicy>,
    /// Bytes stored for ourselves, measured at most every few seconds (scanning is costly).
    pub(crate) stored: Mutex<Option<(std::time::Instant, u64)>>,
    /// Default hosting quota when the policy sets none (`--hosting-quota-gib`).
    pub(crate) hosting_default: std::sync::atomic::AtomicU64,
    /// Writes refused for lack of storage quota.
    pub(crate) refused_storage: Arc<std::sync::atomic::AtomicU64>,
    /// The hosting pool is shared with other accounts: its limits are the administrator's.
    pub(crate) shared_pool: std::sync::atomic::AtomicBool,
    /// Rate limits and time windows.
    pub(crate) policy: Mutex<crate::schedule::BandwidthPolicy>,
    pub(crate) time_source: Mutex<crate::limits::TimeSource>,
    /// What each host is known to have of each of our spaces (avoids re-scanning everything).
    pub(crate) replicated: Mutex<HashMap<(DeviceId, SpaceId), crate::netnode::Replicated>>,
    _lock: File,
}

impl Node {
    // ----- Lifecycle ------------------------------------------------------------------

    /// Does a node exist in this directory?
    pub fn is_initialized(dir: &Path) -> bool {
        dir.join(VAULT_FILE).is_file()
    }

    /// Creates a new node. Returns the node and the **24-word recovery phrase**,
    /// to be shown to the user only once.
    pub fn init(dir: &Path, passphrase: &str, kdf: KdfParams) -> Result<(Node, String), NodeError> {
        vault::validate_passphrase(passphrase)?;
        create_private_dir(dir)?;
        let lock = acquire_lock(dir)?;
        if Self::is_initialized(dir) {
            return Err(NodeError::AlreadyInitialized);
        }
        let seed = MemberSeed::generate();
        let mnemonic = seed.to_mnemonic();
        write_atomic_private(
            &dir.join(VAULT_FILE),
            &vault::seal_seed(&seed, passphrase, kdf)?,
        )?;
        let mut node = Self::build(dir, seed.identity(), lock)?;
        node.seed = Some(seed);
        Ok((node, mnemonic))
    }

    /// Recreates a node from the recovery phrase (new device, lost device).
    ///
    /// Spaces whose versions are already present in this directory are
    /// found again automatically (their keys derive from the identity). Their names, which only
    /// live in the local state, are replaced by `recovered-<id>`.
    pub fn recover(
        dir: &Path,
        mnemonic: &str,
        passphrase: &str,
        kdf: KdfParams,
    ) -> Result<Node, NodeError> {
        vault::validate_passphrase(passphrase)?;
        let seed = MemberSeed::from_mnemonic(mnemonic)?;
        create_private_dir(dir)?;
        let lock = acquire_lock(dir)?;
        if Self::is_initialized(dir) {
            return Err(NodeError::AlreadyInitialized);
        }
        write_atomic_private(
            &dir.join(VAULT_FILE),
            &vault::seal_seed(&seed, passphrase, kdf)?,
        )?;
        let mut node = Self::build(dir, seed.identity(), lock)?;
        node.seed = Some(seed);
        node.rediscover_spaces()?;
        Ok(node)
    }

    /// Opens an existing node.
    pub fn open(dir: &Path, passphrase: &str) -> Result<Node, NodeError> {
        let vault_path = dir.join(VAULT_FILE);
        let bytes = match fs::read(&vault_path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(NodeError::NotInitialized)
            }
            Err(e) => return Err(e.into()),
        };
        let lock = acquire_lock(dir)?;
        let seed = vault::open_seed(&bytes, passphrase)?;
        let mut node = Self::build(dir, seed.identity(), lock)?;
        node.seed = Some(seed);
        Ok(node)
    }

    /// Opens an existing node with the secret of a device slot (see [`Node::device_slot_set`])
    /// instead of the passphrase.
    pub(crate) fn open_with_device_secret(
        dir: &Path,
        device: &str,
        secret: &[u8; 32],
    ) -> Result<Node, NodeError> {
        let bytes = match fs::read(Self::device_slot_path(dir, device)) {
            Ok(b) => b,
            // No slot: this device was never given one, or it was revoked.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(NodeError::NotAuthorized)
            }
            Err(e) => return Err(e.into()),
        };
        let lock = acquire_lock(dir)?;
        let seed = vault::open_seed_for_device(&bytes, secret, device)?;
        let mut node = Self::build(dir, seed.identity(), lock)?;
        node.seed = Some(seed);
        Ok(node)
    }

    fn build(dir: &Path, identity: MemberIdentity, lock: File) -> Result<Node, NodeError> {
        create_private_dir(&dir.join(STATE_DIR))?;
        let local_chunks = Arc::new(
            FsChunkStore::open(dir.join(CHUNKS_DIR))
                .map_err(|e| NodeError::Corrupted(format!("chunk storage: {e}")))?,
        );
        let net_store = Arc::new(NetChunkStore::new(local_chunks.clone()));
        let heads = Arc::new(FsHeadStore::open(dir.join(HEADS_DIR))?);
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let library = Library::new(
            net_store.clone() as Arc<dyn ChunkStore>,
            heads.clone() as Arc<dyn HeadStore>,
            clock.clone(),
            ChunkingConfig::default(),
        );
        let state_key = identity.derive_local_key(STATE_LABEL);
        let state_path = dir.join(STATE_DIR).join(STATE_FILE);
        let mut state = Self::load_state(&state_path, &state_key)?;

        // Device identity: created once, then kept encrypted.
        let mut changed = false;
        let device = match state.device_seed {
            Some(seed) => DeviceIdentity::from_seed(seed),
            None => {
                let device = DeviceIdentity::generate();
                state.device_seed = Some(*device.expose_seed());
                changed = true;
                device
            }
        };
        let device_cert = match state
            .device_cert
            .clone()
            .filter(|c| c.body.device == device.id() && c.body.member == identity.id())
        {
            Some(cert) => cert,
            None => {
                let cert = identity.certify_device(device.id(), "node", clock.now(), None)?;
                state.device_cert = Some(cert.clone());
                changed = true;
                cert
            }
        };
        if changed {
            write_state(&state_path, &state_key, &state)?;
        }

        let hosting = HostingRegistry::open(dir.join(HOSTED_DIR), DEFAULT_HOSTING_QUOTA)?;
        let policy = Node::load_policy(dir)?;
        let quotas = Node::load_quotas(dir)?;
        let node = Node {
            dir: dir.to_path_buf(),
            identity,
            state_key,
            state: Mutex::new(state),
            persist_seq: std::sync::atomic::AtomicU64::new(0),
            persisted: Mutex::new(0),
            write_lock: Mutex::new(()),
            ingest_gate: RwLock::new(()),
            heads,
            library,
            clock,
            device,
            device_cert,
            local_chunks,
            net_store,
            hosting,
            replication_factor: AtomicUsize::new(DEFAULT_REPLICATION_FACTOR),
            net: RwLock::new(None),
            remote_clients: Mutex::new(Node::load_remote_clients(dir)?),
            retention: Mutex::new(Node::load_retention(dir)?),
            reachable: Mutex::new(HashMap::new()),
            budget: Arc::new(crate::budget::DiskBudget::new(Node::disk_rate_from(
                &policy,
            ))),
            maint: Mutex::new(Node::load_maintenance(dir)),
            maint_tx: Mutex::new(None),
            hooks_tx: Mutex::new(None),
            hooks: Mutex::new(Vec::new()),
            maint_stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            host_strikes: Mutex::new(HashMap::new()),
            pairings: crate::pairing::Pairings::default(),
            login_attempts: crate::attempts::Attempts::default(),
            seed: None,
            accounts: std::sync::OnceLock::new(),
            quotas: Mutex::new(quotas),
            stored: Mutex::new(None),
            hosting_default: std::sync::atomic::AtomicU64::new(DEFAULT_HOSTING_QUOTA),
            refused_storage: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            shared_pool: std::sync::atomic::AtomicBool::new(false),
            policy: Mutex::new(policy),
            time_source: Mutex::new(crate::limits::system_local_time()),
            replicated: Mutex::new(HashMap::new()),
            _lock: lock,
        };
        node.apply_quotas();
        Ok(node)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    // ----- Identity -------------------------------------------------------------------

    pub fn member_public(&self) -> MemberPublic {
        self.identity.public()
    }

    pub fn status(&self) -> StatusInfo {
        let state = self.state();
        let public = self.identity.public();
        StatusInfo {
            member_id: public.id.to_string(),
            fingerprint: public.fingerprint(),
            spaces: state.spaces.len(),
            communities: state.communities.len(),
        }
    }

    // ----- Spaces and files -----------------------------------------------------------

    pub fn create_space(&self, name: &str) -> Result<SpaceSummary, NodeError> {
        let name = validate_name(name)?;
        let mut state = self.state();
        if state.spaces.contains_key(&name) {
            return Err(NodeError::SpaceExists(name));
        }
        let space = Space::create(&self.identity);
        let summary = space_summary(&name, &space, &self.identity.id());
        state.spaces.insert(name, space);
        self.persist(state)?;
        Ok(summary)
    }

    pub fn spaces(&self) -> Vec<SpaceSummary> {
        let me = self.identity.id();
        self.state()
            .spaces
            .iter()
            .map(|(name, space)| space_summary(name, space, &me))
            .collect()
    }

    pub fn add_file(
        &self,
        space: &str,
        path: &str,
        source: impl Read,
    ) -> Result<FileSummary, NodeError> {
        let space_name = space;
        let space = self.space(space)?;
        let (reader, meter) = self.storage_meter(source);
        let _memory = amana_shared_kernel::memory::reserve(INGEST_MEMORY);
        // The upload may be slow, or stall until the network gives up: it must not hold up the
        // other writers. It stores its chunks outside the write lock (shared gate: no garbage
        // collection meanwhile) and takes the lock only to publish the version.
        let summary = {
            let _gate = self.ingest_gate.reading();
            let record = match self
                .library
                .ingest_file(&space, &self.identity, path, reader)
            {
                Ok(record) => record,
                Err(error) => return Err(meter.explain(error)),
            };
            let _guard = self.write_guard();
            match self
                .library
                .publish_file(&space, &self.identity, path, record)
            {
                Ok(info) => file_summary(info),
                Err(error) => return Err(meter.explain(error)),
            }
        };
        self.note_stored(meter.bytes());
        self.kick_sync();
        self.emit(FileEvent::Added {
            space: space_name.to_string(),
            path: path.to_string(),
        });
        Ok(summary)
    }

    /// Adds or replaces several files in **one** version of the space: files that belong together
    /// (a sheet and its header) would otherwise make a version each, and every version is a file
    /// to read, replicate and keep for ever.
    pub fn add_files(
        &self,
        space: &str,
        files: Vec<(String, Vec<u8>)>,
    ) -> Result<Vec<FileSummary>, NodeError> {
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let space_name = space;
        let space = self.space(space)?;
        let mut stored = 0;
        let summaries = {
            let _gate = self.ingest_gate.reading();
            let mut records = Vec::with_capacity(files.len());
            for (path, bytes) in &files {
                let (reader, meter) = self.storage_meter(bytes.as_slice());
                match self
                    .library
                    .ingest_file(&space, &self.identity, path, reader)
                {
                    Ok(record) => records.push((path.clone(), record)),
                    Err(error) => return Err(meter.explain(error)),
                }
                stored += meter.bytes();
            }
            let _guard = self.write_guard();
            self.library
                .publish_files(&space, &self.identity, records)?
                .into_iter()
                .map(file_summary)
                .collect::<Vec<_>>()
        };
        self.note_stored(stored);
        self.kick_sync();
        for (path, _) in files {
            self.emit(FileEvent::Added {
                space: space_name.to_string(),
                path,
            });
        }
        Ok(summaries)
    }

    /// Adds or replaces files whose contents come one after the other from `source` (`size` bytes
    /// for each, in the order given), in **one** version of the space: what a client with
    /// thousands of small files uploads, instead of a version for each. All or nothing: if the
    /// source ends early, or a file cannot be stored, no version is published (the chunks already
    /// stored are unreferenced, and the next garbage collection takes them).
    pub fn add_files_from(
        &self,
        space: &str,
        files: Vec<(String, u64)>,
        source: &mut dyn Read,
    ) -> Result<Vec<FileSummary>, NodeError> {
        if files.is_empty() {
            return Ok(Vec::new());
        }
        if files.len() > MAX_FILES_PER_VERSION {
            return Err(NodeError::Invalid(format!(
                "too many files for one version: {} (at most {MAX_FILES_PER_VERSION})",
                files.len()
            )));
        }
        let space_name = space;
        let space = self.space(space)?;
        // One meter for the whole body: the quota counts everything that is read.
        let (mut body, meter) = self.storage_meter(source);
        let _memory = amana_shared_kernel::memory::reserve(INGEST_MEMORY);
        let summaries = {
            let _gate = self.ingest_gate.reading();
            let mut records = Vec::with_capacity(files.len());
            for (path, size) in &files {
                let mut part = (&mut body).take(*size);
                let record = match self
                    .library
                    .ingest_file(&space, &self.identity, path, &mut part)
                {
                    Ok(record) => record,
                    Err(error) => return Err(meter.explain(error)),
                };
                if part.limit() != 0 {
                    return Err(NodeError::Invalid(format!(
                        "the upload ended inside {path}: {} bytes missing",
                        part.limit()
                    )));
                }
                records.push((path.clone(), record));
            }
            let _guard = self.write_guard();
            match self.library.publish_files(&space, &self.identity, records) {
                Ok(infos) => infos.into_iter().map(file_summary).collect::<Vec<_>>(),
                Err(error) => return Err(meter.explain(error)),
            }
        };
        self.note_stored(meter.bytes());
        self.kick_sync();
        for (path, _) in files {
            self.emit(FileEvent::Added {
                space: space_name.to_string(),
                path,
            });
        }
        Ok(summaries)
    }

    pub fn read_file(
        &self,
        space: &str,
        path: &str,
        out: &mut dyn Write,
    ) -> Result<FileSummary, NodeError> {
        let space = self.space(space)?;
        if !space.is_owned_by(&self.identity.id()) {
            // Shared space: up-to-date version and chunks in parallel, before reading.
            self.refresh_space(&space);
            self.prefetch_file(&space, path);
        }
        Ok(file_summary(self.library.read_file(&space, path, out)?))
    }

    /// `len` bytes of a file from `offset`, reading only the chunks that hold them (see
    /// [`amana_library::Library::read_range`]).
    pub fn read_range(
        &self,
        space: &str,
        path: &str,
        offset: u64,
        len: u64,
        out: &mut dyn Write,
    ) -> Result<FileSummary, NodeError> {
        let space = self.space(space)?;
        if !space.is_owned_by(&self.identity.id()) {
            self.refresh_space(&space);
        }
        Ok(file_summary(
            self.library.read_range(&space, path, offset, len, out)?,
        ))
    }

    pub fn list(&self, space: &str, path: &str) -> Result<Vec<EntryDto>, NodeError> {
        let space = self.space(space)?;
        if !space.is_owned_by(&self.identity.id()) {
            self.refresh_space(&space);
        }
        Ok(self
            .library
            .list(&space, path)?
            .into_iter()
            .map(entry_dto)
            .collect())
    }

    /// Like [`Node::list`], with the hash of the content of each file.
    /// The account's identity as text: what separates the caches that several accounts of one
    /// daemon share.
    pub fn identity_id_string(&self) -> String {
        self.identity.id().to_string()
    }

    pub fn list_detailed(
        &self,
        space: &str,
        path: &str,
    ) -> Result<Vec<crate::dto::EntryDetail>, NodeError> {
        let space = self.space(space)?;
        if !space.is_owned_by(&self.identity.id()) {
            self.refresh_space(&space);
        }
        Ok(self
            .library
            .list(&space, path)?
            .into_iter()
            .map(entry_detail)
            .collect())
    }

    pub fn remove(&self, space: &str, path: &str) -> Result<(), NodeError> {
        let space_name = space;
        let space = self.space(space)?;
        {
            let _guard = self.write_guard();
            self.library.remove(&space, &self.identity, path)?;
        }
        self.kick_sync();
        self.emit(FileEvent::Removed {
            space: space_name.to_string(),
            path: path.to_string(),
        });
        Ok(())
    }

    pub fn make_dir(&self, space: &str, path: &str) -> Result<(), NodeError> {
        let space = self.space(space)?;
        {
            let _guard = self.write_guard();
            self.library.make_dir(&space, &self.identity, path)?;
        }
        self.kick_sync();
        Ok(())
    }

    /// Renames or moves a file or a folder inside a space.
    pub fn rename(&self, space: &str, from: &str, to: &str) -> Result<(), NodeError> {
        let space_name = space;
        let space = self.space(space)?;
        {
            let _guard = self.write_guard();
            self.library.rename(&space, &self.identity, from, to)?;
        }
        self.kick_sync();
        self.emit(FileEvent::Moved {
            space: space_name.to_string(),
            from: from.to_string(),
            to: to.to_string(),
        });
        Ok(())
    }

    /// Number of the newest version of the space, `None` if it has none.
    pub fn latest_seq(&self, space: &str) -> Result<Option<u64>, NodeError> {
        let space = self.space(space)?;
        if !space.is_owned_by(&self.identity.id()) {
            self.refresh_space(&space);
        }
        Ok(self.library.latest_seq(&space)?)
    }

    pub fn history(&self, space: &str) -> Result<Vec<VersionDto>, NodeError> {
        let space = self.space(space)?;
        if !space.is_owned_by(&self.identity.id()) {
            self.refresh_space(&space);
        }
        Ok(self
            .library
            .history(&space)?
            .into_iter()
            .map(version_dto)
            .collect())
    }

    // ----- Communities ----------------------------------------------------------------

    pub fn found_community(&self, name: &str) -> Result<CommunitySummary, NodeError> {
        let name = validate_name(name)?;
        let mut state = self.state();
        if state.communities.iter().any(|c| c.name() == name) {
            return Err(NodeError::CommunityExists(name));
        }
        let now = self.clock.now();
        let community = Community::found(&self.identity, &name, now)?;
        let summary = CommunitySummary::of(&community, &self.identity.id(), now);
        state.communities.push(community);
        self.persist(state)?;
        Ok(summary)
    }

    pub fn communities(&self) -> Vec<CommunitySummary> {
        let now = self.clock.now();
        let me = self.identity.id();
        self.state()
            .communities
            .iter()
            .map(|c| CommunitySummary::of(c, &me, now))
            .collect()
    }

    // ----- Public identity ------------------------------------------------------------

    /// Public identity of this node, with the token to give in order to receive a grant.
    pub fn identity_info(&self) -> Result<IdentityInfo, NodeError> {
        let public = self.identity.public();
        Ok(IdentityInfo {
            member_id: public.id.to_string(),
            fingerprint: public.fingerprint(),
            member_token: tokens::encode(Kind::Member, &public)?,
        })
    }

    // ----- Communities: invitation, joining, governance -------------------------------

    /// Creates a single-use invitation. Reserved for administrators.
    ///
    /// The returned token **contains a secret**: to be passed on through a safe channel.
    pub fn community_invite(&self, community: &str, ttl_secs: u64) -> Result<TokenInfo, NodeError> {
        if !(MIN_INVITATION_SECS..=MAX_INVITATION_SECS).contains(&ttl_secs) {
            return Err(NodeError::Invalid(
                "the invitation duration must be between 1 minute and 30 days".into(),
            ));
        }
        let now = self.clock.now();
        let mut state = self.state();
        let invitation =
            Self::community_mut(&mut state, community)?.invite(&self.identity, now, ttl_secs)?;
        self.persist(state)?;
        Ok(TokenInfo {
            token: tokens::encode(Kind::Invitation, &invitation)?,
            note: "To be passed on through a safe channel. Valid only once; the invited person \
                          will send back a join request."
                .into(),
        })
    }

    /// Invitee side: records the invitation and builds the join request to send back.
    pub fn community_join(&self, invitation_token: &str) -> Result<JoinStarted, NodeError> {
        let invitation: Invitation = tokens::decode(Kind::Invitation, invitation_token)?;
        if self.clock.now() >= invitation.expires_at {
            return Err(NodeError::Invalid("this invitation has expired".into()));
        }
        let mut state = self.state();
        let id = invitation.community_id();
        if state.communities.iter().any(|c| c.id() == id) {
            return Err(NodeError::Invalid(
                "you already belong to this community".into(),
            ));
        }
        let request = JoinRequest::new(&invitation, &self.identity)?;
        let community = invitation.root.name.clone();
        state.pending_joins.retain(|i| i.community_id() != id);
        state.pending_joins.push(invitation);
        self.persist(state)?;
        Ok(JoinStarted {
            token: tokens::encode(Kind::Join, &request)?,
            fingerprint: self.identity.public().fingerprint(),
            community,
        })
    }

    /// Administrator side: what to verify before admitting an applicant.
    pub fn community_inspect_join(&self, request_token: &str) -> Result<JoinInfo, NodeError> {
        let request: JoinRequest = tokens::decode(Kind::Join, request_token)?;
        let state = self.state();
        Ok(JoinInfo {
            fingerprint: request.applicant_fingerprint(),
            community: state
                .communities
                .iter()
                .find(|c| c.id() == request.body.community)
                .map(|c| c.name().to_string()),
        })
    }

    /// Administrator side: admits the applicant, **after confirmation of their fingerprint**.
    ///
    /// `confirmed_fingerprint` is the fingerprint the applicant announced through another channel
    /// (voice, message, QR). If it differs from the one in the request, nobody is admitted:
    /// this is what prevents an intermediary from substituting their key.
    pub fn community_admit(
        &self,
        community: &str,
        request_token: &str,
        confirmed_fingerprint: &str,
    ) -> Result<TokenInfo, NodeError> {
        let request: JoinRequest = tokens::decode(Kind::Join, request_token)?;
        if normalize_fingerprint(confirmed_fingerprint)
            != normalize_fingerprint(&request.applicant_fingerprint())
        {
            return Err(NodeError::Invalid(
                "the confirmed fingerprint does not match the applicant's: admission refused"
                    .into(),
            ));
        }
        let now = self.clock.now();
        let mut state = self.state();
        let cert =
            Self::community_mut(&mut state, community)?.admit(&self.identity, &request, now)?;
        self.persist(state)?;
        Ok(TokenInfo {
            token: tokens::encode(Kind::Welcome, &cert)?,
            note: "To be sent back to the admitted person, who will accept it with `community accept`."
                .into(),
        })
    }

    /// Invitee side: finalizes joining with the certificate received from the administrator.
    pub fn community_accept(&self, welcome_token: &str) -> Result<CommunitySummary, NodeError> {
        let cert: MembershipCert = tokens::decode(Kind::Welcome, welcome_token)?;
        let now = self.clock.now();
        let mut state = self.state();
        let index = state
            .pending_joins
            .iter()
            .position(|i| i.community_id() == cert.body.community)
            .ok_or_else(|| {
                NodeError::Invalid(
                    "no pending membership for this community (run `community join` first)".into(),
                )
            })?;
        let community = Community::join(&state.pending_joins[index], cert, &self.identity, now)?;
        if state
            .communities
            .iter()
            .any(|c| c.name() == community.name())
        {
            return Err(NodeError::CommunityExists(community.name().to_string()));
        }
        let summary = CommunitySummary::of(&community, &self.identity.id(), now);
        state.communities.push(community);
        state.pending_joins.remove(index);
        self.persist(state)?;
        Ok(summary)
    }

    pub fn community_members(&self, community: &str) -> Result<Vec<MemberDto>, NodeError> {
        let now = self.clock.now();
        let me = self.identity.id();
        let mut state = self.state();
        let community = Self::community_mut(&mut state, community)?;
        let founder = community.founder();
        Ok(community
            .roster(now)
            .into_iter()
            .map(|(id, role)| MemberDto {
                member_id: id.to_string(),
                role: match role {
                    Role::Admin => "admin",
                    Role::Member => "member",
                }
                .to_string(),
                is_me: id == me,
                is_founder: id == founder,
            })
            .collect())
    }

    /// Removes a member (identified by the start of their identifier, at least 8 characters).
    /// Returns the update to have the other members import.
    pub fn community_remove(&self, community: &str, member: &str) -> Result<TokenInfo, NodeError> {
        let now = self.clock.now();
        let mut state = self.state();
        let community = Self::community_mut(&mut state, community)?;
        let target = resolve_member(community.roster(now).into_iter().map(|(id, _)| id), member)?;
        let revocation = community.remove_member(&self.identity, target, now)?;
        let token = tokens::encode(Kind::Roster, &vec![CommunityUpdate::Revocation(revocation)])?;
        self.persist(state)?;
        Ok(TokenInfo {
            token,
            note: "To be imported by the other members with `community import`.".into(),
        })
    }

    /// Appoints a member (identified by the start of their identifier, at least 8 characters)
    /// administrator. Only the founder may. Returns the update to have the other members import.
    pub fn community_promote(&self, community: &str, member: &str) -> Result<TokenInfo, NodeError> {
        let now = self.clock.now();
        let mut state = self.state();
        let community = Self::community_mut(&mut state, community)?;
        let target = resolve_member(community.roster(now).into_iter().map(|(id, _)| id), member)?;
        let cert = community.promote(&self.identity, target, now)?;
        let token = tokens::encode(Kind::Roster, &vec![CommunityUpdate::Cert(cert)])?;
        self.persist(state)?;
        Ok(TokenInfo {
            token,
            note: "To be imported by the other members with `community import`.".into(),
        })
    }

    /// Makes an administrator an ordinary member again (identified by the start of their
    /// identifier, at least 8 characters). Only the founder may, and the founder cannot be
    /// demoted: a community always has an administrator. Returns the update to have the other
    /// members import.
    pub fn community_demote(&self, community: &str, member: &str) -> Result<TokenInfo, NodeError> {
        let now = self.clock.now();
        let mut state = self.state();
        let community = Self::community_mut(&mut state, community)?;
        let target = resolve_member(community.roster(now).into_iter().map(|(id, _)| id), member)?;
        let demotion = community.demote(&self.identity, target, now)?;
        let token = tokens::encode(Kind::Roster, &vec![CommunityUpdate::Demotion(demotion)])?;
        self.persist(state)?;
        Ok(TokenInfo {
            token,
            note: "To be imported by the other members with `community import`.".into(),
        })
    }

    /// Leaves a community: it leaves our list, with its roster. The other members keep theirs
    /// (an administrator removes us from it with `community remove`); an invitation brings us
    /// back.
    pub fn community_leave(&self, community: &str) -> Result<(), NodeError> {
        let mut state = self.state();
        Self::community_mut(&mut state, community)?;
        state.communities.retain(|c| c.name() != community);
        self.persist(state)
    }

    /// Exports the roster (certificates and revocations) to synchronize another member.
    pub fn community_export(&self, community: &str) -> Result<TokenInfo, NodeError> {
        let mut state = self.state();
        let updates = Self::community_mut(&mut state, community)?.export_updates();
        Ok(TokenInfo {
            token: tokens::encode(Kind::Roster, &updates)?,
            note: "To be imported with `community import`. Each update is verified.".into(),
        })
    }

    /// Imports roster updates received from another member. Invalid updates
    /// are rejected and counted, with no effect on the rest.
    pub fn community_import(
        &self,
        community: &str,
        roster_token: &str,
    ) -> Result<ImportReport, NodeError> {
        let updates: Vec<CommunityUpdate> = tokens::decode(Kind::Roster, roster_token)?;
        if updates.len() > MAX_ROSTER_UPDATES {
            return Err(NodeError::Invalid("too many updates".into()));
        }
        let now = self.clock.now();
        let mut state = self.state();
        let report = Self::community_mut(&mut state, community)?.apply_many(updates, now);
        if report.applied > 0 {
            self.persist(state)?;
        }
        Ok(ImportReport {
            applied: report.applied,
            rejected: report.rejected.len(),
        })
    }

    // ----- Spaces: sharing -----------------------------------------------------------

    /// Shares a space read-only with the member designated by their identity token.
    ///
    /// `full_history` also hands over the keys of previous epochs.
    pub fn share_space(
        &self,
        space: &str,
        member_token: &str,
        full_history: bool,
    ) -> Result<ShareInfo, NodeError> {
        let recipient: MemberPublic = tokens::decode(Kind::Member, member_token)?;
        if recipient.id == self.identity.id() {
            return Err(NodeError::Invalid(
                "no point in sharing a space with yourself".into(),
            ));
        }
        let now = self.clock.now();
        let mut state = self.state();
        let space = Self::space_mut(&mut state, space)?;
        let grant = space.grant_to(
            &self.identity,
            &recipient,
            if full_history {
                HistoryAccess::FullHistory
            } else {
                HistoryAccess::CurrentOnly
            },
            now,
        )?;
        let token = tokens::encode(Kind::Grant, &grant)?;
        self.persist(state)?;
        Ok(ShareInfo {
            token,
            recipient_fingerprint: recipient.fingerprint(),
        })
    }

    /// Accepts a received grant. If the space is already known (new grant after a key rotation),
    /// updates its keys; otherwise adds it under `name`.
    pub fn accept_grant(
        &self,
        grant_token: &str,
        name: Option<&str>,
    ) -> Result<SpaceSummary, NodeError> {
        let grant: Grant = tokens::decode(Kind::Grant, grant_token)?;
        let me = self.identity.id();
        let mut state = self.state();
        if let Some((existing, space)) = state
            .spaces
            .iter_mut()
            .find(|(_, s)| s.id() == grant.body.space)
        {
            space.apply_grant(&grant, &self.identity)?;
            let summary = space_summary(existing, space, &me);
            self.persist(state)?;
            return Ok(summary);
        }
        let space = Space::from_grant(&grant, &self.identity)?;
        let name = match name {
            Some(n) => validate_name(n)?,
            None => format!(
                "shared-{}-{}",
                space.owner().short(),
                &space.id().to_string()[..8]
            ),
        };
        if state.spaces.contains_key(&name) {
            return Err(NodeError::SpaceExists(name));
        }
        let summary = space_summary(&name, &space, &me);
        state.spaces.insert(name, space);
        self.persist(state)?;
        Ok(summary)
    }

    /// Forgets a space shared with us: it leaves our list, and so do its keys. The owner's data
    /// is untouched, and a new grant brings the space back. A space of our own is never
    /// forgotten here.
    pub fn forget_shared_space(&self, space: &str) -> Result<(), NodeError> {
        let _guard = self.exclusive_guard();
        let me = self.identity.id();
        let mut state = self.state();
        let owned = Self::space_mut(&mut state, space)?.is_owned_by(&me);
        if owned {
            return Err(NodeError::Invalid(format!(
                "{space} is one of our own spaces, not a shared one"
            )));
        }
        state.spaces.remove(space);
        self.persist(state)
    }

    pub fn space_readers(&self, space: &str) -> Result<Vec<ReaderDto>, NodeError> {
        let mut state = self.state();
        Ok(Self::space_mut(&mut state, space)?
            .readers()
            .map(|r| ReaderDto {
                member_id: r.id.to_string(),
                fingerprint: r.fingerprint(),
            })
            .collect())
    }

    /// Removes a reader: new space key, re-encryption of folders, and new
    /// grants to hand to the remaining readers. What the removed reader has already read stays
    /// theirs; they can no longer read anything published afterwards.
    pub fn revoke_reader(&self, space: &str, member: &str) -> Result<Vec<RegrantDto>, NodeError> {
        let _guard = self.exclusive_guard();
        let now = self.clock.now();

        let (rotated, remaining) = {
            let mut state = self.state();
            let space = Self::space_mut(&mut state, space)?;
            let target = resolve_member(space.readers().map(|r| r.id), member)?;
            let rotation = space.revoke_reader(&self.identity, target)?;
            let rotated = space.clone();
            self.persist(state)?; // the rotation is durable before any re-encryption
            (rotated, rotation.remaining_readers)
        };
        self.library.reseal_tree(&rotated, &self.identity)?;

        let mut state = self.state();
        let space = Self::space_mut(&mut state, space)?;
        let mut out = Vec::with_capacity(remaining.len());
        for reader in remaining {
            let grant = space.grant_to(&self.identity, &reader, HistoryAccess::CurrentOnly, now)?;
            out.push(RegrantDto {
                member_id: reader.id.to_string(),
                fingerprint: reader.fingerprint(),
                token: tokens::encode(Kind::Grant, &grant)?,
            });
        }
        self.persist(state)?;
        self.kick_sync();
        Ok(out)
    }

    // ----- Details --------------------------------------------------------------------

    /// Finds the spaces we own from the versions present on
    /// disk. Returns the number of spaces added.
    fn rediscover_spaces(&self) -> Result<usize, NodeError> {
        let mut state = self.state();
        let mut added = 0;
        for id in self.heads.list_spaces()? {
            if state.spaces.values().any(|s| s.id() == id) {
                continue;
            }
            let Some(head) = self
                .heads
                .latest(&id)
                .map_err(|e| NodeError::Corrupted(e.to_string()))?
            else {
                continue;
            };
            if head.body.author != self.identity.id() {
                continue; // space of another member: its grant is needed to read it
            }
            let name = format!("recovered-{}", &id.to_string()[..8]);
            state
                .spaces
                .insert(name, Space::recover(&self.identity, id, head.body.epoch));
            added += 1;
        }
        if added > 0 {
            self.persist(state)?;
        }
        Ok(added)
    }

    fn community_mut<'a>(state: &'a mut State, name: &str) -> Result<&'a mut Community, NodeError> {
        state
            .communities
            .iter_mut()
            .find(|c| c.name() == name)
            .ok_or_else(|| NodeError::NoSuchCommunity(name.to_string()))
    }

    fn space_mut<'a>(state: &'a mut State, name: &str) -> Result<&'a mut Space, NodeError> {
        state
            .spaces
            .get_mut(name)
            .ok_or_else(|| NodeError::NoSuchSpace(name.to_string()))
    }

    pub(crate) fn space(&self, name: &str) -> Result<Space, NodeError> {
        self.state()
            .spaces
            .get(name)
            .cloned()
            .ok_or_else(|| NodeError::NoSuchSpace(name.to_string()))
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.locked()
    }

    pub(crate) fn write_guard(&self) -> MutexGuard<'_, ()> {
        self.write_lock.locked()
    }

    /// For what cannot run while an upload stores its chunks (garbage collection, deletion of a
    /// space, rotation of keys): waits for the uploads in progress, and holds the new ones back.
    pub(crate) fn exclusive_guard(&self) -> (RwLockWriteGuard<'_, ()>, MutexGuard<'_, ()>) {
        let gate = self.ingest_gate.writing();
        (gate, self.write_guard())
    }

    /// Writes the state to disk, then returns: the change is durable when the caller goes on.
    ///
    /// Takes the guard so that the lock is given back before the slow part (sealing, `fsync`):
    /// readers of the state do not wait for the disk. The state is serialized under the lock and
    /// numbered there, so the numbers follow the order of the changes; the writes are then made one
    /// at a time, and a state older than the one already on disk is not written over it.
    pub(crate) fn persist(&self, state: MutexGuard<'_, State>) -> Result<(), NodeError> {
        let plain = canonical::encode(&*state).map_err(|_| NodeError::Corrupted("state".into()))?;
        let number = self
            .persist_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        drop(state);
        let mut persisted = self.persisted.locked();
        if *persisted >= number {
            return Ok(()); // a later state is already on disk, and includes this one
        }
        write_atomic_private(
            &self.dir.join(STATE_DIR).join(STATE_FILE),
            &aead::seal(&self.state_key, &plain, STATE_AAD),
        )?;
        *persisted = number;
        Ok(())
    }

    fn load_state(path: &Path, key: &SymmetricKey) -> Result<State, NodeError> {
        let sealed = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
            Err(e) => return Err(e.into()),
        };
        let plain = aead::open(key, &sealed, STATE_AAD)
            .map_err(|_| NodeError::Corrupted("local state unreadable or tampered with".into()))?;
        read_state(&plain).map_err(|_| NodeError::Corrupted("invalid local state".into()))
    }
}

/// Reads the stored state, in the current layout or in an older one that is migrated.
///
/// The format is positional (postcard): a field added to a type changes the bytes, and the old
/// bytes read as the new layout are misread rather than refused. So an older layout is tried
/// first, with `canonical::decode_exact` (all the bytes must be used, which the current layout
/// never satisfies when it is longer), then the current one.
///
/// To change the layout of the state (or of a type in it, such as `Community`):
/// 1. keep the old layout as a type that derives `Deserialize` (a copy of the structs as they
///    were), with `impl From<Old> for State`;
/// 2. add it below, newest first:
///    `if let Ok(old) = canonical::decode_exact::<StateV2>(plain) { return Ok(old.into()); }`;
/// 3. test it by writing a state in the old layout and opening the node on it (the tests of
///    `persistence.rs` show how to read and seal the state file);
/// 4. drop the old layout once nobody can have it any more.
fn read_state(plain: &[u8]) -> Result<State, canonical::CanonicalError> {
    canonical::decode::<State>(plain)
}

fn write_state(path: &Path, key: &SymmetricKey, state: &State) -> Result<(), NodeError> {
    let plain = canonical::encode(state).map_err(|_| NodeError::Corrupted("state".into()))?;
    write_atomic_private(path, &aead::seal(key, &plain, STATE_AAD))?;
    Ok(())
}

fn acquire_lock(dir: &Path) -> Result<File, NodeError> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(NodeError::Locked),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn validate_name(raw: &str) -> Result<String, NodeError> {
    let name = raw.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(NodeError::Invalid(format!(
            "invalid name (1 to {MAX_NAME_CHARS} characters, no control characters)"
        )));
    }
    Ok(name.to_string())
}

/// Compares two fingerprints ignoring spaces and case.
fn normalize_fingerprint(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Finds a member by the start of their hexadecimal identifier.
fn resolve_member(
    candidates: impl Iterator<Item = MemberId>,
    prefix: &str,
) -> Result<MemberId, NodeError> {
    let prefix = prefix.trim().to_lowercase();
    if prefix.len() < MIN_MEMBER_PREFIX || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(NodeError::Invalid(format!(
            "invalid member identifier: give at least {MIN_MEMBER_PREFIX} hexadecimal characters"
        )));
    }
    let mut matches = candidates.filter(|id| id.to_string().starts_with(&prefix));
    match (matches.next(), matches.next()) {
        (Some(id), None) => Ok(id),
        (None, _) => Err(NodeError::Invalid(format!("no member matches {prefix}"))),
        (Some(_), Some(_)) => Err(NodeError::Invalid(format!(
            "several members match {prefix}: be more specific"
        ))),
    }
}

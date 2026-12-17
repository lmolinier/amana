//! The node on the network: connections, on-demand reads, version retrieval, replication.
//!
//! Rules of this module:
//!
//! - **No state lock is held during a network operation.** The peer on the other side may
//!   query us at the same time (the `Backend` takes these locks): holding a lock while
//!   waiting on the network would cause a deadlock.
//! - Public operations are **synchronous** (called from the CLI or the synchronization
//!   loop) and drive the asynchronous runtime through `block_on`. They must
//!   never be called from a task of this runtime; the chunk fetcher protects itself
//!   against this (it gives up on the network rather than panicking).
//! - Nothing coming from a peer is taken at its word: chunks are verified by their hash,
//!   versions by signature and chaining (`chain`).

use amana_shared_kernel::{LockExt, RwLockExt};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{atomic::Ordering, mpsc, Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use amana_community::{CommunityId, CommunityUpdate};
use amana_crypto::Hash;
use amana_identity::{DeviceId, MemberId};
use amana_library::{HeadStore, Space, SpaceId};
use amana_net::{
    wire::{MAX_HEADS_PER_MESSAGE, PROTOCOL_VERSION},
    AuthError, Backend, BackendError, Congestion, EndpointAddr, Fetched, Hello, NetError, Network,
    NetworkConfig, Outcome, PartialChunk, PathKind, Peer, PeerAccess, PutProgress, RelaySettings,
    Swarm, Timeouts,
};
use amana_storage::{ChunkId, ChunkStore};
use tokio::{runtime::Handle, task::JoinSet, time::timeout};

use crate::{
    chain::verify_head_chain,
    dto::{HostReport, HostedOwner, HostingInfo, NetInfo, PeerInfo, PullReport, SyncReport},
    node::PeerRecord,
    tokens::{self, Kind},
    Node, NodeError,
};

/// Maximum time for a control exchange (versions, roster): frames are small, but a very
/// degraded link can delay them. The network's *stall* timeout cuts in well before real
/// outages; this one is only a ceiling.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(120);
/// Ceiling for a chunk download, all attempts included.
const FETCH_OVERALL_CAP: Duration = Duration::from_secs(15 * 60);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(45);
/// Number of retry rounds (with reconnection) for a transfer.
const ATTEMPT_ROUNDS: usize = 4;
/// Once a peer has answered, we give stragglers this much time before continuing without them.
const STRAGGLER_GRACE: Duration = Duration::from_millis(1500);
const FAILURE_BACKOFF: Duration = Duration::from_secs(20);
/// Maximum wait for connections during a read: a powered-off peer must not delay it.
const READ_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum wait during an explicit synchronization.
const SYNC_CONNECT_TIMEOUT: Duration = Duration::from_secs(25);
const PREFETCH_PARALLELISM: usize = 8;
const REPLICATION_PARALLELISM: usize = 4;
const HAVE_BATCH: usize = 1024;

/// Network settings of the daemon.
#[derive(Clone, Debug)]
pub struct NetOptions {
    pub listen: Vec<SocketAddr>,
    /// Public addresses to add to the ticket (port forwarding on the router).
    pub advertise: Vec<SocketAddr>,
    /// Interval between two automatic synchronizations.
    pub sync_interval: Duration,
    /// Synchronize automatically (periodically and after each write). When disabled,
    /// only the explicit `sync_now` command synchronizes.
    pub auto_sync: bool,
    /// Network timeouts (see [`Timeouts`]).
    pub timeouts: Timeouts,
    /// Congestion control algorithm.
    pub congestion: Congestion,
    /// Relay for traversing NATs (hole punching + fallback). Without it, only direct links
    /// work.
    pub relay: Option<RelaySettings>,
    /// Ask the router to open a port automatically (UPnP, NAT-PMP, PCP).
    pub portmap: bool,
    /// Interval between two host audits (`ZERO`: no automatic audit).
    pub audit_interval: Duration,
    /// Chunks challenged per host and per space at each audit.
    pub audit_sample: usize,
    /// URL of the rendezvous service (`https://rendezvous.example.org`): this node publishes its
    /// routes there, and can look up another member's routes. Without it, everything works with
    /// tickets exchanged by hand.
    pub rendezvous: Option<String>,
    /// Serve the route directory to anyone (see the `directory` module): the distributed
    /// replacement of the central rendezvous service, in memory and rate-limited.
    pub serve_directory: bool,
    /// `amana-peer:` tickets of directory nodes to start from (the bootstrap list). Others are
    /// learned from them.
    pub directory_seeds: Vec<String>,
    /// The signed bootstrap list: its cached directory nodes are used at once, and it is
    /// refreshed while the network runs.
    pub bootstrap: Option<BootstrapOptions>,
}

impl Default for NetOptions {
    fn default() -> Self {
        Self {
            listen: vec![SocketAddr::from(([0, 0, 0, 0], 7653))],
            advertise: Vec::new(),
            sync_interval: Duration::from_secs(60),
            auto_sync: true,
            timeouts: Timeouts::default(),
            congestion: Congestion::default(),
            relay: None,
            portmap: true,
            audit_interval: Duration::from_secs(6 * 3600),
            audit_sample: crate::audit::DEFAULT_AUDIT_SAMPLE,
            rendezvous: None,
            serve_directory: false,
            directory_seeds: Vec::new(),
            bootstrap: None,
        }
    }
}

/// The network of a running node.
pub(crate) struct NetState {
    handle: Handle,
    pub(crate) network: Network,
    open: Mutex<HashMap<DeviceId, Peer>>,
    failures: Mutex<HashMap<DeviceId, Instant>>,
    /// `None` when automatic synchronization is disabled.
    kick: Option<mpsc::Sender<()>>,
    /// Keeps the time-window clock alive; dropped when the network stops.
    _limits_tick: mpsc::Sender<()>,
    /// Configured rendezvous service, and its last publication.
    pub(crate) rendezvous: Option<rendezvous::RendezvousState>,
    _rendezvous_tick: Option<mpsc::Sender<()>>,
    /// Keeps the bootstrap refresh alive; dropped when the network stops.
    _bootstrap_tick: Option<mpsc::Sender<()>>,
    /// Directory nodes known to this node, and the directory it serves, if any.
    pub(crate) directory: Arc<directory::DirectoryBook>,
    pub(crate) directory_server: Option<Arc<directory::DirectoryServer>>,
    pub(crate) directory_activity: Mutex<directory::DirectoryActivity>,
    /// The relay this node uses, which authorized devices may learn to reach it from outside.
    pub(crate) relay: Option<amana_net::RelaySettings>,
}

impl NetState {
    pub(crate) fn handle(&self) -> &Handle {
        &self.handle
    }

    fn cached(&self, device: &DeviceId) -> Option<Peer> {
        let mut open = self.open.locked();
        match open.get(device) {
            Some(peer) if peer.is_open() => Some(peer.clone()),
            Some(_) => {
                open.remove(device);
                None
            }
            None => None,
        }
    }

    fn remember(&self, device: DeviceId, peer: Peer) {
        self.open.locked().insert(device, peer);
        self.failures.locked().remove(&device);
    }

    fn recently_failed(&self, device: &DeviceId) -> bool {
        self.failures
            .locked()
            .get(device)
            .is_some_and(|at| at.elapsed() < FAILURE_BACKOFF)
    }

    fn mark_failed(&self, device: DeviceId) {
        self.failures.locked().insert(device, Instant::now());
    }

    fn forget(&self, device: &DeviceId) {
        if let Some(peer) = self.open.locked().remove(device) {
            peer.close();
        }
    }
}

fn device_of(addr: &EndpointAddr) -> DeviceId {
    DeviceId::from_bytes(*addr.id.as_bytes())
}

/// An error that can go away on retry (outage, timeout), as opposed to a definitive
/// refusal (rights, quota) or a misbehaving peer.
pub(crate) fn is_transient(e: &NetError) -> bool {
    matches!(
        e,
        NetError::Connect(_) | NetError::Io(_) | NetError::Timeout
    )
}

/// Wait before the next round: 0.4 s, 0.8 s, 1.6 s…, capped at 5 s.
fn backoff(round: usize) -> Duration {
    Duration::from_millis(400u64 << round.min(4)).min(Duration::from_secs(5))
}

fn net_err(e: NetError) -> NodeError {
    NodeError::Network(e.to_string())
}

mod backend;
mod bootstrap;
mod directory;
mod fetch;
mod peers;
mod remote;
mod rendezvous;
mod sync;

use backend::NodeBackend;
pub use bootstrap::BootstrapOptions;
pub(crate) use remote::parse_device;
pub(crate) use sync::{choose_hosts, Replicated};

impl Node {
    // ----- Network lifecycle ----------------------------------------------------------

    /// Starts the network: listens, accepts trusted peers, synchronizes periodically.
    pub fn start_network(
        self: &Arc<Self>,
        handle: Handle,
        options: NetOptions,
    ) -> Result<NetInfo, NodeError> {
        if self.net().is_some() {
            return Err(NodeError::Invalid("the network is already started".into()));
        }
        let backend: Arc<dyn Backend> = Arc::new(NodeBackend {
            node: Arc::downgrade(self),
            device_cert: self.device_cert.clone(),
        });
        let mut config = NetworkConfig::new(*self.device.expose_seed());
        config.listen = options.listen;
        config.advertise = options.advertise;
        config.timeouts = options.timeouts;
        config.congestion = options.congestion;
        let relay = options.relay.clone();
        config.relay = options.relay;
        config.portmap = options.portmap;
        config.control = Some(amana_net::ControlHook(Arc::new(remote::RemoteHandler {
            node: Arc::downgrade(self),
        })));
        let book = Arc::new(directory::DirectoryBook::load(self.dir(), self.device.id()));
        for ticket in &options.directory_seeds {
            book.add(ticket);
        }
        // The last list accepted gives a first set of directory nodes at once.
        if let Some(bootstrap) = &options.bootstrap {
            for ticket in bootstrap.cached_directory_nodes(self.clock.now().as_secs()) {
                book.add(&ticket);
            }
        }
        let directory_server = options.serve_directory.then(|| {
            Arc::new(directory::DirectoryServer::new(
                self.clock.clone(),
                book.clone(),
            ))
        });
        config.directory = directory_server
            .clone()
            .map(|server| amana_net::DirectoryHook(server));
        let network = handle
            .block_on(Network::start(config, backend))
            .map_err(net_err)?;

        let (kick, wake) = mpsc::channel::<()>();
        let (limits_tick, limits_wake) = mpsc::channel::<()>();
        // Always running: directory nodes may be learned later (bootstrap list), and the
        // loop only retries quietly while there is nothing to publish to.
        let (rendezvous_tick, rendezvous_wake) = {
            let (tx, rx) = mpsc::channel::<()>();
            (Some(tx), Some(rx))
        };
        let (bootstrap_tick, bootstrap_wake) = match &options.bootstrap {
            Some(_) => {
                let (tx, rx) = mpsc::channel::<()>();
                (Some(tx), Some(rx))
            }
            None => (None, None),
        };
        let auto_sync = options.auto_sync;
        let state = Arc::new(NetState {
            handle,
            network,
            open: Mutex::new(HashMap::new()),
            failures: Mutex::new(HashMap::new()),
            kick: auto_sync.then_some(kick),
            _limits_tick: limits_tick,
            rendezvous: options
                .rendezvous
                .as_deref()
                .map(rendezvous::RendezvousState::new),
            _rendezvous_tick: rendezvous_tick,
            _bootstrap_tick: bootstrap_tick,
            directory: book,
            directory_server,
            directory_activity: Mutex::new(directory::DirectoryActivity::default()),
            relay,
        });
        if let Some(server) = &state.directory_server {
            if let Ok(ticket) = tokens::encode(Kind::Peer, &state.network.addr()) {
                server.set_own_ticket(ticket);
            }
        }
        *self.net.writing() = Some(state);
        self.apply_limits();
        Node::spawn_limits_clock(Arc::downgrade(self), limits_wake).map_err(NodeError::Io)?;
        if let Some(wake) = rendezvous_wake {
            Node::spawn_rendezvous_publisher(Arc::downgrade(self), wake).map_err(NodeError::Io)?;
        }

        if let (Some(bootstrap), Some(wake)) = (options.bootstrap.clone(), bootstrap_wake) {
            Node::spawn_bootstrap_refresh(Arc::downgrade(self), bootstrap, wake)
                .map_err(NodeError::Io)?;
        }

        // Missing chunks are fetched from peers.
        let weak = Arc::downgrade(self);
        self.net_store.set_fetcher(Some(Arc::new(move |id| {
            weak.upgrade()?.fetch_chunk_remote(id)
        })));

        // Periodic synchronization, or as soon as a write requests it.
        if auto_sync {
            let weak = Arc::downgrade(self);
            let interval = options.sync_interval;
            let (audit_every, audit_sample) = (options.audit_interval, options.audit_sample);
            std::thread::Builder::new()
                .name("amana-sync".into())
                .spawn(move || {
                    let mut last_audit: Option<Instant> = None;
                    // One synchronization at each wake-up (write or deadline), until
                    // the node stops (the sender is then dropped).
                    while !matches!(
                        wake.recv_timeout(interval),
                        Err(mpsc::RecvTimeoutError::Disconnected)
                    ) {
                        while wake.try_recv().is_ok() {}
                        let Some(node) = weak.upgrade() else { break };
                        crate::survive::round("synchronization", || {
                            if node.transfers_closed() {
                                tracing::debug!("synchronization postponed: transfers suspended");
                                return;
                            }
                            if let Err(e) = node.sync_now() {
                                tracing::debug!("synchronization: {e}");
                            }
                            // Host audit: on the first round (once the data has been sent),
                            // then at regular intervals.
                            if !audit_every.is_zero()
                                && last_audit.is_none_or(|at| at.elapsed() >= audit_every)
                            {
                                last_audit = Some(Instant::now());
                                match node.audit_now(audit_sample) {
                                    Ok(r) => tracing::info!(
                                        "audit: {} host(s), {} space(s)",
                                        r.hosts.len(),
                                        r.spaces.len()
                                    ),
                                    Err(e) => tracing::debug!("audit: {e}"),
                                }
                            }
                        });
                    }
                })
                .map_err(NodeError::Io)?;
        }
        self.net_info()
    }

    /// Adds directory nodes (`amana-peer:` tickets), for example from the bootstrap list. Returns
    /// how many were new.
    pub fn directory_add_nodes(&self, tickets: &[String]) -> usize {
        let Some(net) = self.net() else { return 0 };
        tickets.iter().filter(|t| net.directory.add(t)).count()
    }

    /// Stops the network (connections close cleanly).
    pub fn stop_network(&self) {
        self.net_store.set_fetcher(None);
        let state = self.net.writing().take();
        if let Some(state) = state {
            state.handle.block_on(state.network.shutdown());
        }
    }

    pub(crate) fn net(&self) -> Option<Arc<NetState>> {
        self.net.reading().clone()
    }

    fn net_required(&self) -> Result<Arc<NetState>, NodeError> {
        self.net()
            .ok_or_else(|| NodeError::Invalid("the network is not started (run amanad)".into()))
    }

    /// Requests a quick synchronization (after a write, for example).
    pub(crate) fn kick_sync(&self) {
        if let Some(kick) = self.net().and_then(|net| net.kick.clone()) {
            let _ = kick.send(());
        }
    }

    // ----- Hosting --------------------------------------------------------------------

    /// What this node hosts for other members.
    pub fn hosting_info(&self) -> HostingInfo {
        let mut owners: Vec<HostedOwner> = self
            .hosting
            .all()
            .into_iter()
            .map(|(member, hosted)| HostedOwner {
                member,
                used: hosted.used(),
            })
            .collect();
        owners.sort_by(|a, b| a.member.cmp(&b.member));
        HostingInfo {
            quota: self.hosting.quota(),
            owners,
        }
    }

    /// Hosting quota offered to each member, in bytes, when the quota policy sets none.
    pub fn set_hosting_quota(&self, bytes: u64) {
        self.hosting_default.store(bytes, Ordering::SeqCst);
        self.apply_quotas();
    }

    /// Number of hosts each space is replicated to.
    pub fn replication_factor(&self) -> usize {
        self.replication_factor.load(Ordering::SeqCst)
    }

    /// Stops what runs in the background (maintenance, network): the node is being closed.
    pub(crate) fn halt_background(&self) {
        self.maint_stop.store(true, Ordering::SeqCst);
        self.stop_network();
    }

    /// Number of hosts to replicate each space to.
    pub fn set_replication_factor(&self, hosts: usize) {
        self.replication_factor.store(hosts, Ordering::SeqCst);
    }
}

fn path_name(kind: PathKind) -> String {
    match kind {
        PathKind::Direct => "direct",
        PathKind::Relay => "relay",
        PathKind::Unknown => "unknown",
    }
    .to_string()
}

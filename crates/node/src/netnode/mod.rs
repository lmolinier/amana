//! Le nœud en réseau: connexions, lecture à la demande, récupération des versions, réplication.
//!
//! Règles de ce module:
//!
//! - **Aucun verrou d'état n'est tenu pendant une opération réseau.** Le pair d'en face peut
//!   nous interroger en même temps (le `Backend` prend ces verrous): tenir un verrou en
//!   attendant le réseau provoquerait un interblocage.
//! - Les opérations publiques sont **synchrones** (appelées depuis la CLI ou la boucle de
//!   synchronisation) et pilotent le runtime asynchrone par `block_on`. Elles ne doivent
//!   jamais être appelées depuis une tâche de ce runtime; le récupérateur de chunks s'en
//!   protège (il renonce au réseau plutôt que de paniquer).
//! - Rien de ce qui vient d'un pair n'est cru sur parole: chunks vérifiés par leur hash,
//!   versions par signature et chaînage (`chain`).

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
    AuthError, Backend, BackendError, Congestion, EndpointAddr, Hello, NetError, Network,
    NetworkConfig, PartialChunk, PathKind, Peer, PeerAccess, PutProgress, RelaySettings, Timeouts,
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

/// Délai maximal d'un échange de contrôle (versions, annuaire): les trames sont petites, mais un
/// lien très dégradé peut les retarder. Le délai de *stagnation* du réseau coupe bien avant les
/// vraies pannes; celui-ci n'est qu'un plafond.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(120);
/// Plafond d'un téléchargement de chunk, toutes tentatives comprises.
const FETCH_OVERALL_CAP: Duration = Duration::from_secs(15 * 60);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(45);
/// Nombre de tours de nouvelles tentatives (avec reconnexion) pour un transfert.
const ATTEMPT_ROUNDS: usize = 4;
/// Quand un pair a déjà répondu, on laisse ce délai aux retardataires avant de continuer sans eux.
const STRAGGLER_GRACE: Duration = Duration::from_millis(1500);
const FAILURE_BACKOFF: Duration = Duration::from_secs(20);
/// Attente maximale des connexions lors d'une lecture: un pair éteint ne doit pas la retarder.
const READ_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Attente maximale lors d'une synchronisation explicite.
const SYNC_CONNECT_TIMEOUT: Duration = Duration::from_secs(25);
const PREFETCH_PARALLELISM: usize = 8;
const REPLICATION_PARALLELISM: usize = 4;
const HAVE_BATCH: usize = 1024;

/// Réglages du réseau du daemon.
#[derive(Clone, Debug)]
pub struct NetOptions {
    pub listen: Vec<SocketAddr>,
    /// Adresses publiques à ajouter au billet (redirection de port sur la box).
    pub advertise: Vec<SocketAddr>,
    /// Intervalle entre deux synchronisations automatiques.
    pub sync_interval: Duration,
    /// Synchroniser automatiquement (périodiquement et après chaque écriture). Désactivé,
    /// seule la commande explicite `sync_now` synchronise.
    pub auto_sync: bool,
    /// Délais réseau (voir [`Timeouts`]).
    pub timeouts: Timeouts,
    /// Algorithme de contrôle de congestion.
    pub congestion: Congestion,
    /// Relais pour traverser les NAT (perçage + repli). Sans lui, seules les liaisons directes
    /// fonctionnent.
    pub relay: Option<RelaySettings>,
    /// Demander à la box d'ouvrir un port automatiquement (UPnP, NAT-PMP, PCP).
    pub portmap: bool,
    /// Intervalle entre deux audits des hébergeurs (`ZERO`: pas d'audit automatique).
    pub audit_interval: Duration,
    /// Chunks défiés par hébergeur et par espace à chaque audit.
    pub audit_sample: usize,
    /// URL du service de rendez-vous (`https://rendezvous.exemple.org`): ce nœud y publie ses
    /// routes, et peut y chercher celles d'un autre membre. Sans lui, tout fonctionne avec des
    /// billets échangés à la main.
    pub rendezvous: Option<String>,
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
        }
    }
}

/// Le réseau d'un nœud en marche.
pub(crate) struct NetState {
    handle: Handle,
    pub(crate) network: Network,
    open: Mutex<HashMap<DeviceId, Peer>>,
    failures: Mutex<HashMap<DeviceId, Instant>>,
    /// `None` quand la synchronisation automatique est désactivée.
    kick: Option<mpsc::Sender<()>>,
    /// Garde en vie l'horloge des plages horaires; détruit à l'arrêt du réseau.
    _limits_tick: mpsc::Sender<()>,
    /// Service de rendez-vous configuré, et sa dernière publication.
    pub(crate) rendezvous: Option<rendezvous::RendezvousState>,
    _rendezvous_tick: Option<mpsc::Sender<()>>,
}

impl NetState {
    pub(crate) fn handle(&self) -> &Handle {
        &self.handle
    }

    fn cached(&self, device: &DeviceId) -> Option<Peer> {
        let mut open = self.open.lock().expect("verrou des connexions");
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
        self.open
            .lock()
            .expect("verrou des connexions")
            .insert(device, peer);
        self.failures
            .lock()
            .expect("verrou des échecs")
            .remove(&device);
    }

    fn recently_failed(&self, device: &DeviceId) -> bool {
        self.failures
            .lock()
            .expect("verrou des échecs")
            .get(device)
            .is_some_and(|at| at.elapsed() < FAILURE_BACKOFF)
    }

    fn mark_failed(&self, device: DeviceId) {
        self.failures
            .lock()
            .expect("verrou des échecs")
            .insert(device, Instant::now());
    }

    fn forget(&self, device: &DeviceId) {
        if let Some(peer) = self
            .open
            .lock()
            .expect("verrou des connexions")
            .remove(device)
        {
            peer.close();
        }
    }
}

fn device_of(addr: &EndpointAddr) -> DeviceId {
    DeviceId::from_bytes(*addr.id.as_bytes())
}

/// Issue du téléchargement d'un chunk par une tâche de préchargement.
enum Fetch {
    Done,
    /// Interrompu par le réseau: à reprendre au tour suivant.
    Retry,
    /// Aucun pair ne l'a.
    Missing,
}

/// Une erreur qui peut passer en réessayant (coupure, délai), par opposition à un refus
/// définitif (droits, quota) ou à un pair qui se comporte mal.
pub(crate) fn is_transient(e: &NetError) -> bool {
    matches!(
        e,
        NetError::Connect(_) | NetError::Io(_) | NetError::Timeout
    )
}

/// Attente avant le tour suivant: 0,4 s, 0,8 s, 1,6 s…, plafonnée à 5 s.
fn backoff(round: usize) -> Duration {
    Duration::from_millis(400u64 << round.min(4)).min(Duration::from_secs(5))
}

fn net_err(e: NetError) -> NodeError {
    NodeError::Network(e.to_string())
}

mod backend;
mod fetch;
mod peers;
mod rendezvous;
mod sync;

use backend::NodeBackend;
pub(crate) use sync::choose_hosts;

impl Node {
    // ----- Cycle de vie du réseau -----------------------------------------------------

    /// Démarre le réseau: écoute, accepte les pairs de confiance, synchronise périodiquement.
    pub fn start_network(
        self: &Arc<Self>,
        handle: Handle,
        options: NetOptions,
    ) -> Result<NetInfo, NodeError> {
        if self.net().is_some() {
            return Err(NodeError::Invalid("le réseau est déjà démarré".into()));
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
        config.relay = options.relay;
        config.portmap = options.portmap;
        let network = handle
            .block_on(Network::start(config, backend))
            .map_err(net_err)?;

        let (kick, wake) = mpsc::channel::<()>();
        let (limits_tick, limits_wake) = mpsc::channel::<()>();
        let (rendezvous_tick, rendezvous_wake) = match &options.rendezvous {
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
        });
        *self.net.write().expect("verrou réseau") = Some(state);
        self.apply_limits();
        Node::spawn_limits_clock(Arc::downgrade(self), limits_wake).map_err(NodeError::Io)?;
        if let Some(wake) = rendezvous_wake {
            Node::spawn_rendezvous_publisher(Arc::downgrade(self), wake).map_err(NodeError::Io)?;
        }

        // Les chunks absents se récupèrent chez les pairs.
        let weak = Arc::downgrade(self);
        self.net_store.set_fetcher(Some(Arc::new(move |id| {
            weak.upgrade()?.fetch_chunk_remote(id)
        })));

        // Synchronisation périodique, ou dès qu'une écriture la réclame.
        if auto_sync {
            let weak = Arc::downgrade(self);
            let interval = options.sync_interval;
            let (audit_every, audit_sample) = (options.audit_interval, options.audit_sample);
            std::thread::Builder::new()
                .name("amana-sync".into())
                .spawn(move || {
                    let mut last_audit: Option<Instant> = None;
                    // Une synchronisation à chaque réveil (écriture ou échéance), jusqu'à ce que
                    // le nœud s'arrête (l'émetteur est alors détruit).
                    while !matches!(
                        wake.recv_timeout(interval),
                        Err(mpsc::RecvTimeoutError::Disconnected)
                    ) {
                        while wake.try_recv().is_ok() {}
                        let Some(node) = weak.upgrade() else { break };
                        if node.transfers_closed() {
                            tracing::debug!("synchronisation reportée: transferts suspendus");
                            continue;
                        }
                        if let Err(e) = node.sync_now() {
                            tracing::debug!("synchronisation: {e}");
                        }
                        // Audit des hébergeurs: au premier tour (une fois les données envoyées),
                        // puis à intervalle régulier.
                        if !audit_every.is_zero()
                            && last_audit.is_none_or(|at| at.elapsed() >= audit_every)
                        {
                            last_audit = Some(Instant::now());
                            match node.audit_now(audit_sample) {
                                Ok(r) => tracing::info!(
                                    "audit: {} hébergeur(s), {} espace(s)",
                                    r.hosts.len(),
                                    r.spaces.len()
                                ),
                                Err(e) => tracing::debug!("audit: {e}"),
                            }
                        }
                    }
                })
                .map_err(NodeError::Io)?;
        }
        self.net_info()
    }

    /// Arrête le réseau (les connexions se ferment proprement).
    pub fn stop_network(&self) {
        self.net_store.set_fetcher(None);
        let state = self.net.write().expect("verrou réseau").take();
        if let Some(state) = state {
            state.handle.block_on(state.network.shutdown());
        }
    }

    pub(crate) fn net(&self) -> Option<Arc<NetState>> {
        self.net.read().expect("verrou réseau").clone()
    }

    fn net_required(&self) -> Result<Arc<NetState>, NodeError> {
        self.net()
            .ok_or_else(|| NodeError::Invalid("le réseau n'est pas démarré (lancez amanad)".into()))
    }

    /// Demande une synchronisation rapide (après une écriture, par exemple).
    pub(crate) fn kick_sync(&self) {
        if let Some(kick) = self.net().and_then(|net| net.kick.clone()) {
            let _ = kick.send(());
        }
    }

    // ----- Hébergement ----------------------------------------------------------------

    /// Ce que ce nœud héberge pour les autres membres.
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

    /// Quota d'hébergement offert à chaque membre, en octets.
    pub fn set_hosting_quota(&self, bytes: u64) {
        self.hosting.set_quota(bytes);
    }

    /// Nombre d'hébergeurs chez qui répliquer chaque espace.
    pub fn set_replication_factor(&self, hosts: usize) {
        self.replication_factor.store(hosts, Ordering::SeqCst);
    }
}

fn path_name(kind: PathKind) -> String {
    match kind {
        PathKind::Direct => "direct",
        PathKind::Relay => "relais",
        PathKind::Unknown => "inconnu",
    }
    .to_string()
}

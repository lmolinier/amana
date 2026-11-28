use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{atomic::AtomicUsize, Arc, Mutex, MutexGuard, RwLock},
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
        VersionDto,
    },
    fs_heads::FsHeadStore,
    hosting::{HostingRegistry, DEFAULT_HOSTING_QUOTA},
    netnode::NetState,
    netstore::NetChunkStore,
    tokens::{self, Kind},
    vault::{self, KdfParams},
    NodeError,
};

const VAULT_FILE: &str = "identity.vault";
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
const MIN_INVITATION_SECS: u64 = 60;
const MAX_INVITATION_SECS: u64 = 30 * 24 * 3600;
const MAX_ROSTER_UPDATES: usize = 10_000;
const MIN_MEMBER_PREFIX: usize = 8;

/// État local du nœud, chiffré au repos avec une clé dérivée de la graine.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct State {
    pub(crate) spaces: BTreeMap<String, Space>,
    pub(crate) communities: Vec<Community>,
    /// Invitations acceptées en attente du certificat de l'administrateur.
    /// **Contiennent le jeton secret de l'invitation.**
    pub(crate) pending_joins: Vec<Invitation>,
    /// Graine de la clé de **cet appareil**: son identité réseau. **Secrète.**
    pub(crate) device_seed: Option<[u8; 32]>,
    pub(crate) device_cert: Option<DeviceCert>,
    /// Pairs auxquels se connecter.
    pub(crate) peers: Vec<PeerRecord>,
}

/// Un pair enregistré: son adresse réseau et un nom d'affichage.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PeerRecord {
    pub(crate) addr: EndpointAddr,
    pub(crate) label: String,
}

/// Format précédent de l'état (sans identité d'appareil ni pairs), relu et migré.
#[derive(Deserialize)]
struct StateV1 {
    spaces: BTreeMap<String, Space>,
    communities: Vec<Community>,
    pending_joins: Vec<Invitation>,
}

impl From<StateV1> for State {
    fn from(v1: StateV1) -> Self {
        State {
            spaces: v1.spaces,
            communities: v1.communities,
            pending_joins: v1.pending_joins,
            ..State::default()
        }
    }
}

/// Un nœud Amana: l'identité du membre, ses espaces, ses communautés, et leurs données.
///
/// ```text
/// <répertoire>/
/// ├─ identity.vault   graine chiffrée par la phrase secrète (Argon2id)
/// ├─ state/state.bin  espaces et communautés, chiffrés (clé dérivée de la graine)
/// ├─ chunks/          chunks chiffrés
/// ├─ heads/           versions signées de chaque espace
/// └─ lock             verrou: un seul processus à la fois
/// ```
///
/// Un `Node` détient le verrou du répertoire tant qu'il existe.
pub struct Node {
    dir: PathBuf,
    pub(crate) identity: MemberIdentity,
    state_key: SymmetricKey,
    pub(crate) state: Mutex<State>,
    /// Sérialise les écritures: un seul écrivain par espace, donc pas de conflit interne.
    write_lock: Mutex<()>,
    pub(crate) heads: Arc<FsHeadStore>,
    pub(crate) library: Library,
    pub(crate) clock: Arc<dyn Clock>,
    /// Identité réseau de cet appareil et son certificat (signé par le membre).
    pub(crate) device: DeviceIdentity,
    pub(crate) device_cert: DeviceCert,
    /// Stockage local, sans réseau: ce que l'on sert aux pairs.
    pub(crate) local_chunks: Arc<FsChunkStore>,
    /// Stockage vu par la bibliothèque: local d'abord, pairs ensuite.
    pub(crate) net_store: Arc<NetChunkStore>,
    /// Ce que l'on héberge pour les autres membres.
    pub(crate) hosting: HostingRegistry,
    pub(crate) replication_factor: AtomicUsize,
    pub(crate) net: RwLock<Option<Arc<NetState>>>,
    /// Budget d'entrées/sorties disque des tâches de fond, et leur état persistant.
    pub(crate) retention: Mutex<crate::retention::RetentionPolicy>,
    pub(crate) budget: Arc<crate::budget::DiskBudget>,
    pub(crate) maint: Mutex<crate::maintenance::MaintenanceFile>,
    pub(crate) maint_tx: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    pub(crate) maint_stop: Arc<std::sync::atomic::AtomicBool>,
    /// Audits de suite où un hébergeur a été pris en défaut (par membre).
    pub(crate) host_strikes: Mutex<HashMap<MemberId, u32>>,
    /// Limites de débit et plages horaires.
    pub(crate) policy: Mutex<crate::schedule::BandwidthPolicy>,
    pub(crate) time_source: Mutex<crate::limits::TimeSource>,
    /// Dernière version entièrement répliquée chez chaque hébergeur (évite de tout reparcourir).
    pub(crate) replicated: Mutex<HashMap<(DeviceId, SpaceId), amana_crypto::Hash>>,
    _lock: File,
}

impl Node {
    // ----- Cycle de vie ---------------------------------------------------------------

    /// Un nœud existe-t-il dans ce répertoire ?
    pub fn is_initialized(dir: &Path) -> bool {
        dir.join(VAULT_FILE).is_file()
    }

    /// Crée un nouveau nœud. Renvoie le nœud et la **phrase de récupération de 24 mots**,
    /// à afficher une seule fois à l'utilisateur.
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
        let node = Self::build(dir, seed.identity(), lock)?;
        Ok((node, mnemonic))
    }

    /// Recrée un nœud depuis la phrase de récupération (nouvel appareil, appareil perdu).
    ///
    /// Les espaces dont les versions sont déjà présentes dans ce répertoire sont
    /// retrouvés automatiquement (leurs clés se dérivent de l'identité). Leurs noms, qui ne
    /// vivent que dans l'état local, sont remplacés par `recovered-<id>`.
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
        let node = Self::build(dir, seed.identity(), lock)?;
        node.rediscover_spaces()?;
        Ok(node)
    }

    /// Ouvre un nœud existant.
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
        Self::build(dir, seed.identity(), lock)
    }

    fn build(dir: &Path, identity: MemberIdentity, lock: File) -> Result<Node, NodeError> {
        create_private_dir(&dir.join(STATE_DIR))?;
        let local_chunks = Arc::new(
            FsChunkStore::open(dir.join(CHUNKS_DIR))
                .map_err(|e| NodeError::Corrupted(format!("stockage de chunks: {e}")))?,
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

        // Identité de l'appareil: créée une fois, puis conservée chiffrée.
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
                let cert = identity.certify_device(device.id(), "nœud", clock.now(), None)?;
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
        Ok(Node {
            dir: dir.to_path_buf(),
            identity,
            state_key,
            state: Mutex::new(state),
            write_lock: Mutex::new(()),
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
            retention: Mutex::new(Node::load_retention(dir)?),
            budget: Arc::new(crate::budget::DiskBudget::new(Node::disk_rate_from(
                &policy,
            ))),
            maint: Mutex::new(Node::load_maintenance(dir)),
            maint_tx: Mutex::new(None),
            maint_stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            host_strikes: Mutex::new(HashMap::new()),
            policy: Mutex::new(policy),
            time_source: Mutex::new(crate::limits::system_local_time()),
            replicated: Mutex::new(HashMap::new()),
            _lock: lock,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    // ----- Identité -------------------------------------------------------------------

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

    // ----- Espaces et fichiers --------------------------------------------------------

    pub fn create_space(&self, name: &str) -> Result<SpaceSummary, NodeError> {
        let name = validate_name(name)?;
        let mut state = self.state();
        if state.spaces.contains_key(&name) {
            return Err(NodeError::SpaceExists(name));
        }
        let space = Space::create(&self.identity);
        let summary = SpaceSummary::of(&name, &space, &self.identity.id());
        state.spaces.insert(name, space);
        self.persist(&state)?;
        Ok(summary)
    }

    pub fn spaces(&self) -> Vec<SpaceSummary> {
        let me = self.identity.id();
        self.state()
            .spaces
            .iter()
            .map(|(name, space)| SpaceSummary::of(name, space, &me))
            .collect()
    }

    pub fn add_file(
        &self,
        space: &str,
        path: &str,
        source: impl Read,
    ) -> Result<FileSummary, NodeError> {
        let space = self.space(space)?;
        let summary = {
            let _guard = self.write_guard();
            self.library
                .add_file(&space, &self.identity, path, source)?
                .into()
        };
        self.kick_sync();
        Ok(summary)
    }

    pub fn read_file(
        &self,
        space: &str,
        path: &str,
        out: &mut dyn Write,
    ) -> Result<FileSummary, NodeError> {
        let space = self.space(space)?;
        if !space.is_owned_by(&self.identity.id()) {
            // Espace partagé: version à jour et chunks en parallèle, avant de lire.
            self.refresh_space(&space);
            self.prefetch_file(&space, path);
        }
        Ok(self.library.read_file(&space, path, out)?.into())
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
            .map(Into::into)
            .collect())
    }

    pub fn remove(&self, space: &str, path: &str) -> Result<(), NodeError> {
        let space = self.space(space)?;
        {
            let _guard = self.write_guard();
            self.library.remove(&space, &self.identity, path)?;
        }
        self.kick_sync();
        Ok(())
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
            .map(Into::into)
            .collect())
    }

    // ----- Communautés ----------------------------------------------------------------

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
        self.persist(&state)?;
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

    // ----- Identité publique ----------------------------------------------------------

    /// Identité publique de ce nœud, avec le jeton à donner pour recevoir un partage.
    pub fn identity_info(&self) -> Result<IdentityInfo, NodeError> {
        let public = self.identity.public();
        Ok(IdentityInfo {
            member_id: public.id.to_string(),
            fingerprint: public.fingerprint(),
            member_token: tokens::encode(Kind::Member, &public)?,
        })
    }

    // ----- Communautés: invitation, adhésion, gouvernance -----------------------------

    /// Crée une invitation à usage unique. Réservé aux administrateurs.
    ///
    /// Le jeton rendu **contient un secret**: à transmettre par un canal sûr.
    pub fn community_invite(&self, community: &str, ttl_secs: u64) -> Result<TokenInfo, NodeError> {
        if !(MIN_INVITATION_SECS..=MAX_INVITATION_SECS).contains(&ttl_secs) {
            return Err(NodeError::Invalid(
                "la durée de l'invitation doit être comprise entre 1 minute et 30 jours".into(),
            ));
        }
        let now = self.clock.now();
        let mut state = self.state();
        let invitation =
            Self::community_mut(&mut state, community)?.invite(&self.identity, now, ttl_secs)?;
        self.persist(&state)?;
        Ok(TokenInfo {
            token: tokens::encode(Kind::Invitation, &invitation)?,
            note: "À transmettre par un canal sûr. Valable une seule fois; la personne invitée \
                   renverra une demande d'adhésion."
                .into(),
        })
    }

    /// Côté invité: enregistre l'invitation et fabrique la demande d'adhésion à renvoyer.
    pub fn community_join(&self, invitation_token: &str) -> Result<JoinStarted, NodeError> {
        let invitation: Invitation = tokens::decode(Kind::Invitation, invitation_token)?;
        if self.clock.now() >= invitation.expires_at {
            return Err(NodeError::Invalid("cette invitation a expiré".into()));
        }
        let mut state = self.state();
        let id = invitation.community_id();
        if state.communities.iter().any(|c| c.id() == id) {
            return Err(NodeError::Invalid(
                "vous appartenez déjà à cette communauté".into(),
            ));
        }
        let request = JoinRequest::new(&invitation, &self.identity)?;
        let community = invitation.root.name.clone();
        state.pending_joins.retain(|i| i.community_id() != id);
        state.pending_joins.push(invitation);
        self.persist(&state)?;
        Ok(JoinStarted {
            token: tokens::encode(Kind::Join, &request)?,
            fingerprint: self.identity.public().fingerprint(),
            community,
        })
    }

    /// Côté administrateur: ce qu'il faut vérifier avant d'admettre un demandeur.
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

    /// Côté administrateur: admet le demandeur, **après confirmation de son empreinte**.
    ///
    /// `confirmed_fingerprint` est l'empreinte que le demandeur a annoncée par un autre canal
    /// (voix, message, QR). Si elle diffère de celle de la demande, personne n'est admis:
    /// c'est ce qui empêche un intermédiaire de substituer sa clé.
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
                "l'empreinte confirmée ne correspond pas à celle du demandeur: admission refusée"
                    .into(),
            ));
        }
        let now = self.clock.now();
        let mut state = self.state();
        let cert =
            Self::community_mut(&mut state, community)?.admit(&self.identity, &request, now)?;
        self.persist(&state)?;
        Ok(TokenInfo {
            token: tokens::encode(Kind::Welcome, &cert)?,
            note: "À renvoyer à la personne admise, qui l'acceptera avec `community accept`."
                .into(),
        })
    }

    /// Côté invité: finalise l'adhésion avec le certificat reçu de l'administrateur.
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
                    "aucune adhésion en attente pour cette communauté (faites d'abord `community join`)"
                        .into(),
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
        self.persist(&state)?;
        Ok(summary)
    }

    pub fn community_members(&self, community: &str) -> Result<Vec<MemberDto>, NodeError> {
        let now = self.clock.now();
        let me = self.identity.id();
        let mut state = self.state();
        let community = Self::community_mut(&mut state, community)?;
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
            })
            .collect())
    }

    /// Retire un membre (identifié par le début de son identifiant, 8 caractères au moins).
    /// Renvoie la mise à jour à faire importer aux autres membres.
    pub fn community_remove(&self, community: &str, member: &str) -> Result<TokenInfo, NodeError> {
        let now = self.clock.now();
        let mut state = self.state();
        let community = Self::community_mut(&mut state, community)?;
        let target = resolve_member(community.roster(now).into_iter().map(|(id, _)| id), member)?;
        let revocation = community.remove_member(&self.identity, target, now)?;
        let token = tokens::encode(Kind::Roster, &vec![CommunityUpdate::Revocation(revocation)])?;
        self.persist(&state)?;
        Ok(TokenInfo {
            token,
            note: "À faire importer aux autres membres avec `community import`.".into(),
        })
    }

    /// Exporte l'annuaire (certificats et révocations) pour synchroniser un autre membre.
    pub fn community_export(&self, community: &str) -> Result<TokenInfo, NodeError> {
        let mut state = self.state();
        let updates = Self::community_mut(&mut state, community)?.export_updates();
        Ok(TokenInfo {
            token: tokens::encode(Kind::Roster, &updates)?,
            note: "À faire importer avec `community import`. Chaque mise à jour est vérifiée."
                .into(),
        })
    }

    /// Importe des mises à jour d'annuaire reçues d'un autre membre. Les mises à jour
    /// invalides sont refusées et comptées, sans effet sur le reste.
    pub fn community_import(
        &self,
        community: &str,
        roster_token: &str,
    ) -> Result<ImportReport, NodeError> {
        let updates: Vec<CommunityUpdate> = tokens::decode(Kind::Roster, roster_token)?;
        if updates.len() > MAX_ROSTER_UPDATES {
            return Err(NodeError::Invalid("trop de mises à jour".into()));
        }
        let now = self.clock.now();
        let mut state = self.state();
        let report = Self::community_mut(&mut state, community)?.apply_many(updates, now);
        if report.applied > 0 {
            self.persist(&state)?;
        }
        Ok(ImportReport {
            applied: report.applied,
            rejected: report.rejected.len(),
        })
    }

    // ----- Espaces: partage ----------------------------------------------------------

    /// Partage un espace en lecture avec le membre désigné par son jeton d'identité.
    ///
    /// `full_history` remet aussi les clés des époques précédentes.
    pub fn share_space(
        &self,
        space: &str,
        member_token: &str,
        full_history: bool,
    ) -> Result<ShareInfo, NodeError> {
        let recipient: MemberPublic = tokens::decode(Kind::Member, member_token)?;
        if recipient.id == self.identity.id() {
            return Err(NodeError::Invalid(
                "inutile de partager un espace avec soi-même".into(),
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
        self.persist(&state)?;
        Ok(ShareInfo {
            token,
            recipient_fingerprint: recipient.fingerprint(),
        })
    }

    /// Accepte un partage reçu. Si l'espace est déjà connu (nouveau partage après une rotation
    /// de clé), met ses clés à jour; sinon l'ajoute sous `name`.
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
            let summary = SpaceSummary::of(existing, space, &me);
            self.persist(&state)?;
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
        let summary = SpaceSummary::of(&name, &space, &me);
        state.spaces.insert(name, space);
        self.persist(&state)?;
        Ok(summary)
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

    /// Retire un lecteur: nouvelle clé d'espace, ré-chiffrement des dossiers, et nouveaux
    /// partages à remettre aux lecteurs restants. Ce que le lecteur retiré a déjà lu lui reste
    /// acquis; il ne lit plus rien de ce qui est publié ensuite.
    pub fn revoke_reader(&self, space: &str, member: &str) -> Result<Vec<RegrantDto>, NodeError> {
        let _guard = self.write_guard();
        let now = self.clock.now();

        let (rotated, remaining) = {
            let mut state = self.state();
            let space = Self::space_mut(&mut state, space)?;
            let target = resolve_member(space.readers().map(|r| r.id), member)?;
            let rotation = space.revoke_reader(&self.identity, target)?;
            let rotated = space.clone();
            self.persist(&state)?; // la rotation est durable avant tout ré-chiffrement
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
        self.persist(&state)?;
        drop(state);
        self.kick_sync();
        Ok(out)
    }

    // ----- Détails --------------------------------------------------------------------

    /// Retrouve les espaces dont on est propriétaire à partir des versions présentes sur
    /// disque. Renvoie le nombre d'espaces ajoutés.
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
                continue; // espace d'un autre membre: il faut son partage pour le lire
            }
            let name = format!("recovered-{}", &id.to_string()[..8]);
            state
                .spaces
                .insert(name, Space::recover(&self.identity, id, head.body.epoch));
            added += 1;
        }
        if added > 0 {
            self.persist(&state)?;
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
        self.state.lock().expect("verrou de l'état empoisonné")
    }

    pub(crate) fn write_guard(&self) -> MutexGuard<'_, ()> {
        self.write_lock
            .lock()
            .expect("verrou d'écriture empoisonné")
    }

    pub(crate) fn persist(&self, state: &State) -> Result<(), NodeError> {
        write_state(
            &self.dir.join(STATE_DIR).join(STATE_FILE),
            &self.state_key,
            state,
        )
    }

    fn load_state(path: &Path, key: &SymmetricKey) -> Result<State, NodeError> {
        let sealed = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
            Err(e) => return Err(e.into()),
        };
        let plain = aead::open(key, &sealed, STATE_AAD)
            .map_err(|_| NodeError::Corrupted("état local illisible ou altéré".into()))?;
        // Format courant d'abord; à défaut, le format précédent, migré.
        canonical::decode::<State>(&plain)
            .or_else(|_| canonical::decode::<StateV1>(&plain).map(State::from))
            .map_err(|_| NodeError::Corrupted("état local invalide".into()))
    }
}

fn write_state(path: &Path, key: &SymmetricKey, state: &State) -> Result<(), NodeError> {
    let plain = canonical::encode(state).map_err(|_| NodeError::Corrupted("état".into()))?;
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
            "nom invalide (1 à {MAX_NAME_CHARS} caractères, sans caractère de contrôle)"
        )));
    }
    Ok(name.to_string())
}

/// Compare deux empreintes sans tenir compte des espaces ni de la casse.
fn normalize_fingerprint(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Retrouve un membre par le début de son identifiant hexadécimal.
fn resolve_member(
    candidates: impl Iterator<Item = MemberId>,
    prefix: &str,
) -> Result<MemberId, NodeError> {
    let prefix = prefix.trim().to_lowercase();
    if prefix.len() < MIN_MEMBER_PREFIX || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(NodeError::Invalid(format!(
            "identifiant de membre invalide: donnez au moins {MIN_MEMBER_PREFIX} caractères hexadécimaux"
        )));
    }
    let mut matches = candidates.filter(|id| id.to_string().starts_with(&prefix));
    match (matches.next(), matches.next()) {
        (Some(id), None) => Ok(id),
        (None, _) => Err(NodeError::Invalid(format!(
            "aucun membre ne correspond à {prefix}"
        ))),
        (Some(_), Some(_)) => Err(NodeError::Invalid(format!(
            "plusieurs membres correspondent à {prefix}: précisez davantage"
        ))),
    }
}

//! Transport: iroh (QUIC), joignable par clé publique.
//!
//! - La clé de l'appareil **est** l'identité réseau: le transport authentifie le pair par sa
//!   clé, chiffre tout, et un identifiant ne peut pas être usurpé.
//! - `presets::Minimal`: aucun service tiers. Pas de relais ni d'annuaire public par défaut:
//!   on se joint par adresses explicites (billet). Le relais du service de rendez-vous
//!   s'ajoutera plus tard, sans changer ce module.
//! - Chaque requête utilise son propre flux: les transferts se font en parallèle sur une
//!   seule connexion.
//!
//! # Mauvais réseaux
//!
//! QUIC retransmet les paquets perdus et s'adapte au débit. Ce module ajoute ce qu'il ne peut
//! pas faire à notre place:
//!
//! - des **délais de stagnation** (voir [`Timeouts`]) au lieu de délais globaux: un lien lent mais
//!   vivant n'échoue pas, un lien mort échoue vite;
//! - des **transferts reprenables** par morceaux: [`PartialChunk`] conserve ce qui a déjà été
//!   reçu, y compris d'un pair à l'autre; un dépôt reprend là où l'hébergeur en est;
//! - des **vérifications d'intégrité** de bout en bout (hash du chunk).

use std::{net::SocketAddr, sync::Arc, time::Duration};

use amana_community::{CommunityId, CommunityUpdate};
use amana_crypto::Hash;
use amana_identity::DeviceId;
use amana_library::{Head, SpaceId};
use amana_storage::ChunkId;
use iroh::{
    endpoint::{presets, Connection, IdleTimeout, PortmapperConfig, QuicTransportConfig},
    Endpoint, EndpointAddr, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey,
};
use iroh_relay::RelayQuicConfig;
use tokio::{task::JoinHandle, time::timeout};
use tracing::{debug, warn};

use crate::{
    server::handle_request,
    wire::{
        read_frame, write_frame, Request, Response, ALPN, MAX_CHUNK_BYTES, MAX_FRAME,
        MAX_HELLO_FRAME, PART_SIZE,
    },
    Backend, Bandwidth, ErrorKind, Limits, NetError, PeerAccess,
};

const ADDRESS_WAIT: Duration = Duration::from_secs(3);

/// Délais du réseau. Tous mesurent l'**absence de progrès**, pas la durée d'une opération.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    /// Attente maximale de l'établissement d'une connexion.
    pub connect: Duration,
    /// Silence toléré pendant la poignée de main.
    pub handshake: Duration,
    /// Silence toléré pendant un échange: sans aucun octet entre-temps, on abandonne.
    pub stall: Duration,
    /// Silence après lequel QUIC déclare la connexion morte.
    pub idle: Duration,
    /// Intervalle des paquets de maintien (garde le lien vivant à travers les box).
    pub keep_alive: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(20),
            handshake: Duration::from_secs(20),
            // Plus long que `idle`: une connexion morte est détectée par QUIC (inactivité), ce
            // délai ne sert qu'aux flux bloqués sur une connexion encore vivante. Sous forte perte,
            // les retransmissions s'espacent par à-coups: abandonner trop tôt coûterait plus cher.
            stall: Duration::from_secs(60),
            idle: Duration::from_secs(30),
            keep_alive: Duration::from_secs(5),
        }
    }
}

/// Algorithme de contrôle de congestion de QUIC.
///
/// Mesures (1 Mio, médiane de 3, simulateur de réseau):
///
/// | lien                                   | CUBIC   | BBR     |
/// |----------------------------------------|---------|---------|
/// | réseau local, ou ADSL sans perte       | 0,2 s / 1,3 s | identique |
/// | perte 2 % / 5 % / 10 % (100 ms d'A/R)  | 8 / 16 / 23 s | 1,2 / 1,4 / 2,0 s |
/// | mobile (10 % de perte, 1 Mio/s, gigue) | 37 s    | 27 s    |
/// | 500 ms d'A/R avec forte gigue, sans perte | 13 s | 17 à 20 s |
///
/// Non mesuré: l'équité envers les autres flux qui partagent la même connexion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Congestion {
    /// BBRv3: estime le débit réel du lien au lieu de réagir à chaque perte. Beaucoup plus rapide
    /// sur un lien qui perd des paquets; un peu moins bon avec une forte gigue sans perte.
    #[default]
    Bbr,
    /// CUBIC (défaut d'iroh): réagit à chaque perte. Plus courtois avec le reste du trafic, mais
    /// il s'effondre sur un lien qui perd des paquets.
    Cubic,
}

/// Réglages du réseau.
#[derive(Clone, Debug)]
pub struct NetworkConfig {
    /// Graine de la clé de l'appareil (32 octets): son identité réseau.
    pub secret_key: [u8; 32],
    /// Adresses UDP d'écoute. `:0` choisit un port libre.
    pub listen: Vec<SocketAddr>,
    /// Adresses publiques supplémentaires à publier dans le billet (redirection de port).
    pub advertise: Vec<SocketAddr>,
    pub timeouts: Timeouts,
    pub congestion: Congestion,
    /// Relais utilisé pour traverser les NAT (repli) et aider au perçage.
    pub relay: Option<RelaySettings>,
    /// Limites de débit initiales (modifiables ensuite par [`Network::bandwidth`]).
    pub limits: Limits,
    /// Demander à la box d'ouvrir un port (UPnP, NAT-PMP, PCP). Actif par défaut.
    pub portmap: bool,
}

/// Relais de rendez-vous: sert de repli chiffré de bout en bout et de point de
/// coordination du perçage de NAT. Il ne voit que du trafic chiffré.
#[derive(Clone, Debug)]
pub struct RelaySettings {
    /// URL du relais (`https://relay.exemple.org`, ou `http://…` pour un relais local).
    pub url: String,
    /// Port UDP de la découverte d'adresse QUIC (optionnel).
    pub quic_port: Option<u16>,
    /// Jeton d'accès du relais, s'il en exige un.
    pub auth_token: Option<String>,
    /// Attente maximale de la connexion au relais au démarrage.
    pub online_wait: Duration,
    /// Certificat(s) d'une autorité à faire confiance **en plus** des autorités habituelles (PEM):
    /// pour un relais à certificat auto-signé ou d'une autorité privée.
    pub extra_ca_pem: Option<Vec<u8>>,
}

impl RelaySettings {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            quic_port: None,
            auth_token: None,
            online_wait: Duration::from_secs(8),
            extra_ca_pem: None,
        }
    }
}

/// Chemin emprunté par une connexion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathKind {
    /// Liaison directe (pair à pair, après perçage éventuel).
    Direct,
    /// Via le relais.
    Relay,
    Unknown,
}

impl NetworkConfig {
    pub fn new(secret_key: [u8; 32]) -> Self {
        Self {
            secret_key,
            listen: vec![SocketAddr::from(([0, 0, 0, 0], 7653))],
            advertise: Vec::new(),
            timeouts: Timeouts::default(),
            congestion: Congestion::default(),
            relay: None,
            limits: Limits::UNLIMITED,
            portmap: true,
        }
    }
}

fn transport_config(
    timeouts: &Timeouts,
    congestion: Congestion,
) -> Result<QuicTransportConfig, NetError> {
    let idle = IdleTimeout::try_from(timeouts.idle)
        .map_err(|e| NetError::Connect(format!("délai d'inactivité invalide: {e}")))?;
    let mut builder = QuicTransportConfig::builder()
        .max_idle_timeout(Some(idle))
        .keep_alive_interval(timeouts.keep_alive)
        .default_path_keep_alive_interval(timeouts.keep_alive)
        // iroh plafonne le délai d'inactivité d'un chemin à 15 s (au-delà il avertit et tronque).
        .default_path_max_idle_timeout(timeouts.idle.min(Duration::from_secs(15)));
    if congestion == Congestion::Bbr {
        builder = builder
            .congestion_controller_factory(Arc::new(noq_proto::congestion::Bbr3Config::default()));
    }
    Ok(builder.build())
}

fn device_of(conn: &Connection) -> DeviceId {
    DeviceId::from_bytes(*conn.remote_id().as_bytes())
}

/// Le point d'accès réseau d'un nœud. Se clone à bas coût (poignée partagée).
#[derive(Clone)]
pub struct Network {
    inner: Arc<NetworkInner>,
}

struct NetworkInner {
    endpoint: Endpoint,
    advertise: Vec<SocketAddr>,
    backend: Arc<dyn Backend>,
    timeouts: Timeouts,
    bandwidth: Arc<Bandwidth>,
    accept_task: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl Network {
    pub async fn start(
        config: NetworkConfig,
        backend: Arc<dyn Backend>,
    ) -> Result<Network, NetError> {
        let timeouts = config.timeouts;
        let relay_mode = match &config.relay {
            None => RelayMode::Disabled,
            Some(r) => {
                let url: RelayUrl = r
                    .url
                    .parse()
                    .map_err(|e| NetError::Connect(format!("URL du relais {}: {e}", r.url)))?;
                let quic = r.quic_port.map(RelayQuicConfig::new);
                let mut rc = RelayConfig::new(url, quic);
                if let Some(t) = &r.auth_token {
                    rc = rc.with_auth_token(t.clone());
                }
                RelayMode::Custom(RelayMap::from(rc))
            }
        };
        let mut builder = Endpoint::builder(presets::Minimal);
        if let Some(pem) = config.relay.as_ref().and_then(|r| r.extra_ca_pem.as_ref()) {
            use rustls_pki_types::{pem::PemObject, CertificateDer};
            let roots = CertificateDer::pem_slice_iter(pem)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| {
                    NetError::Connect(format!("certificat de confiance illisible: {e}"))
                })?;
            if roots.is_empty() {
                return Err(NetError::Connect(
                    "le fichier de certificat de confiance ne contient aucun certificat".into(),
                ));
            }
            builder = builder
                .ca_tls_config(iroh_relay::tls::CaTlsConfig::default().with_extra_roots(roots));
        }
        let mut builder = builder
            .relay_mode(relay_mode)
            .portmapper_config(if config.portmap {
                PortmapperConfig::default()
            } else {
                PortmapperConfig::Disabled
            })
            .secret_key(SecretKey::from_bytes(&config.secret_key))
            .alpns(vec![ALPN.to_vec()])
            .transport_config(transport_config(&timeouts, config.congestion)?)
            .clear_ip_transports();
        for address in &config.listen {
            let text = address.to_string();
            builder = builder
                .bind_addr(text.as_str())
                .map_err(|e| NetError::Connect(format!("adresse d'écoute {address}: {e}")))?;
        }
        let endpoint = builder
            .bind()
            .await
            .map_err(|e| NetError::Connect(format!("ouverture du réseau: {e}")))?;
        if let Some(r) = &config.relay {
            // Au mieux: sans relais joignable, le réseau reste utilisable en direct.
            if timeout(r.online_wait, endpoint.online()).await.is_err() {
                tracing::warn!("relais {} injoignable au démarrage", r.url);
            }
        }

        let bandwidth = Bandwidth::new(config.limits);
        let accept_task = {
            let (endpoint, backend, bandwidth) =
                (endpoint.clone(), backend.clone(), bandwidth.clone());
            tokio::spawn(async move {
                while let Some(incoming) = endpoint.accept().await {
                    let (backend, bandwidth) = (backend.clone(), bandwidth.clone());
                    tokio::spawn(async move {
                        match incoming.await {
                            Ok(conn) => {
                                if let Err(e) =
                                    serve_connection(conn, backend, timeouts, bandwidth).await
                                {
                                    debug!("connexion entrante terminée: {e}");
                                }
                            }
                            Err(e) => debug!("connexion entrante refusée: {e}"),
                        }
                    });
                }
            })
        };

        let network = Network {
            inner: Arc::new(NetworkInner {
                endpoint,
                advertise: config.advertise,
                backend,
                timeouts,
                bandwidth,
                accept_task: std::sync::Mutex::new(Some(accept_task)),
            }),
        };
        // Laisse au transport le temps de découvrir ses adresses locales.
        let started = tokio::time::Instant::now();
        while network.addr().ip_addrs().next().is_none() && started.elapsed() < ADDRESS_WAIT {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(network)
    }

    /// Identité réseau de cet appareil.
    pub fn id(&self) -> DeviceId {
        DeviceId::from_bytes(*self.inner.endpoint.id().as_bytes())
    }

    /// Adresse à communiquer pour qu'un pair puisse nous joindre (billet).
    pub fn addr(&self) -> EndpointAddr {
        let mut addr = self.inner.endpoint.addr();
        for socket in self.inner.endpoint.bound_sockets() {
            if !socket.ip().is_unspecified() {
                addr = addr.with_ip_addr(socket);
            }
        }
        for socket in &self.inner.advertise {
            addr = addr.with_ip_addr(*socket);
        }
        addr
    }

    /// Limites de débit de ce nœud, réglables à chaud.
    pub fn bandwidth(&self) -> &Arc<Bandwidth> {
        &self.inner.bandwidth
    }

    /// Adresses annoncées qui sont joignables depuis Internet (ni privées, ni locales): une
    /// redirection obtenue automatiquement auprès de la box, ou une adresse publiée à la main.
    pub fn public_addrs(&self) -> Vec<SocketAddr> {
        self.addr()
            .ip_addrs()
            .copied()
            .filter(|a| is_public(a.ip()))
            .collect()
    }

    /// Se connecte à un pair et vérifie qu'il est de confiance (poignée de main).
    pub async fn connect(&self, addr: EndpointAddr) -> Result<Peer, NetError> {
        let t = self.inner.timeouts;
        let conn = timeout(t.connect, self.inner.endpoint.connect(addr, ALPN))
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(|e| NetError::Connect(e.to_string()))?;
        let remote = device_of(&conn);

        let handshake = async {
            let (mut send, mut recv) = conn
                .open_bi()
                .await
                .map_err(|e| NetError::Connect(e.to_string()))?;
            write_frame(
                &mut send,
                &Request::Hello(self.inner.backend.hello()),
                t.handshake,
            )
            .await?;
            send.finish()
                .map_err(|e| NetError::Protocol(e.to_string()))?;
            match read_frame::<_, Response>(&mut recv, MAX_HELLO_FRAME, t.handshake).await? {
                Response::Hello(hello) => self
                    .inner
                    .backend
                    .authorize(&remote, &hello)
                    .map_err(Into::into),
                Response::Error { kind, message } => Err(NetError::Remote { kind, message }),
                other => Err(NetError::Protocol(format!("réponse inattendue: {other:?}"))),
            }
        };
        let access = handshake.await.inspect_err(|_| {
            conn.close(1u32.into(), b"handshake failed");
        })?;
        Ok(Peer {
            conn,
            access,
            stall: t.stall,
            bandwidth: self.inner.bandwidth.clone(),
        })
    }

    pub async fn shutdown(&self) {
        self.inner.endpoint.close().await;
        if let Some(task) = self.inner.accept_task.lock().expect("verrou").take() {
            task.abort();
        }
    }
}

/// Accepte une connexion: poignée de main, puis requêtes (un flux chacune).
async fn serve_connection(
    conn: Connection,
    backend: Arc<dyn Backend>,
    t: Timeouts,
    bandwidth: Arc<Bandwidth>,
) -> Result<(), NetError> {
    let remote = device_of(&conn);

    let (mut send, mut recv) = timeout(t.handshake, conn.accept_bi())
        .await
        .map_err(|_| NetError::Timeout)?
        .map_err(|e| NetError::Connect(e.to_string()))?;
    let request: Request = read_frame(&mut recv, MAX_HELLO_FRAME, t.handshake).await?;
    let Request::Hello(hello) = request else {
        return Err(NetError::Protocol(
            "la première requête doit être la poignée de main".into(),
        ));
    };
    let access = match backend.authorize(&remote, &hello) {
        Ok(access) => access,
        Err(e) => {
            let _ = write_frame(
                &mut send,
                &Response::error(ErrorKind::NotAuthorized, e.to_string()),
                t.handshake,
            )
            .await;
            let _ = send.finish();
            // Laisse partir le message de refus avant de couper.
            let _ = timeout(Duration::from_secs(2), conn.closed()).await;
            return Err(NetError::Auth(e));
        }
    };
    write_frame(&mut send, &Response::Hello(backend.hello()), t.handshake).await?;
    send.finish()
        .map_err(|e| NetError::Protocol(e.to_string()))?;

    loop {
        let (mut send, mut recv) = match conn.accept_bi().await {
            Ok(streams) => streams,
            Err(_) => return Ok(()), // le pair a fermé la connexion (ou elle est morte)
        };
        let (backend, access, bandwidth) = (backend.clone(), access.clone(), bandwidth.clone());
        tokio::spawn(async move {
            let request: Request = match read_frame(&mut recv, MAX_FRAME, t.stall).await {
                Ok(r) => r,
                Err(e) => {
                    debug!("requête illisible: {e}");
                    return;
                }
            };
            // Notre téléchargement: un dépôt reçu passe par le limiteur avant d'être traité.
            if let Request::PutChunk { bytes, .. } = &request {
                if bandwidth.down.acquire(bytes.len()).await.is_err() {
                    let busy = Response::error(ErrorKind::Busy, "transferts suspendus");
                    if write_frame(&mut send, &busy, t.stall).await.is_ok() {
                        let _ = send.finish();
                    }
                    return;
                }
            }
            let serves_data = matches!(request, Request::GetChunk { .. });
            if serves_data && bandwidth.up.is_paused() {
                let busy = Response::error(ErrorKind::Busy, "transferts suspendus");
                if write_frame(&mut send, &busy, t.stall).await.is_ok() {
                    let _ = send.finish();
                }
                return;
            }
            let response = tokio::task::spawn_blocking(move || {
                handle_request(backend.as_ref(), &access, request)
            })
            .await
            .unwrap_or_else(|e| {
                warn!("traitement interrompu: {e}");
                Response::error(ErrorKind::Internal, "erreur interne")
            });
            // Notre envoi: les octets d'un chunk servi passent par le limiteur.
            if let Response::Chunk(Some(part)) = &response {
                if bandwidth.up.acquire(part.bytes.len()).await.is_err() {
                    let busy = Response::error(ErrorKind::Busy, "transferts suspendus");
                    let _ = write_frame(&mut send, &busy, t.stall).await;
                    let _ = send.finish();
                    return;
                }
            }
            if write_frame(&mut send, &response, t.stall).await.is_ok() {
                let _ = send.finish();
            }
        });
    }
}

/// Un chunk en cours de téléchargement. Conserve les octets déjà reçus: on peut reprendre après
/// une coupure, ou continuer auprès d'un autre pair.
#[derive(Debug, Clone)]
pub struct PartialChunk {
    id: ChunkId,
    total: Option<u64>,
    bytes: Vec<u8>,
}

impl PartialChunk {
    pub fn new(id: ChunkId) -> Self {
        Self {
            id,
            total: None,
            bytes: Vec::new(),
        }
    }

    pub fn id(&self) -> &ChunkId {
        &self.id
    }

    /// Octets reçus jusqu'ici.
    pub fn received(&self) -> u64 {
        self.bytes.len() as u64
    }

    pub fn is_complete(&self) -> bool {
        self.total == Some(self.received())
    }

    /// Les octets du chunk complet (vérifiés).
    pub fn into_bytes(self) -> Option<Vec<u8>> {
        (self.is_complete() && self.id.matches(&self.bytes)).then_some(self.bytes)
    }

    fn reset(&mut self) {
        self.total = None;
        self.bytes.clear();
    }
}

/// Un pair auquel on est connecté, déjà authentifié.
#[derive(Clone)]
pub struct Peer {
    conn: Connection,
    access: PeerAccess,
    stall: Duration,
    bandwidth: Arc<Bandwidth>,
}

impl Peer {
    pub fn access(&self) -> &PeerAccess {
        &self.access
    }

    pub fn device(&self) -> DeviceId {
        device_of(&self.conn)
    }

    /// Chemin actuellement choisi par le transport (direct ou via le relais).
    pub fn path_kind(&self) -> PathKind {
        for p in self.conn.paths().iter() {
            if p.is_selected() {
                return if p.is_relay() {
                    PathKind::Relay
                } else if p.is_ip() {
                    PathKind::Direct
                } else {
                    PathKind::Unknown
                };
            }
        }
        PathKind::Unknown
    }

    /// La connexion est-elle encore utilisable ?
    pub fn is_open(&self) -> bool {
        self.conn.close_reason().is_none()
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"bye");
    }

    async fn call(&self, request: Request) -> Result<Response, NetError> {
        let stall = self.stall;
        // Notre envoi: un dépôt passe par le limiteur avant de partir.
        if let Request::PutChunk { bytes, .. } = &request {
            self.bandwidth
                .up
                .acquire(bytes.len())
                .await
                .map_err(|_| busy_error())?;
        }
        let (mut send, mut recv) = timeout(stall, self.conn.open_bi())
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(|e| NetError::Connect(e.to_string()))?;
        write_frame(&mut send, &request, stall).await?;
        send.finish()
            .map_err(|e| NetError::Protocol(e.to_string()))?;
        let response = read_frame::<_, Response>(&mut recv, MAX_FRAME, stall).await?;
        // Notre téléchargement: freiner la lecture suivante ralentit l'émetteur (contrôle de flux).
        if let Response::Chunk(Some(part)) = &response {
            self.bandwidth
                .down
                .acquire(part.bytes.len())
                .await
                .map_err(|_| busy_error())?;
        }
        match response {
            Response::Error { kind, message } => Err(NetError::Remote { kind, message }),
            ok => Ok(ok),
        }
    }

    /// Continue le téléchargement de `partial`, morceau par morceau, jusqu'à ce que le chunk soit
    /// complet et vérifié. Renvoie `false` si ce pair n'a pas le chunk.
    ///
    /// En cas d'erreur (coupure, délai), `partial` garde ce qui a été reçu: rappeler cette
    /// méthode, avec ce pair rétabli ou un autre, reprend à l'octet où l'on s'est arrêté.
    pub async fn resume_chunk(&self, partial: &mut PartialChunk) -> Result<bool, NetError> {
        loop {
            if partial.is_complete() {
                if partial.id.matches(&partial.bytes) {
                    return Ok(true);
                }
                partial.reset(); // un morceau était faux: on recommence proprement
                return Err(NetError::HashMismatch);
            }
            let offset = partial.received();
            let response = self
                .call(Request::GetChunk {
                    id: partial.id,
                    offset,
                    max_len: PART_SIZE as u32,
                })
                .await?;
            let part = match response {
                Response::Chunk(Some(part)) => part,
                Response::Chunk(None) => return Ok(false),
                other => return unexpected(other),
            };
            if part.offset != offset || part.total > MAX_CHUNK_BYTES {
                return Err(NetError::Protocol("morceau incohérent".into()));
            }
            match partial.total {
                Some(total) if total != part.total => {
                    partial.reset();
                    return Err(NetError::Protocol(
                        "la taille du chunk diffère d'un pair à l'autre".into(),
                    ));
                }
                _ => partial.total = Some(part.total),
            }
            if part.bytes.is_empty() && offset < part.total {
                return Err(NetError::Protocol("morceau vide: aucun progrès".into()));
            }
            if offset + part.bytes.len() as u64 > part.total {
                return Err(NetError::Protocol("morceau hors des limites".into()));
            }
            partial.bytes.extend_from_slice(&part.bytes);
        }
    }

    /// Un chunk entier, vérifié: les octets rendus correspondent toujours à `id`.
    /// `None` si le pair ne l'a pas. (Pour reprendre après une erreur, voir [`Peer::resume_chunk`].)
    pub async fn get_chunk(&self, id: &ChunkId) -> Result<Option<Vec<u8>>, NetError> {
        let mut partial = PartialChunk::new(*id);
        if self.resume_chunk(&mut partial).await? {
            Ok(partial.into_bytes())
        } else {
            Ok(None)
        }
    }

    /// Une page des chunks que cet hébergeur détient pour nous, après `after` exclu.
    pub async fn list_hosted(
        &self,
        after: Option<ChunkId>,
        limit: u32,
    ) -> Result<(Vec<ChunkId>, bool), NetError> {
        match self.call(Request::ListHosted { after, limit }).await? {
            Response::HostedList { ids, more } => Ok((ids, more)),
            other => unexpected(other),
        }
    }

    /// Demande à cet hébergeur d'oublier ces chunks. Renvoie combien il en a supprimé.
    pub async fn drop_chunks(&self, ids: Vec<ChunkId>) -> Result<usize, NetError> {
        match self.call(Request::DropChunks { ids }).await? {
            Response::Dropped(n) => Ok(n),
            other => unexpected(other),
        }
    }

    /// Défie un hébergeur: détient-il **maintenant** les octets `[offset, offset+len)` de ce chunk ?
    /// Renvoie sa preuve (à comparer à [`crate::challenge_proof`]) ou `None` s'il ne l'a pas.
    pub async fn challenge(
        &self,
        id: ChunkId,
        nonce: [u8; 32],
        offset: u64,
        len: u32,
    ) -> Result<Option<amana_crypto::Hash>, NetError> {
        match self
            .call(Request::Challenge {
                id,
                nonce,
                offset,
                len,
            })
            .await?
        {
            Response::Proof(proof) => Ok(proof),
            other => unexpected(other),
        }
    }

    pub async fn have_chunks(&self, ids: &[ChunkId]) -> Result<Vec<bool>, NetError> {
        match self.call(Request::HaveChunks { ids: ids.to_vec() }).await? {
            Response::Have(flags) if flags.len() == ids.len() => Ok(flags),
            other => unexpected(other),
        }
    }

    /// Confie un chunk à héberger, morceau par morceau. **Reprend** là où l'hébergeur en est:
    /// rappeler cette méthode après une coupure n'envoie que ce qui manque. Renvoie `true` si
    /// le chunk n'était pas encore hébergé.
    pub async fn put_chunk(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, NetError> {
        let total = bytes.len() as u64;
        let mut offset = 0u64;
        // Pour un gros chunk, on demande d'abord où en est l'hébergeur (morceau vide): inutile
        // de renvoyer ce qu'il a déjà après une coupure.
        let mut probe = total as usize > PART_SIZE;
        let mut stagnation = 0;
        loop {
            let end = if probe {
                offset
            } else {
                (offset + PART_SIZE as u64).min(total)
            };
            let part = bytes[offset as usize..end as usize].to_vec();
            probe = false;
            let progress = match self
                .call(Request::PutChunk {
                    id,
                    total,
                    offset,
                    bytes: part,
                })
                .await?
            {
                Response::Put(progress) => progress,
                other => return unexpected(other),
            };
            if progress.complete {
                return Ok(progress.newly);
            }
            if progress.next_offset > total {
                return Err(NetError::Protocol("reprise au-delà de la fin".into()));
            }
            if progress.next_offset <= offset && progress.next_offset == end {
                stagnation += 1;
            } else {
                stagnation = 0;
            }
            if stagnation > 3 {
                return Err(NetError::Protocol("le dépôt n'avance pas".into()));
            }
            offset = progress.next_offset;
        }
    }

    pub async fn head_tip(&self, space: SpaceId) -> Result<Option<(u64, Hash)>, NetError> {
        match self.call(Request::HeadTip { space }).await? {
            Response::Tip(tip) => Ok(tip),
            other => unexpected(other),
        }
    }

    pub async fn get_heads(
        &self,
        space: SpaceId,
        after_seq: Option<u64>,
    ) -> Result<Vec<Head>, NetError> {
        match self.call(Request::GetHeads { space, after_seq }).await? {
            Response::Heads(heads) => Ok(heads),
            other => unexpected(other),
        }
    }

    pub async fn put_heads(&self, heads: Vec<Head>) -> Result<(), NetError> {
        match self.call(Request::PutHeads { heads }).await? {
            Response::Stored => Ok(()),
            other => unexpected(other),
        }
    }

    pub async fn get_roster(
        &self,
        community: CommunityId,
    ) -> Result<Vec<CommunityUpdate>, NetError> {
        match self.call(Request::GetRoster { community }).await? {
            Response::Roster(updates) => Ok(updates),
            other => unexpected(other),
        }
    }

    pub async fn push_roster(
        &self,
        community: CommunityId,
        updates: Vec<CommunityUpdate>,
    ) -> Result<(usize, usize), NetError> {
        match self
            .call(Request::PushRoster { community, updates })
            .await?
        {
            Response::Applied { applied, rejected } => Ok((applied, rejected)),
            other => unexpected(other),
        }
    }

    /// (octets utilisés, quota) de l'hébergement que ce pair nous offre.
    pub async fn hosting_status(&self) -> Result<(u64, u64), NetError> {
        match self.call(Request::HostingStatus).await? {
            Response::Hosting { used, quota } => Ok((used, quota)),
            other => unexpected(other),
        }
    }
}

fn unexpected<T>(response: Response) -> Result<T, NetError> {
    Err(NetError::Protocol(format!(
        "réponse inattendue du pair: {response:?}"
    )))
}

fn busy_error() -> NetError {
    NetError::Remote {
        kind: ErrorKind::Busy,
        message: "transferts suspendus sur ce nœud".into(),
    }
}

/// Adresse routable sur Internet (exclut boucle locale, privées, lien local, CGNAT 100.64/10).
pub(crate) fn is_public(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_unspecified()
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || (o[0] == 100 && (64..128).contains(&o[1])))
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            !(v6.is_unspecified()
                || v6.is_loopback()
                || (seg[0] & 0xfe00) == 0xfc00 // fc00::/7 privée
                || (seg[0] & 0xffc0) == 0xfe80) // fe80::/10 lien local
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_public;

    #[test]
    fn classifies_addresses() {
        for private in [
            "127.0.0.1",
            "192.168.1.5",
            "10.0.0.2",
            "172.16.4.1",
            "169.254.1.1",
            "100.64.0.1",
            "100.127.255.255",
            "::1",
            "fe80::1",
            "fd00::1",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in ["82.65.1.1", "100.128.0.1", "2a01:e0a::1"] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }
}

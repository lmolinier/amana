//! Transport: iroh (QUIC), reachable by public key.
//!
//! - The device key **is** the network identity: the transport authenticates the peer by its
//!   key, encrypts everything, and an identifier cannot be spoofed.
//! - `presets::Minimal`: no third-party service. No relay or public directory by default: peers
//!   are reached by explicit addresses (ticket). The rendezvous service's relay will be added
//!   later, without changing this module.
//! - Each request uses its own stream: transfers run in parallel over a single connection.
//!
//! # Bad networks
//!
//! QUIC retransmits lost packets and adapts to the available throughput. This module adds what
//! it cannot do for us:
//!
//! - **stall timeouts** (see [`Timeouts`]) instead of global timeouts: a slow but alive link
//!   does not fail, a dead link fails fast;
//! - **resumable transfers** in pieces: [`PartialChunk`] keeps what has already been received,
//!   even from one peer to another; an upload resumes where the host currently is;
//! - end-to-end **integrity checks** (chunk hash).

use amana_shared_kernel::LockExt;
use std::{net::SocketAddr, sync::Arc, time::Duration};

use amana_community::{CommunityId, CommunityUpdate};
use amana_crypto::Hash;
use amana_identity::DeviceId;
use amana_library::{Head, SpaceId};
use amana_storage::ChunkId;
use iroh::{
    endpoint::{presets, Connection, IdleTimeout, PortmapperConfig, QuicTransportConfig, VarInt},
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

/// Network timeouts. All of them measure **lack of progress**, not the duration of an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    /// Maximum wait for a connection to be established.
    pub connect: Duration,
    /// Silence tolerated during the handshake.
    pub handshake: Duration,
    /// Silence tolerated during an exchange: with no byte in the meantime, we give up.
    pub stall: Duration,
    /// Silence after which QUIC declares the connection dead.
    pub idle: Duration,
    /// Interval of keep-alive packets (keeps the link alive through home routers).
    pub keep_alive: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(20),
            handshake: Duration::from_secs(20),
            // Longer than `idle`: a dead connection is detected by QUIC (inactivity), this timeout
            // only serves streams blocked on a still-alive connection. Under heavy loss,
            // retransmissions come in irregular bursts: giving up too early would cost more.
            stall: Duration::from_secs(60),
            idle: Duration::from_secs(30),
            keep_alive: Duration::from_secs(5),
        }
    }
}

/// QUIC congestion control algorithm.
///
/// Measurements (1 MiB, median of 3, network simulator):
///
/// | link                                   | CUBIC   | BBR     |
/// |----------------------------------------|---------|---------|
/// | local network, or lossless ADSL        | 0.2 s / 1.3 s | identical |
/// | loss 2 % / 5 % / 10 % (100 ms RTT)     | 8 / 16 / 23 s | 1.2 / 1.4 / 2.0 s |
/// | mobile (10 % loss, 1 MiB/s, jitter)    | 37 s    | 27 s    |
/// | 500 ms RTT with heavy jitter, no loss  | 13 s    | 17 to 20 s |
///
/// Not measured: fairness toward other streams sharing the same connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Congestion {
    /// BBRv3: estimates the link's real throughput instead of reacting to every loss. Much faster
    /// on a link that drops packets; slightly worse with heavy jitter and no loss.
    #[default]
    Bbr,
    /// CUBIC (iroh's default): reacts to every loss. Friendlier to other traffic, but it
    /// collapses on a link that drops packets.
    Cubic,
}

/// Network settings.
#[derive(Clone, Debug)]
pub struct NetworkConfig {
    /// Seed of the device key (32 bytes): its network identity.
    pub secret_key: [u8; 32],
    /// UDP listen addresses. `:0` picks a free port.
    pub listen: Vec<SocketAddr>,
    /// Additional public addresses to publish in the ticket (port forwarding).
    pub advertise: Vec<SocketAddr>,
    pub timeouts: Timeouts,
    pub congestion: Congestion,
    /// Relay used to traverse NATs (fallback) and to help hole punching.
    pub relay: Option<RelaySettings>,
    /// Initial rate limits (can later be changed through [`Network::bandwidth`]).
    pub limits: Limits,
    /// Ask the home router to open a port (UPnP, NAT-PMP, PCP). Enabled by default.
    pub portmap: bool,
    /// Serves the remote control channel (thin clients). Without it, control connections are
    /// refused.
    pub control: Option<crate::ControlHook>,
    /// Serves the route directory (to any endpoint). Without it, directory connections are
    /// refused.
    pub directory: Option<crate::DirectoryHook>,
}

/// Rendezvous relay: serves as an end-to-end encrypted fallback and as a coordination point
/// for NAT hole punching. It only sees encrypted traffic.
#[derive(Clone, Debug)]
pub struct RelaySettings {
    /// Relay URL (`https://relay.example.org`, or `http://...` for a local relay).
    pub url: String,
    /// UDP port of QUIC address discovery (optional).
    pub quic_port: Option<u16>,
    /// Relay access token, if it requires one.
    pub auth_token: Option<String>,
    /// Maximum wait for the relay connection at startup.
    pub online_wait: Duration,
    /// Certificate(s) of an authority to trust **in addition to** the usual authorities (PEM):
    /// for a relay with a self-signed certificate or one from a private authority.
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

/// Path taken by a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathKind {
    /// Direct link (peer to peer, after hole punching if needed).
    Direct,
    /// Via the relay.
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
            control: None,
            directory: None,
        }
    }
}

/// Streams a peer may have open on one connection.
const MAX_STREAMS: u32 = 32;
/// What a peer may have sent and not yet been read, over all the streams of one connection.
const CONNECTION_WINDOW: u32 = 16 * 1024 * 1024;

fn transport_config(
    timeouts: &Timeouts,
    congestion: Congestion,
) -> Result<QuicTransportConfig, NetError> {
    let idle = IdleTimeout::try_from(timeouts.idle)
        .map_err(|e| NetError::Connect(format!("invalid idle timeout: {e}")))?;
    let mut builder = QuicTransportConfig::builder()
        .max_idle_timeout(Some(idle))
        .keep_alive_interval(timeouts.keep_alive)
        .default_path_keep_alive_interval(timeouts.keep_alive)
        // iroh caps a path's idle timeout at 15 s (beyond that it warns and truncates).
        .default_path_max_idle_timeout(timeouts.idle.min(Duration::from_secs(15)))
        // What one peer may hold in this node's memory. The defaults (100 streams of 1.25 MB, and
        // no limit on all of them together) let one authorized device pin 125 MB, several of them
        // the whole machine. A phone sends a handful of files at once, and a node fetches chunks
        // a few at a time.
        .max_concurrent_bidi_streams(VarInt::from_u32(MAX_STREAMS))
        .receive_window(VarInt::from_u32(CONNECTION_WINDOW));
    if congestion == Congestion::Bbr {
        builder = builder
            .congestion_controller_factory(Arc::new(noq_proto::congestion::Bbr3Config::default()));
    }
    Ok(builder.build())
}

fn device_of(conn: &Connection) -> DeviceId {
    DeviceId::from_bytes(*conn.remote_id().as_bytes())
}

/// A node's network entry point. Cheap to clone (shared handle).
#[derive(Clone)]
pub struct Network {
    inner: Arc<NetworkInner>,
}

struct NetworkInner {
    endpoint: Endpoint,
    advertise: Vec<SocketAddr>,
    /// Public addresses that directory nodes saw us from (see `observe_address`).
    observed: std::sync::Mutex<Vec<SocketAddr>>,
    backend: Arc<dyn Backend>,
    timeouts: Timeouts,
    bandwidth: Arc<Bandwidth>,
    accept_task: std::sync::Mutex<Option<JoinHandle<()>>>,
    sessions: Arc<crate::debug::ControlSessions>,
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
                    .map_err(|e| NetError::Connect(format!("relay URL {}: {e}", r.url)))?;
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
                .map_err(|e| NetError::Connect(format!("unreadable trusted certificate: {e}")))?;
            if roots.is_empty() {
                return Err(NetError::Connect(
                    "the trusted certificate file contains no certificate".into(),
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
            .alpns(vec![
                ALPN.to_vec(),
                crate::CONTROL_ALPN.to_vec(),
                crate::DIRECTORY_ALPN.to_vec(),
            ])
            .transport_config(transport_config(&timeouts, config.congestion)?)
            .clear_ip_transports();
        for address in &config.listen {
            let text = address.to_string();
            builder = builder
                .bind_addr(text.as_str())
                .map_err(|e| NetError::Connect(format!("listen address {address}: {e}")))?;
        }
        let endpoint = builder
            .bind()
            .await
            .map_err(|e| NetError::Connect(format!("opening the network: {e}")))?;
        if let Some(r) = &config.relay {
            // Best-effort: without a reachable relay, the network remains usable directly.
            if timeout(r.online_wait, endpoint.online()).await.is_err() {
                tracing::warn!("relay {} unreachable at startup", r.url);
            }
        }

        let bandwidth = Bandwidth::new(config.limits);
        let sessions = Arc::new(crate::debug::ControlSessions::default());
        let accept_task = {
            let sessions = sessions.clone();
            let (endpoint, backend, bandwidth, control, directory) = (
                endpoint.clone(),
                backend.clone(),
                bandwidth.clone(),
                config.control.clone(),
                config.directory.clone(),
            );
            tokio::spawn(async move {
                // The tasks of the connections belong to this one: when it is stopped (see
                // `shutdown`), so are they, instead of lingering with the node already gone.
                let mut connections = tokio::task::JoinSet::new();
                loop {
                    let incoming = tokio::select! {
                        incoming = endpoint.accept() => incoming,
                        // Finished connections are collected as they go.
                        Some(_) = connections.join_next(), if !connections.is_empty() => continue,
                    };
                    let Some(incoming) = incoming else { break };
                    let sessions = sessions.clone();
                    let (backend, bandwidth, control, directory) = (
                        backend.clone(),
                        bandwidth.clone(),
                        control.clone(),
                        directory.clone(),
                    );
                    connections.spawn(async move {
                        match incoming.await {
                            Ok(conn) if conn.alpn() == crate::CONTROL_ALPN => match control {
                                Some(hook) => {
                                    crate::control::serve_control(
                                        conn,
                                        hook.0,
                                        timeouts.stall,
                                        sessions,
                                    )
                                    .await
                                }
                                None => conn.close(1u32.into(), b"control not enabled"),
                            },
                            Ok(conn) if conn.alpn() == crate::DIRECTORY_ALPN => match directory {
                                Some(hook) => {
                                    crate::directory::serve_directory(conn, hook.0, timeouts.stall)
                                        .await
                                }
                                None => conn.close(1u32.into(), b"directory not enabled"),
                            },
                            Ok(conn) => {
                                if let Err(e) =
                                    serve_connection(conn, backend, timeouts, bandwidth).await
                                {
                                    debug!("incoming connection ended: {e}");
                                }
                            }
                            Err(e) => debug!("incoming connection refused: {e}"),
                        }
                    });
                }
            })
        };

        let network = Network {
            inner: Arc::new(NetworkInner {
                endpoint,
                advertise: config.advertise,
                observed: std::sync::Mutex::new(Vec::new()),
                backend,
                timeouts,
                bandwidth,
                accept_task: std::sync::Mutex::new(Some(accept_task)),
                sessions,
            }),
        };
        // Give the transport time to discover its local addresses.
        let started = tokio::time::Instant::now();
        while network.addr().ip_addrs().next().is_none() && started.elapsed() < ADDRESS_WAIT {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(network)
    }

    /// The connections to the control channel seen lately, newest first.
    pub fn control_sessions(&self) -> Vec<crate::ControlSessionInfo> {
        self.inner.sessions.list()
    }

    /// Tells the network that the device changed network (Wi-Fi to mobile data, or the reverse):
    /// the addresses are looked at again and the relay connection is made again if it broke.
    /// Android does not let native code watch for it, so the app says it.
    pub async fn network_changed(&self) {
        self.inner.endpoint.network_change().await;
    }

    /// State of the connection to each relay this node uses.
    pub fn relay_status(&self) -> Vec<crate::RelayState> {
        use iroh::Watcher;
        self.inner
            .endpoint
            .home_relay_status()
            .get()
            .iter()
            .map(|r| crate::RelayState {
                url: r.url().to_string(),
                connected: r.is_connected(),
                error: r.last_error().map(|e| e.to_string()),
                denied: r.auth_denied_reason().map(str::to_string),
            })
            .collect()
    }

    /// Network identity of this device.
    pub fn id(&self) -> DeviceId {
        DeviceId::from_bytes(*self.inner.endpoint.id().as_bytes())
    }

    /// Address to share so that a peer can reach us (ticket).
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
        for socket in self.inner.observed.locked().iter() {
            addr = addr.with_ip_addr(*socket);
        }
        addr
    }

    /// Replaces the public addresses that other nodes saw this one from. Only routable
    /// addresses are kept, and at most a few: they are hints, like any address of a ticket.
    pub fn set_observed_addrs(&self, addrs: Vec<SocketAddr>) {
        let mut kept: Vec<SocketAddr> = Vec::new();
        for a in addrs {
            if is_public(a.ip()) && !kept.contains(&a) && kept.len() < 4 {
                kept.push(a);
            }
        }
        *self.inner.observed.locked() = kept;
    }

    /// Asks the directory node at `addr` which address it sees this node from: the public
    /// address (with the port the router chose) that others can reach it at. No relay needed;
    /// the answer is not authenticated beyond the node's identity, so it is only a hint.
    pub async fn observe_address(&self, addr: EndpointAddr) -> Result<SocketAddr, NetError> {
        let t = self.inner.timeouts;
        let connect = t.connect.min(Duration::from_secs(6));
        let conn = timeout(
            connect,
            self.inner.endpoint.connect(addr, crate::DIRECTORY_ALPN),
        )
        .await
        .map_err(|_| NetError::Timeout)?
        .map_err(|e| NetError::Connect(e.to_string()))?;
        let seen = crate::directory::observe_exchange(&conn, t.stall).await;
        conn.close(0u32.into(), b"done");
        seen?.ok_or_else(|| NetError::Connect("the node did not report an address".into()))
    }

    /// Rate limits of this node, adjustable on the fly.
    pub fn bandwidth(&self) -> &Arc<Bandwidth> {
        &self.inner.bandwidth
    }

    /// Advertised addresses that are reachable from the Internet (neither private nor local): a
    /// port mapping obtained automatically from the home router, or a manually published address.
    pub fn public_addrs(&self) -> Vec<SocketAddr> {
        self.addr()
            .ip_addrs()
            .copied()
            .filter(|a| is_public(a.ip()))
            .collect()
    }

    /// Connects to a node's remote control channel. The node decides whether this device's key is
    /// allowed to send requests; a refusal shows up on the first call.
    pub async fn connect_control(
        &self,
        addr: EndpointAddr,
    ) -> Result<crate::ControlClient, NetError> {
        let t = self.inner.timeouts;
        let conn = timeout(
            t.connect,
            self.inner.endpoint.connect(addr, crate::CONTROL_ALPN),
        )
        .await
        .map_err(|_| NetError::Timeout)?
        .map_err(|e| NetError::Connect(e.to_string()))?;
        Ok(crate::ControlClient::new(conn, t.stall))
    }

    /// Sends one request to the route directory of the node at `addr` and returns its answer.
    /// No trust relationship is needed on either side.
    pub async fn directory_call(
        &self,
        addr: EndpointAddr,
        request: &[u8],
    ) -> Result<Vec<u8>, NetError> {
        let t = self.inner.timeouts;
        // A directory node that does not answer quickly is skipped for another one.
        let connect = t.connect.min(Duration::from_secs(6));
        let conn = timeout(
            connect,
            self.inner.endpoint.connect(addr, crate::DIRECTORY_ALPN),
        )
        .await
        .map_err(|_| NetError::Timeout)?
        .map_err(|e| NetError::Connect(e.to_string()))?;
        let answer = crate::directory::directory_exchange(&conn, request, t.stall).await;
        conn.close(0u32.into(), b"done");
        answer
    }

    /// Connects to a peer and checks that it is trusted (handshake).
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
                other => Err(NetError::Protocol(format!(
                    "unexpected response: {other:?}"
                ))),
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
        if let Some(task) = self.inner.accept_task.locked().take() {
            task.abort();
        }
    }
}

/// Accepts a connection: handshake, then requests (one stream each).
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
            "the first request must be the handshake".into(),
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
            // Let the refusal message go out before closing.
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
            Err(_) => return Ok(()), // the peer closed the connection (or it died)
        };
        let (backend, access, bandwidth) = (backend.clone(), access.clone(), bandwidth.clone());
        tokio::spawn(async move {
            let request: Request = match read_frame(&mut recv, MAX_FRAME, t.stall).await {
                Ok(r) => r,
                Err(e) => {
                    debug!("unreadable request: {e}");
                    return;
                }
            };
            // Our download: a received upload goes through the limiter before being processed.
            if let Request::PutChunk { bytes, .. } = &request {
                if bandwidth.down.acquire(bytes.len()).await.is_err() {
                    let busy = Response::error(ErrorKind::Busy, "transfers suspended");
                    if write_frame(&mut send, &busy, t.stall).await.is_ok() {
                        let _ = send.finish();
                    }
                    return;
                }
            }
            let serves_data = matches!(request, Request::GetChunk { .. });
            if serves_data && bandwidth.up.is_paused() {
                let busy = Response::error(ErrorKind::Busy, "transfers suspended");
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
                warn!("processing interrupted: {e}");
                Response::error(ErrorKind::Internal, "internal error")
            });
            // Our upload: the bytes of a served chunk go through the limiter.
            if let Response::Chunk(Some(part)) = &response {
                if bandwidth.up.acquire(part.bytes.len()).await.is_err() {
                    let busy = Response::error(ErrorKind::Busy, "transfers suspended");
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

/// A chunk being downloaded. Keeps the bytes already received: we can resume after an
/// interruption, or continue with another peer.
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

    /// Bytes received so far.
    pub fn received(&self) -> u64 {
        self.bytes.len() as u64
    }

    pub fn is_complete(&self) -> bool {
        self.total == Some(self.received())
    }

    /// The bytes of the complete chunk (verified).
    pub fn into_bytes(self) -> Option<Vec<u8>> {
        (self.is_complete() && self.id.matches(&self.bytes)).then_some(self.bytes)
    }

    fn reset(&mut self) {
        self.total = None;
        self.bytes.clear();
    }
}

/// A peer we are connected to, already authenticated.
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

    /// Path currently chosen by the transport (direct or via the relay).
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

    /// Is the connection still usable?
    pub fn is_open(&self) -> bool {
        self.conn.close_reason().is_none()
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"bye");
    }

    async fn call(&self, request: Request) -> Result<Response, NetError> {
        let stall = self.stall;
        // Our upload: an upload goes through the limiter before leaving.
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
        // Our download: throttling the next read slows the sender down (flow control).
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

    /// Continues downloading `partial`, piece by piece, until the chunk is complete and verified.
    /// Returns `false` if this peer does not have the chunk.
    ///
    /// On error (interruption, timeout), `partial` keeps what was received: calling this method
    /// again, with this peer reconnected or another one, resumes at the byte where it stopped.
    pub async fn resume_chunk(&self, partial: &mut PartialChunk) -> Result<bool, NetError> {
        loop {
            if partial.is_complete() {
                if partial.id.matches(&partial.bytes) {
                    return Ok(true);
                }
                partial.reset(); // a piece was wrong: start over cleanly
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
                return Err(NetError::Protocol("inconsistent piece".into()));
            }
            match partial.total {
                Some(total) if total != part.total => {
                    partial.reset();
                    return Err(NetError::Protocol(
                        "the chunk size differs between peers".into(),
                    ));
                }
                _ => partial.total = Some(part.total),
            }
            if part.bytes.is_empty() && offset < part.total {
                return Err(NetError::Protocol("empty piece: no progress".into()));
            }
            if offset + part.bytes.len() as u64 > part.total {
                return Err(NetError::Protocol("piece out of bounds".into()));
            }
            partial.bytes.extend_from_slice(&part.bytes);
        }
    }

    /// A whole chunk, verified: the returned bytes always match `id`.
    /// `None` if the peer does not have it. (To resume after an error, see [`Peer::resume_chunk`].)
    pub async fn get_chunk(&self, id: &ChunkId) -> Result<Option<Vec<u8>>, NetError> {
        let mut partial = PartialChunk::new(*id);
        if self.resume_chunk(&mut partial).await? {
            Ok(partial.into_bytes())
        } else {
            Ok(None)
        }
    }

    /// A page of the chunks this host holds for us, after `after` (exclusive).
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

    /// Asks this host to forget these chunks. Returns how many it removed.
    pub async fn drop_chunks(&self, ids: Vec<ChunkId>) -> Result<usize, NetError> {
        match self.call(Request::DropChunks { ids }).await? {
            Response::Dropped(n) => Ok(n),
            other => unexpected(other),
        }
    }

    /// Asks this host to forget the versions of a deleted space.
    pub async fn drop_space(&self, space: SpaceId) -> Result<(), NetError> {
        match self.call(Request::DropSpace { space }).await? {
            Response::Dropped(_) => Ok(()),
            other => unexpected(other),
        }
    }

    /// Challenges a host: does it hold **right now** the bytes `[offset, offset+len)` of this chunk?
    /// Returns its proof (to compare with [`crate::challenge_proof`]) or `None` if it does not.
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

    /// Entrusts a chunk to be hosted, piece by piece. **Resumes** where the host currently is:
    /// calling this method again after an interruption only sends what is missing. Returns
    /// `true` if the chunk was not yet hosted.
    pub async fn put_chunk(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, NetError> {
        let total = bytes.len() as u64;
        let mut offset = 0u64;
        // For a large chunk, first ask where the host currently is (empty piece): no need to
        // resend what it already has after an interruption.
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
                return Err(NetError::Protocol("resume point beyond the end".into()));
            }
            if progress.next_offset <= offset && progress.next_offset == end {
                stagnation += 1;
            } else {
                stagnation = 0;
            }
            if stagnation > 3 {
                return Err(NetError::Protocol("the upload is not progressing".into()));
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

    /// (bytes used, quota) of the hosting this peer offers us.
    pub async fn hosting_status(&self) -> Result<(u64, u64), NetError> {
        match self.call(Request::HostingStatus).await? {
            Response::Hosting { used, quota } => Ok((used, quota)),
            other => unexpected(other),
        }
    }
}

fn unexpected<T>(response: Response) -> Result<T, NetError> {
    Err(NetError::Protocol(format!(
        "unexpected response from the peer: {response:?}"
    )))
}

fn busy_error() -> NetError {
    NetError::Remote {
        kind: ErrorKind::Busy,
        message: "transfers suspended on this node".into(),
    }
}

/// Internet-routable address (excludes loopback, private, link-local, CGNAT 100.64/10).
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
                || (seg[0] & 0xfe00) == 0xfc00 // fc00::/7 private
                || (seg[0] & 0xffc0) == 0xfe80) // fe80::/10 link-local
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

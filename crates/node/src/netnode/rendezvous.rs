//! Rendezvous service: publish this node's routes, find those of another member.
//!
//! The service is a **directory**, not an authority: we ask it "where is this device?", and
//! the connection itself (QUIC, device key, community certificates) decides whether the peer
//! is the right one and whether it is trusted. A service that lies or goes down only causes delays.

use amana_shared_kernel::LockExt;
use std::sync::Mutex;

use amana_identity::MemberId;
use amana_rendezvous_client::{Client, ClientError};
use amana_rendezvous_proto::{member_from_hex, Route, MAX_ADDRS, ROUTE_TTL_SECS};

use super::*;
use crate::dto::RendezvousStatus;

/// The configured service and what is known about the last publication.
pub(crate) struct RendezvousState {
    url: String,
    client: Client,
    status: Mutex<(Option<u64>, Option<String>)>,
    /// Service on the same machine (development, tests): local addresses then make sense.
    publish_local: bool,
}

impl RendezvousState {
    pub(crate) fn new(url: &str) -> Self {
        Self {
            url: url.trim_end_matches('/').to_string(),
            client: Client::new(url),
            status: Mutex::new((None, None)),
            publish_local: is_local_url(url),
        }
    }
}

fn client_err(e: ClientError) -> NodeError {
    NodeError::Network(e.to_string())
}

/// Is an address worth publishing? Neither a link-local address, nor (except for a local
/// service) a loopback: nobody else can reach them.
fn publishable(addr: &SocketAddr, allow_loopback: bool) -> bool {
    let ip = addr.ip();
    if ip.is_unspecified() || ip.is_multicast() || is_link_local(&ip) {
        return false;
    }
    allow_loopback || !ip.is_loopback()
}

fn is_local_url(url: &str) -> bool {
    let host = url
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    ["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .any(|h| host.starts_with(h))
}

fn is_link_local(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_link_local(),
        std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// A member can be given as a hexadecimal public key, or by their `amana-member:…` token.
fn parse_member(text: &str) -> Result<MemberId, NodeError> {
    let text = text.trim();
    if let Ok(id) = member_from_hex(text) {
        return Ok(id);
    }
    let public: amana_identity::MemberPublic =
        tokens::decode(Kind::Member, text).map_err(|_| {
            NodeError::Invalid("unreadable member (hexadecimal key or amana-member:… token)".into())
        })?;
    Ok(public.id)
}

impl Node {
    /// The route of this device: certificate, relay, useful addresses.
    pub(super) fn own_route(&self, net: &NetState, allow_loopback: bool) -> Route {
        let addr = net.network.addr();
        let mut addrs: Vec<String> = addr
            .ip_addrs()
            .filter(|a| publishable(a, allow_loopback))
            .map(|a| a.to_string())
            .collect();
        addrs.truncate(MAX_ADDRS);
        let relay = addr
            .relay_urls()
            .next()
            .map(|u| u.to_string().trim_end_matches('/').to_string());
        Route {
            cert: self.device_cert.clone(),
            relay,
            addrs,
            published_at: self.clock.now().as_secs(),
        }
    }

    /// Publishes this device's route now: to the central service if one is configured, and to the
    /// directory nodes this node knows. It succeeds if at least one of them accepted it.
    pub fn rendezvous_publish(&self) -> Result<(), NodeError> {
        let net = self.net_required()?;
        let mut outcome: Option<Result<(), NodeError>> = None;
        if let Some(state) = net.rendezvous.as_ref() {
            let route = self.own_route(&net, state.publish_local);
            let result = state
                .client
                .publish(&self.identity, vec![route], self.clock.now())
                .map(|_| ())
                .map_err(client_err);
            let mut status = state.status.locked();
            match &result {
                Ok(()) => *status = (Some(self.clock.now().as_secs()), None),
                Err(e) => status.1 = Some(e.to_string()),
            }
            outcome = Some(result);
        }
        if net.directory.len() > 0 {
            let result = self.directory_publish(&net).map(|_| ());
            outcome = match (outcome, result) {
                (Some(Ok(())), _) | (_, Ok(())) => Some(Ok(())),
                (_, Err(e)) => Some(Err(e)),
            };
        }
        outcome.unwrap_or_else(|| {
            Err(NodeError::Invalid(
                "no rendezvous service or directory node configured (--rendezvous, --directory-node)"
                    .into(),
            ))
        })
    }

    pub fn rendezvous_status(&self) -> Option<RendezvousStatus> {
        let net = self.net()?;
        let state = net.rendezvous.as_ref()?;
        let (last_published, last_error) = state.status.locked().clone();
        Some(RendezvousStatus {
            url: state.url.clone(),
            last_published,
            last_error,
        })
    }

    /// Finds a member in the service and connects to one of their devices: no need for a
    /// ticket. Trust remains that of the communities: the peer must be admitted by us (or be the
    /// owner of a space we read), otherwise the connection is refused just as with a
    /// ticket.
    pub fn peer_add_member(&self, member: &str) -> Result<PeerInfo, NodeError> {
        let target = parse_member(member)?;
        if target == self.identity.id() {
            return Err(NodeError::Invalid("this is your own identity".into()));
        }
        let net = self.net_required()?;
        if net.rendezvous.is_none() && net.directory.len() == 0 {
            return Err(NodeError::Invalid(
                "no rendezvous service or directory node configured (--rendezvous, --directory-node)"
                    .into(),
            ));
        }
        // Make ourselves known first: the central service only answers members it knows.
        if net.rendezvous.is_some() {
            if let Err(e) = self.rendezvous_publish() {
                tracing::debug!("rendezvous: {e}");
            }
        }
        let mut routes = Vec::new();
        let mut central_error = None;
        if let Some(state) = net.rendezvous.as_ref() {
            match state
                .client
                .lookup(&self.identity, &target, self.clock.now())
            {
                Ok(found) => routes = found,
                Err(e) => central_error = Some(client_err(e)),
            }
        }
        if routes.is_empty() && net.directory.len() > 0 {
            routes = self.directory_lookup(&net, &target);
        }
        if routes.is_empty() {
            if let Some(e) = central_error {
                return Err(e);
            }
        }
        if routes.is_empty() {
            return Err(NodeError::Invalid(format!(
                "{} has published no recent route (is their node on, with --rendezvous?)",
                target.short()
            )));
        }
        let mut last_error = None;
        for route in routes {
            match self.peer_add_addr(route_to_addr(&route)) {
                Ok(info) => return Ok(info),
                Err(e) => last_error = Some(e),
            }
        }
        Err(last_error.expect("at least one route tried"))
    }

    /// Periodically publishes this node's route, until the network stops (sender dropped).
    pub(crate) fn spawn_rendezvous_publisher(
        weak: Weak<Node>,
        wake: mpsc::Receiver<()>,
    ) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("amana-rendezvous".into())
            .spawn(move || {
                // Republish well before expiry (three times per validity period).
                let every = Duration::from_secs(ROUTE_TTL_SECS / 3);
                let retry = Duration::from_secs(30);
                let mut wait = Duration::ZERO;
                loop {
                    if matches!(
                        wake.recv_timeout(wait),
                        Err(mpsc::RecvTimeoutError::Disconnected)
                    ) {
                        break;
                    }
                    let Some(node) = weak.upgrade() else { break };
                    wait = crate::survive::round("rendezvous", || {
                        // Directory upkeep: learn new nodes, drop expired routes we serve.
                        if let Some(net) = node.net() {
                            let learned = node.directory_gossip(&net);
                            if learned > 0 {
                                tracing::debug!("directory: {learned} new node(s)");
                            }
                            if let Some(server) = &net.directory_server {
                                server.purge();
                            }
                        }
                        match node.rendezvous_publish() {
                            Ok(()) => every,
                            Err(e) => {
                                tracing::debug!("rendezvous: {e}");
                                retry
                            }
                        }
                    })
                    .unwrap_or(retry);
                }
            })
            .map(|_| ())
    }
}

/// Network address of a device from its route.
pub(crate) fn route_to_addr(route: &Route) -> EndpointAddr {
    let device = route.cert.body.device;
    let mut addr = EndpointAddr::new(
        amana_net::EndpointId::from_bytes(device.verifying_key().as_bytes())
            .expect("valid device key"),
    );
    if let Some(relay) = route.relay.as_deref().and_then(|u| u.parse().ok()) {
        addr = addr.with_relay_url(relay);
    }
    for a in route
        .addrs
        .iter()
        .filter_map(|a| a.parse::<SocketAddr>().ok())
    {
        addr = addr.with_ip_addr(a);
    }
    addr
}

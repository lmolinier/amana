//! Service de rendez-vous: publier les routes de ce nœud, trouver celles d'un autre membre.
//!
//! Le service est un **annuaire**, pas une autorité: on lui demande « où est cet appareil ? », et
//! la connexion elle-même (QUIC, clé de l'appareil, certificats de communauté) décide si le pair
//! est le bon et s'il est de confiance. Un service qui ment ou qui tombe ne fait que retarder.

use std::sync::Mutex;

use amana_identity::MemberId;
use amana_rendezvous_client::{Client, ClientError};
use amana_rendezvous_proto::{member_from_hex, Route, MAX_ADDRS, ROUTE_TTL_SECS};

use super::*;
use crate::dto::RendezvousStatus;

/// Le service configuré et ce qu'on sait de la dernière publication.
pub(crate) struct RendezvousState {
    url: String,
    client: Client,
    status: Mutex<(Option<u64>, Option<String>)>,
    /// Service sur la machine même (développement, tests): les adresses locales ont alors un sens.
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

/// Une adresse vaut-elle la peine d'être publiée ? Ni adresse de lien local, ni (sauf service
/// local) de boucle locale: personne d'autre ne peut les joindre.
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

/// Un membre peut être donné en clé publique hexadécimale, ou par son jeton `amana-member:…`.
fn parse_member(text: &str) -> Result<MemberId, NodeError> {
    let text = text.trim();
    if let Ok(id) = member_from_hex(text) {
        return Ok(id);
    }
    let public: amana_identity::MemberPublic =
        tokens::decode(Kind::Member, text).map_err(|_| {
            NodeError::Invalid("membre illisible (clé hexadécimale ou jeton amana-member:…)".into())
        })?;
    Ok(public.id)
}

impl Node {
    /// La route de cet appareil: certificat, relais, adresses utiles.
    fn own_route(&self, net: &NetState, allow_loopback: bool) -> Route {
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

    /// Publie la route de cet appareil maintenant.
    pub fn rendezvous_publish(&self) -> Result<(), NodeError> {
        let net = self.net_required()?;
        let state = net.rendezvous.as_ref().ok_or_else(|| {
            NodeError::Invalid("aucun service de rendez-vous configuré (--rendezvous)".into())
        })?;
        let route = self.own_route(&net, state.publish_local);
        let result = state
            .client
            .publish(&self.identity, vec![route], self.clock.now())
            .map(|_| ())
            .map_err(client_err);
        let mut status = state.status.lock().expect("verrou");
        match &result {
            Ok(()) => *status = (Some(self.clock.now().as_secs()), None),
            Err(e) => status.1 = Some(e.to_string()),
        }
        result
    }

    pub fn rendezvous_status(&self) -> Option<RendezvousStatus> {
        let net = self.net()?;
        let state = net.rendezvous.as_ref()?;
        let (last_published, last_error) = state.status.lock().expect("verrou").clone();
        Some(RendezvousStatus {
            url: state.url.clone(),
            last_published,
            last_error,
        })
    }

    /// Trouve un membre dans le service et se connecte à l'un de ses appareils: pas besoin d'un
    /// billet. La confiance reste celle des communautés: le pair doit être admis chez nous (ou
    /// propriétaire d'un espace que nous lisons), sinon la connexion est refusée comme avec un
    /// billet.
    pub fn peer_add_member(&self, member: &str) -> Result<PeerInfo, NodeError> {
        let target = parse_member(member)?;
        if target == self.identity.id() {
            return Err(NodeError::Invalid("c'est votre propre identité".into()));
        }
        let net = self.net_required()?;
        let state = net.rendezvous.as_ref().ok_or_else(|| {
            NodeError::Invalid("aucun service de rendez-vous configuré (--rendezvous)".into())
        })?;
        // Se faire connaître d'abord: le service ne répond qu'aux membres qu'il connaît.
        self.rendezvous_publish()?;
        let routes = state
            .client
            .lookup(&self.identity, &target, self.clock.now())
            .map_err(client_err)?;
        if routes.is_empty() {
            return Err(NodeError::Invalid(format!(
                "{} n'a publié aucune route récente (son nœud est-il allumé, avec --rendezvous ?)",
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
        Err(last_error.expect("au moins une route essayée"))
    }

    /// Publie périodiquement la route de ce nœud, jusqu'à l'arrêt du réseau (émetteur détruit).
    pub(crate) fn spawn_rendezvous_publisher(
        weak: Weak<Node>,
        wake: mpsc::Receiver<()>,
    ) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("amana-rendezvous".into())
            .spawn(move || {
                // Republier bien avant l'expiration (trois fois par durée de validité).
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
                    wait = match node.rendezvous_publish() {
                        Ok(()) => every,
                        Err(e) => {
                            tracing::debug!("rendez-vous: {e}");
                            retry
                        }
                    };
                }
            })
            .map(|_| ())
    }
}

/// Adresse réseau d'un appareil à partir de sa route.
pub(crate) fn route_to_addr(route: &Route) -> EndpointAddr {
    let device = route.cert.body.device;
    let mut addr = EndpointAddr::new(
        amana_net::EndpointId::from_bytes(device.verifying_key().as_bytes())
            .expect("clé d'appareil valide"),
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

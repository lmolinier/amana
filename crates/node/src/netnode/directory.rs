//! Distributed route directory: where to reach a member's devices, served by the nodes
//! themselves instead of by one central service.
//!
//! Every node that opts in (`NetOptions::serve_directory`) answers, to **any** endpoint, the same
//! signed `Publish` and `Lookup` requests as the central rendezvous service (same envelope, same
//! limits, in memory only). A client picks, for each member, the few nodes that are closest to
//! them by *rendezvous hashing* (the highest hash of member and node), so that publisher and
//! searcher agree on where a route lives without coordinating, and nodes joining or leaving move
//! only a share of the routes. The routes stay hints: signed by their member, re-verified by whoever
//! reads them, and the connection itself decides who is trusted. A node that lies or disappears
//! only costs a retry; the other copies answer.
//!
//! The nodes a client knows come from a bootstrap list (flags, then the signed list of the
//! repository) and spread by gossip: a directory node tells whoever asks the other directory
//! nodes it knows to be alive.

use std::{
    collections::HashSet,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use amana_identity::{DeviceId, MemberId};
use amana_net::{DirectoryHandler, EndpointAddr};
use amana_rendezvous::{Config, MemoryStore, RateLimiter, Service};
use amana_rendezvous_proto::{
    member_to_hex, seal, ApiError, Envelope, ErrorCode, LookupRequest, LookupResponse, Op,
    PublishRequest, PublishResponse, Route,
};
use amana_shared_kernel::Clock;
use serde::{Deserialize, Serialize};

use super::*;

/// Nodes a route is published to, and asked first for a lookup.
const COPIES: usize = 3;
/// Nodes tried for a lookup before giving up.
const LOOKUP_FANOUT: usize = 6;
/// Directory nodes remembered.
const MAX_KNOWN_NODES: usize = 64;
/// A node that failed this many times in a row is forgotten.
const MAX_FAILURES: u32 = 5;
/// Nodes handed out per `Nodes` request.
const GOSSIP_NODES: usize = 16;
/// Requests per minute and per endpoint served.
const DEVICE_RATE_PER_MINUTE: usize = 30;
/// Requests per minute from one address, whatever the keys: a household shares one, and makes a few
/// requests every few minutes.
const IP_RATE_PER_MINUTE: usize = 60;
const DIRECTORY_FILE: &str = "directory-nodes.json";

#[derive(Serialize, Deserialize)]
pub(crate) enum DirRequest {
    Publish(Envelope),
    Lookup(Envelope),
    /// The directory nodes this one knows to be alive.
    Nodes,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum DirResponse {
    Published(PublishResponse),
    Routes(LookupResponse),
    Nodes(Vec<String>),
    Err(ApiError),
}

// ----- Known nodes -----------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
struct KnownNode {
    /// `amana-peer:` ticket.
    ticket: String,
    #[serde(default)]
    failures: u32,
}

/// The directory nodes this node knows, saved across restarts.
pub(crate) struct DirectoryBook {
    dir: std::path::PathBuf,
    me: DeviceId,
    nodes: Mutex<Vec<KnownNode>>,
}

/// How long a name may take to resolve: a node must start even when the DNS does not answer.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(4);

/// Turns `<device id>@<host>:<port>` (the device's 64 hexadecimal characters, then where to reach
/// it by name) into a ticket with the addresses the name has now. `None` if the entry is
/// malformed or the name does not resolve.
fn resolve_named(entry: &str) -> Option<String> {
    let (device, host) = entry.split_once('@')?;
    if device.len() != 64 || host.is_empty() || host.len() > 253 {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(device.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    let id = amana_net::EndpointId::from_bytes(&bytes).ok()?;
    let host = host.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::net::ToSocketAddrs;
        let _ = tx.send(host.to_socket_addrs().map(Iterator::collect::<Vec<_>>));
    });
    let sockets = rx.recv_timeout(RESOLVE_TIMEOUT).ok()?.ok()?;
    if sockets.is_empty() {
        return None;
    }
    let addr = sockets
        .into_iter()
        .take(8)
        .fold(EndpointAddr::new(id), |a, socket| a.with_ip_addr(socket));
    tokens::encode(Kind::Peer, &addr).ok()
}

impl DirectoryBook {
    pub(crate) fn load(dir: &std::path::Path, me: DeviceId) -> Self {
        let nodes: Vec<KnownNode> =
            crate::config_file::load(dir, DIRECTORY_FILE).unwrap_or_default();
        Self {
            dir: dir.to_path_buf(),
            me,
            nodes: Mutex::new(nodes),
        }
    }

    fn save(&self, nodes: &[KnownNode]) {
        if let Err(e) = crate::config_file::save(&self.dir, DIRECTORY_FILE, &nodes) {
            tracing::debug!("directory nodes not saved: {e}");
        }
    }

    /// Remembers a node, unless it is ourselves, unreadable, or already known. The node is given
    /// as a ticket, or as `<device id>@<host>:<port>` (see [`resolve_named`]): the name is looked
    /// up again each time the entry is offered, so that a node that changes address is followed.
    pub(crate) fn add(&self, entry: &str) -> bool {
        let named = entry.contains('@');
        let ticket = if named {
            match resolve_named(entry) {
                Some(ticket) => ticket,
                None => return false,
            }
        } else {
            entry.to_string()
        };
        let ticket = ticket.as_str();
        let Ok(addr) = tokens::decode::<EndpointAddr>(Kind::Peer, ticket) else {
            return false;
        };
        if device_of(&addr) == self.me {
            return false;
        }
        if named {
            // Already known under older addresses: take the current ones.
            let mut nodes = self.nodes.lock().expect("directory lock");
            let known = nodes.iter_mut().find(|n| {
                tokens::decode::<EndpointAddr>(Kind::Peer, &n.ticket).is_ok_and(|a| a.id == addr.id)
            });
            if let Some(known) = known {
                if known.ticket != ticket {
                    known.ticket = ticket.to_string();
                    self.save(&nodes);
                }
                return false;
            }
        }
        let mut nodes = self.nodes.lock().expect("directory lock");
        if nodes.iter().any(|n| {
            tokens::decode::<EndpointAddr>(Kind::Peer, &n.ticket).is_ok_and(|a| a.id == addr.id)
        }) {
            return false;
        }
        if nodes.len() >= MAX_KNOWN_NODES {
            // Make room by dropping the least reliable one.
            let worst = nodes
                .iter()
                .enumerate()
                .max_by_key(|(_, n)| n.failures)
                .map(|(i, _)| i);
            match worst {
                Some(i) if nodes[i].failures > 0 => {
                    nodes.remove(i);
                }
                _ => return false,
            }
        }
        nodes.push(KnownNode {
            ticket: ticket.to_string(),
            failures: 0,
        });
        self.save(&nodes);
        true
    }

    /// Is one of the known nodes on this very machine (development, tests)? Loopback addresses
    /// are then worth publishing.
    pub(crate) fn has_local_node(&self) -> bool {
        self.nodes
            .lock()
            .expect("directory lock")
            .iter()
            .filter_map(|n| tokens::decode::<EndpointAddr>(Kind::Peer, &n.ticket).ok())
            .any(|a| a.ip_addrs().any(|ip| ip.ip().is_loopback()))
    }

    pub(crate) fn len(&self) -> usize {
        self.nodes.lock().expect("directory lock").len()
    }

    /// The `count` nodes closest to `member` (rendezvous hashing), as addresses.
    fn closest(&self, member: &MemberId, count: usize) -> Vec<EndpointAddr> {
        self.closest_to(member.verifying_key().as_bytes(), count)
    }

    fn closest_to(&self, key: &[u8; 32], count: usize) -> Vec<EndpointAddr> {
        let mut scored: Vec<(Hash, EndpointAddr)> = self
            .nodes
            .lock()
            .expect("directory lock")
            .iter()
            .filter_map(|n| tokens::decode::<EndpointAddr>(Kind::Peer, &n.ticket).ok())
            .map(|addr| {
                let score = Hash::of_parts(&[key, addr.id.as_bytes()]);
                (score, addr)
            })
            .collect();
        scored.sort_by(|a, b| b.0.as_bytes().cmp(a.0.as_bytes()));
        scored.into_iter().take(count).map(|(_, a)| a).collect()
    }

    fn report(&self, device: &DeviceId, ok: bool) {
        let mut nodes = self.nodes.lock().expect("directory lock");
        for node in nodes.iter_mut() {
            let matches = tokens::decode::<EndpointAddr>(Kind::Peer, &node.ticket)
                .is_ok_and(|a| device_of(&a) == *device);
            if matches {
                node.failures = if ok { 0 } else { node.failures + 1 };
            }
        }
        let before = nodes.len();
        nodes.retain(|n| n.failures < MAX_FAILURES);
        if ok || nodes.len() != before {
            self.save(&nodes);
        }
    }

    /// Tickets of nodes that answered the last time, to tell other nodes about.
    fn reliable(&self, limit: usize) -> Vec<String> {
        self.nodes
            .lock()
            .expect("directory lock")
            .iter()
            .filter(|n| n.failures == 0)
            .take(limit)
            .map(|n| n.ticket.clone())
            .collect()
    }
}

// ----- Serving ---------------------------------------------------------------------------------

/// The directory this node serves to the others.
pub(crate) struct DirectoryServer {
    service: Service,
    clock: Arc<dyn Clock>,
    by_device: Mutex<RateLimiter<[u8; 32]>>,
    book: Arc<DirectoryBook>,
    /// Our own ticket, handed out with the others so that the gossip reaches further.
    own_ticket: Mutex<Option<String>>,
}

impl DirectoryServer {
    pub(crate) fn new(clock: Arc<dyn Clock>, book: Arc<DirectoryBook>) -> Self {
        let config = Config {
            max_members: 5_000,
            require_known: false,
            // Anyone can publish here with a key made for the occasion: what is made up must not
            // stay long enough to fill the table. A real member republishes every few minutes
            // (routes last 15), so an hour of silence is a member that has gone.
            forget_after: Duration::from_secs(3600),
            ip_rate_per_minute: IP_RATE_PER_MINUTE,
            ..Config::default()
        };
        Self {
            service: Service::new(Box::new(MemoryStore::new()), clock.clone(), config),
            clock,
            by_device: Mutex::new(RateLimiter::new(
                DEVICE_RATE_PER_MINUTE,
                Duration::from_secs(60),
                10_000,
            )),
            book,
            own_ticket: Mutex::new(None),
        }
    }

    pub(crate) fn set_own_ticket(&self, ticket: String) {
        *self.own_ticket.lock().expect("lock") = Some(ticket);
    }

    pub(crate) fn purge(&self) {
        self.service.purge();
    }

    fn answer(&self, peer: &DeviceId, ip: Option<IpAddr>, request: &[u8]) -> DirResponse {
        let allowed = self
            .by_device
            .lock()
            .expect("lock")
            .allow(peer.verifying_key().as_bytes(), self.clock.now().as_secs());
        if !allowed {
            return DirResponse::Err(ApiError {
                code: ErrorCode::RateLimited,
                message: "too many requests".into(),
            });
        }
        let Ok(request) = amana_remote::decode::<DirRequest>(request) else {
            return DirResponse::Err(ApiError {
                code: ErrorCode::Invalid,
                message: "malformed request".into(),
            });
        };
        match request {
            DirRequest::Publish(envelope) => match self.service.publish(&envelope, ip) {
                Ok(done) => DirResponse::Published(done),
                Err(e) => DirResponse::Err(e),
            },
            DirRequest::Lookup(envelope) => match self.service.lookup(&envelope, ip) {
                Ok(found) => DirResponse::Routes(found),
                Err(e) => DirResponse::Err(e),
            },
            DirRequest::Nodes => {
                let mut nodes = self.book.reliable(GOSSIP_NODES);
                if let Some(own) = self.own_ticket.lock().expect("lock").clone() {
                    nodes.insert(0, own);
                    nodes.truncate(GOSSIP_NODES);
                }
                DirResponse::Nodes(nodes)
            }
        }
    }
}

impl DirectoryHandler for DirectoryServer {
    fn handle(&self, peer: &DeviceId, ip: Option<IpAddr>, request: &[u8]) -> Vec<u8> {
        amana_remote::encode(&self.answer(peer, ip, request))
    }
}

// ----- Using the directory ---------------------------------------------------------------------

/// What the directory did for this node, for display.
#[derive(Clone, Debug, Default)]
pub(crate) struct DirectoryActivity {
    pub(crate) last_published: Option<u64>,
    pub(crate) last_copies: usize,
}

impl Node {
    /// Publishes this device's route to the directory nodes closest to this member. Returns how
    /// many accepted it.
    pub(crate) fn directory_publish(&self, net: &Arc<NetState>) -> Result<usize, NodeError> {
        self.directory_observe(net);
        let route = self.own_route(net, net.directory.has_local_node());
        let now = self.clock.now();
        let envelope = seal(
            &self.identity,
            Op::Publish,
            &PublishRequest {
                routes: vec![route],
            },
            now,
            amana_crypto::random_bytes::<16>(),
        );
        let request = amana_remote::encode(&DirRequest::Publish(envelope));
        let targets = net.directory.closest(&self.identity.id(), COPIES);
        if targets.is_empty() {
            return Err(NodeError::Invalid("no directory node known".into()));
        }
        let answers = net.directory_calls(targets, request, |_| false);
        let accepted = answers
            .iter()
            .filter(|(_, r)| matches!(r, Some(DirResponse::Published(_))))
            .count();
        let mut activity = net.directory_activity.lock().expect("lock");
        if accepted > 0 {
            activity.last_published = Some(now.as_secs());
        }
        activity.last_copies = accepted;
        if accepted == 0 {
            Err(NodeError::Network(
                "no directory node accepted the route".into(),
            ))
        } else {
            Ok(accepted)
        }
    }

    /// Learns the public address of this node from the directory nodes themselves (what they see
    /// it connect from), so that a node behind a router can be reached with no relay and no port
    /// mapping to configure. The previous answer is kept when nobody answers.
    fn directory_observe(&self, net: &Arc<NetState>) {
        let targets = net.directory.closest(&self.identity.id(), 2);
        if targets.is_empty() {
            return;
        }
        let network = net.network.clone();
        let seen: Vec<std::net::SocketAddr> = net.handle.block_on(async {
            let mut tasks = tokio::task::JoinSet::new();
            for addr in targets {
                let network = network.clone();
                tasks.spawn(async move { network.observe_address(addr).await.ok() });
            }
            let mut seen = Vec::new();
            while let Some(done) = tasks.join_next().await {
                if let Ok(Some(address)) = done {
                    seen.push(address);
                }
            }
            seen
        });
        if !seen.is_empty() {
            net.network.set_observed_addrs(seen);
        }
    }

    /// Looks a member up in the directory: the closest nodes first, then further away until
    /// someone knows them. Only routes whose certificate is valid and signed by that member are
    /// returned.
    pub(crate) fn directory_lookup(&self, net: &Arc<NetState>, target: &MemberId) -> Vec<Route> {
        let now = self.clock.now();
        let mut found: Vec<Route> = Vec::new();
        let mut asked = 0;
        let candidates = net.directory.closest(target, LOOKUP_FANOUT);
        for group in candidates.chunks(COPIES) {
            asked += group.len();
            let envelope = seal(
                &self.identity,
                Op::Lookup,
                &LookupRequest {
                    member: member_to_hex(target),
                },
                now,
                amana_crypto::random_bytes::<16>(),
            );
            let request = amana_remote::encode(&DirRequest::Lookup(envelope));
            let found_some =
                |r: &DirResponse| matches!(r, DirResponse::Routes(l) if !l.routes.is_empty());
            for (_, answer) in net.directory_calls(group.to_vec(), request, found_some) {
                if let Some(DirResponse::Routes(routes)) = answer {
                    for route in routes.routes {
                        if route.validate(target, now).is_ok()
                            && !found
                                .iter()
                                .any(|r| r.cert.body.device == route.cert.body.device)
                        {
                            found.push(route);
                        }
                    }
                }
            }
            if !found.is_empty() {
                break;
            }
        }
        tracing::debug!(
            "directory lookup: asked {asked} node(s), {} route(s)",
            found.len()
        );
        found
    }

    /// Asks a couple of known nodes for the ones they know, and remembers the new ones.
    pub(crate) fn directory_gossip(&self, net: &Arc<NetState>) -> usize {
        let mut seeds = net.directory.closest(&self.identity.id(), 2);
        // Also ask a node that is far from us, so that the views do not stay in one corner.
        seeds.extend(
            net.directory
                .closest_to(&amana_crypto::random_bytes::<32>(), 1),
        );
        let request = amana_remote::encode(&DirRequest::Nodes);
        let mut added = 0;
        let mut seen = HashSet::new();
        for (_, answer) in net.directory_calls(seeds, request, |_| false) {
            if let Some(DirResponse::Nodes(tickets)) = answer {
                for ticket in tickets.into_iter().take(GOSSIP_NODES) {
                    if seen.insert(ticket.clone()) && net.directory.add(&ticket) {
                        added += 1;
                    }
                }
            }
        }
        added
    }
}

impl NetState {
    /// Sends one request to several directory nodes at once. Answers come back with the node's
    /// device; a node that fails is noted, one that answers is trusted a little more.
    ///
    /// With `enough`, the exchange ends at the first answer that satisfies it: a node that is
    /// down (and answers only when its timeout ends) must not hold up one that has the route.
    fn directory_calls(
        &self,
        targets: Vec<EndpointAddr>,
        request: Vec<u8>,
        enough: impl Fn(&DirResponse) -> bool,
    ) -> Vec<(DeviceId, Option<DirResponse>)> {
        let network = self.network.clone();
        self.handle.block_on(async {
            let mut tasks = tokio::task::JoinSet::new();
            for addr in targets {
                let (network, request) = (network.clone(), request.clone());
                tasks.spawn(async move {
                    let device = device_of(&addr);
                    let answer = network
                        .directory_call(addr, &request)
                        .await
                        .ok()
                        .and_then(|bytes| amana_remote::decode::<DirResponse>(&bytes).ok());
                    (device, answer)
                });
            }
            let mut out = Vec::new();
            while let Some(done) = tasks.join_next().await {
                if let Ok((device, answer)) = done {
                    self.directory.report(&device, answer.is_some());
                    let stop = answer.as_ref().is_some_and(&enough);
                    out.push((device, answer));
                    if stop {
                        break;
                    }
                }
            }
            out
        })
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use amana_identity::{DeviceIdentity, MemberSeed};
    use amana_shared_kernel::SystemClock;

    use super::*;

    fn server() -> (DirectoryServer, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let me = DeviceIdentity::generate().id();
        let book = Arc::new(DirectoryBook::load(dir.path(), me));
        (DirectoryServer::new(Arc::new(SystemClock), book), dir)
    }

    /// A request from a member and a device made for the occasion, which costs an attacker nothing.
    fn from_a_stranger(server: &DirectoryServer, ip: IpAddr) -> DirResponse {
        let stranger = MemberSeed::generate().identity();
        let device = DeviceIdentity::generate().id();
        let envelope = seal(
            &stranger,
            Op::Lookup,
            &LookupRequest {
                member: member_to_hex(&stranger.id()),
            },
            SystemClock.now(),
            amana_crypto::random_bytes::<16>(),
        );
        let request = amana_remote::encode(&DirRequest::Lookup(envelope));
        server.answer(&device, Some(ip), &request)
    }

    fn limited(response: &DirResponse) -> bool {
        matches!(response, DirResponse::Err(e) if e.code == ErrorCode::RateLimited)
    }

    /// Keys cost nothing, addresses do: one address cannot make the directory work without end
    /// by presenting a new key each time, and the others are not affected.
    #[test]
    fn one_address_cannot_use_the_directory_without_end_with_keys_made_for_the_occasion() {
        let (server, _dir) = server();
        let noisy = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
        let other = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 8));
        for _ in 0..IP_RATE_PER_MINUTE {
            assert!(!limited(&from_a_stranger(&server, noisy)));
        }
        assert!(limited(&from_a_stranger(&server, noisy)));
        assert!(!limited(&from_a_stranger(&server, other)));
    }
}

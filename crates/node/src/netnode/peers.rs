//! Peers: network information, adding, removing, known connections.
use super::*;
use amana_shared_kernel::LockExt;

impl Node {
    // ----- Peers ----------------------------------------------------------------------

    pub fn net_info(&self) -> Result<NetInfo, NodeError> {
        let net = self.net_required()?;
        let addr = net.network.addr();
        let relay = addr.relay_urls().next().map(|u| u.to_string());
        Ok(NetInfo {
            device: net.network.id().to_string(),
            ticket: tokens::encode(Kind::Peer, &addr)?,
            addresses: addr.ip_addrs().map(|a| a.to_string()).collect(),
            relay,
            public_addresses: net
                .network
                .public_addrs()
                .iter()
                .map(|a| a.to_string())
                .collect(),
            rendezvous: self.rendezvous_status(),
            directory: Some({
                let activity = net.directory_activity.locked().clone();
                crate::dto::DirectoryStatus {
                    nodes: net.directory.len(),
                    serving: net.directory_server.is_some(),
                    last_published: activity.last_published,
                    copies: activity.last_copies,
                }
            }),
            peers: self.peer_infos(&net),
            relays: net
                .network
                .relay_status()
                .into_iter()
                .map(|r| crate::dto::RelayDebug {
                    url: r.url,
                    connected: r.connected,
                    error: r.error,
                    denied: r.denied,
                })
                .collect(),
            clients: net
                .network
                .control_sessions()
                .into_iter()
                .map(|c| {
                    let secs = |t: std::time::SystemTime| {
                        t.duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs())
                    };
                    crate::dto::ClientDebug {
                        device: c.device.to_string(),
                        since: secs(c.since),
                        ended: c.ended.map(secs),
                        authorized: c.authorized,
                        requests: c.requests,
                        paths: c
                            .paths
                            .into_iter()
                            .map(|p| crate::dto::PathDebug {
                                selected: p.selected,
                                kind: path_name(p.kind),
                                addr: p.addr,
                                rtt_ms: p.rtt.as_millis() as u64,
                            })
                            .collect(),
                    }
                })
                .collect(),
        })
    }

    pub(crate) fn peer_infos(&self, net: &NetState) -> Vec<PeerInfo> {
        let records = self.state().peers.clone();
        records
            .into_iter()
            .map(|record| {
                let device = device_of(&record.addr);
                let live = net.cached(&device);
                PeerInfo {
                    device: device.to_string(),
                    member: live.as_ref().map(|p| p.access().member.to_string()),
                    label: record.label,
                    connected: live.is_some(),
                    can_host: live.as_ref().is_some_and(|p| p.access().can_host()),
                    path: live.as_ref().map(|p| path_name(p.path_kind())),
                }
            })
            .collect()
    }

    /// Adds a peer from its ticket. It must answer and be trusted
    /// (member of one of our communities, or owner of a space we read).
    pub fn peer_add(&self, ticket: &str) -> Result<PeerInfo, NodeError> {
        self.peer_add_via(ticket, &[])
    }

    /// Like [`Node::peer_add`], but connecting to the `via` addresses rather than those of the
    /// ticket: for port forwarding, or to go through an intermediary. Without `via`, the
    /// ticket is used as is.
    pub fn peer_add_via(&self, ticket: &str, via: &[SocketAddr]) -> Result<PeerInfo, NodeError> {
        self.net_required()?; // first: no network, no peer
        let mut addr: EndpointAddr = tokens::decode(Kind::Peer, ticket)?;
        if !via.is_empty() {
            addr = via.iter().fold(EndpointAddr::new(addr.id), |a, socket| {
                a.with_ip_addr(*socket)
            });
        }
        self.peer_add_addr(addr)
    }

    /// Connects to this peer, verifies it is trusted, and records it.
    pub(crate) fn peer_add_addr(&self, addr: EndpointAddr) -> Result<PeerInfo, NodeError> {
        let net = self.net_required()?;
        let device = device_of(&addr);
        if device == net.network.id() {
            return Err(NodeError::Invalid(
                "this is the address of this node: give the address of another one".into(),
            ));
        }
        let peer = net
            .handle
            .block_on(net.network.connect(addr.clone()))
            .map_err(net_err)?;
        let label = peer.access().member.short();
        net.remember(device, peer.clone());
        {
            let mut state = self.state();
            state.peers.retain(|p| device_of(&p.addr) != device);
            state.peers.push(PeerRecord {
                addr,
                label: label.clone(),
            });
            self.persist(state)?;
        }
        self.kick_sync();
        Ok(PeerInfo {
            device: device.to_string(),
            member: Some(peer.access().member.to_string()),
            label,
            connected: true,
            can_host: peer.access().can_host(),
            path: Some(path_name(peer.path_kind())),
        })
    }

    /// Removes a peer (start of its device identifier, at least 8 characters).
    pub fn peer_remove(&self, device_prefix: &str) -> Result<(), NodeError> {
        let prefix = device_prefix.trim().to_lowercase();
        if prefix.len() < 8 || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(NodeError::Invalid(
                "invalid identifier: at least 8 hexadecimal characters".into(),
            ));
        }
        let mut state = self.state();
        let matching: Vec<DeviceId> = state
            .peers
            .iter()
            .map(|p| device_of(&p.addr))
            .filter(|d| d.to_string().starts_with(&prefix))
            .collect();
        let device = match matching.as_slice() {
            [one] => *one,
            [] => return Err(NodeError::Invalid(format!("no peer matches {prefix}"))),
            _ => {
                return Err(NodeError::Invalid(
                    "several peers match: be more specific".into(),
                ))
            }
        };
        state.peers.retain(|p| device_of(&p.addr) != device);
        self.persist(state)?;
        if let Some(net) = self.net() {
            net.forget(&device);
        }
        Ok(())
    }

    /// Connections to known peers. Without `force`, a peer that just failed is left aside.
    pub(crate) async fn connect_known(
        &self,
        net: &Arc<NetState>,
        force: bool,
    ) -> (Vec<Peer>, Vec<String>) {
        let records: Vec<PeerRecord> = self.state().peers.clone();
        let mut peers = Vec::new();
        let mut unreachable = Vec::new();
        let mut tasks = JoinSet::new();
        // Connections in progress, to know which ones to abandon if the deadline is exceeded.
        let mut waiting: HashMap<tokio::task::Id, (String, DeviceId)> = HashMap::new();
        let mut grace_until: Option<tokio::time::Instant> = None;
        // Already connected peers count: if there is at least one, stragglers only
        // get a short grace period (except for explicit synchronization).
        let start_grace = |peers: &Vec<Peer>| {
            (!force && !peers.is_empty()).then(|| tokio::time::Instant::now() + STRAGGLER_GRACE)
        };
        for record in records {
            let device = device_of(&record.addr);
            if let Some(peer) = net.cached(&device) {
                // An open connection is not trusted forever: if this peer was removed
                // since the handshake, we close it and treat it as unknown.
                if self.access_valid(peer.access()) {
                    peers.push(peer);
                    continue;
                }
                net.forget(&device);
            }
            if !force && net.recently_failed(&device) {
                unreachable.push(record.label);
                continue;
            }
            let net = net.clone();
            let label = record.label.clone();
            let handle = tasks.spawn(async move {
                let result = net.network.connect(record.addr.clone()).await;
                (record.label, device, result)
            });
            waiting.insert(handle.id(), (label, device));
        }
        // We do not wait indefinitely for slow peers: those that did not answer in time are
        // abandoned (their attempts are cancelled) and set aside for a while.
        let deadline = tokio::time::Instant::now()
            + if force {
                SYNC_CONNECT_TIMEOUT
            } else {
                READ_CONNECT_TIMEOUT
            };
        grace_until = grace_until.or_else(|| start_grace(&peers));
        loop {
            // As soon as a peer has answered, we only wait briefly for the others: a powered-off peer must not
            // delay a read that online peers can serve.
            let wait_until = grace_until.map_or(deadline, |g| g.min(deadline));
            match tokio::time::timeout_at(wait_until, tasks.join_next_with_id()).await {
                Ok(Some(Ok((id, (label, device, result))))) => {
                    waiting.remove(&id);
                    match result {
                        Ok(peer) => {
                            net.remember(device, peer.clone());
                            peers.push(peer);
                            if grace_until.is_none() && !force {
                                grace_until = Some(tokio::time::Instant::now() + STRAGGLER_GRACE);
                            }
                        }
                        Err(e) => {
                            net.mark_failed(device);
                            unreachable.push(format!("{label}: {e}"));
                        }
                    }
                }
                Ok(Some(Err(_))) => continue,
                Ok(None) => break,
                Err(_) => {
                    // Deadline exceeded: we abandon the remaining connections and set them aside.
                    tasks.abort_all();
                    for (label, device) in waiting.values() {
                        net.mark_failed(*device);
                        unreachable.push(format!("{label}: no answer in time"));
                    }
                    break;
                }
            }
        }
        (peers, unreachable)
    }
}

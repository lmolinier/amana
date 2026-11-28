//! Pairs: informations réseau, ajout, retrait, connexions connues.
use super::*;

impl Node {
    // ----- Pairs ----------------------------------------------------------------------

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
            peers: self.peer_infos(&net),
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

    /// Ajoute un pair à partir de son billet. Il doit répondre et être de confiance
    /// (membre d'une de nos communautés, ou propriétaire d'un espace que nous lisons).
    pub fn peer_add(&self, ticket: &str) -> Result<PeerInfo, NodeError> {
        self.peer_add_via(ticket, &[])
    }

    /// Comme [`Node::peer_add`], mais en se connectant aux adresses `via` plutôt qu'à celles du
    /// billet: pour une redirection de port, ou pour passer par un intermédiaire. Sans `via`, le
    /// billet est utilisé tel quel.
    pub fn peer_add_via(&self, ticket: &str, via: &[SocketAddr]) -> Result<PeerInfo, NodeError> {
        self.net_required()?; // d'abord: pas de réseau, pas de pair
        let mut addr: EndpointAddr = tokens::decode(Kind::Peer, ticket)?;
        if !via.is_empty() {
            addr = via.iter().fold(EndpointAddr::new(addr.id), |a, socket| {
                a.with_ip_addr(*socket)
            });
        }
        self.peer_add_addr(addr)
    }

    /// Se connecte à ce pair, vérifie qu'il est de confiance, et l'enregistre.
    pub(crate) fn peer_add_addr(&self, addr: EndpointAddr) -> Result<PeerInfo, NodeError> {
        let net = self.net_required()?;
        let device = device_of(&addr);
        if device == net.network.id() {
            return Err(NodeError::Invalid(
                "c'est l'adresse de ce nœud: donnez celle d'un autre".into(),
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
            self.persist(&state)?;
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

    /// Retire un pair (début de son identifiant d'appareil, 8 caractères au moins).
    pub fn peer_remove(&self, device_prefix: &str) -> Result<(), NodeError> {
        let prefix = device_prefix.trim().to_lowercase();
        if prefix.len() < 8 || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(NodeError::Invalid(
                "identifiant invalide: au moins 8 caractères hexadécimaux".into(),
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
            [] => {
                return Err(NodeError::Invalid(format!(
                    "aucun pair ne correspond à {prefix}"
                )))
            }
            _ => {
                return Err(NodeError::Invalid(
                    "plusieurs pairs correspondent: précisez".into(),
                ))
            }
        };
        state.peers.retain(|p| device_of(&p.addr) != device);
        self.persist(&state)?;
        drop(state);
        if let Some(net) = self.net() {
            net.forget(&device);
        }
        Ok(())
    }

    /// Connexions aux pairs connus. Sans `force`, un pair qui vient d'échouer est laissé de côté.
    pub(crate) async fn connect_known(
        &self,
        net: &Arc<NetState>,
        force: bool,
    ) -> (Vec<Peer>, Vec<String>) {
        let records: Vec<PeerRecord> = self.state().peers.clone();
        let mut peers = Vec::new();
        let mut unreachable = Vec::new();
        let mut tasks = JoinSet::new();
        // Connexions en cours, pour savoir lesquelles abandonner si le délai est dépassé.
        let mut waiting: HashMap<tokio::task::Id, (String, DeviceId)> = HashMap::new();
        let mut grace_until: Option<tokio::time::Instant> = None;
        // Les pairs déjà connectés comptent: s'il y en a au moins un, les retardataires n'ont
        // droit qu'à un court délai de grâce (sauf synchronisation explicite).
        let start_grace = |peers: &Vec<Peer>| {
            (!force && !peers.is_empty()).then(|| tokio::time::Instant::now() + STRAGGLER_GRACE)
        };
        for record in records {
            let device = device_of(&record.addr);
            if let Some(peer) = net.cached(&device) {
                // Une connexion ouverte ne vaut pas confiance éternelle: si ce pair a été retiré
                // depuis la poignée de main, on la ferme et on le traite comme un inconnu.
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
        // On n'attend pas indéfiniment les pairs lents: ceux qui n'ont pas répondu à temps sont
        // abandonnés (leurs tentatives sont annulées) et mis de côté un moment.
        let deadline = tokio::time::Instant::now()
            + if force {
                SYNC_CONNECT_TIMEOUT
            } else {
                READ_CONNECT_TIMEOUT
            };
        grace_until = grace_until.or_else(|| start_grace(&peers));
        loop {
            // Dès qu'un pair a répondu, on n'attend les autres que brièvement: un pair éteint ne
            // doit pas retarder une lecture que les pairs en ligne peuvent servir.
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
                    // Délai dépassé: on abandonne les connexions restantes et on les met de côté.
                    tasks.abort_all();
                    for (label, device) in waiting.values() {
                        net.mark_failed(*device);
                        unreachable.push(format!("{label}: pas de réponse à temps"));
                    }
                    break;
                }
            }
        }
        (peers, unreachable)
    }
}

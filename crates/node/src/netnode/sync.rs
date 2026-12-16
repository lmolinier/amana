//! Periodic synchronization, replication to hosts, community roster.
use super::*;
use amana_shared_kernel::LockExt;

/// How often every chunk of a space is checked at a host, not only the new ones.
const FULL_CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

/// What a host is known to have of one of our spaces.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Replicated {
    /// The newest version it has.
    pub(crate) tip: Hash,
    /// How much of what retention keeps was checked, in which index.
    pub(crate) checkpoint: crate::retention::Checkpoint,
    /// When every chunk was last checked, as opposed to only the new ones.
    pub(crate) checked_at: Instant,
}

impl Node {
    // ----- Synchronization and replication -------------------------------------------

    /// A complete cycle: community rosters, versions of shared spaces, then
    /// replication of our spaces to hosts.
    pub fn sync_now(&self) -> Result<SyncReport, NodeError> {
        let net = self.net_required()?;
        if Handle::try_current().is_ok() {
            return Err(NodeError::Invalid(
                "synchronization impossible from the network runtime".into(),
            ));
        }
        net.handle.block_on(self.sync_async(&net))
    }

    pub(crate) async fn sync_async(&self, net: &Arc<NetState>) -> Result<SyncReport, NodeError> {
        let mut report = SyncReport::default();
        let (peers, unreachable) = self.connect_known(net, true).await;
        report.peers_reached = peers.len();
        report.unreachable = unreachable;

        // 1. Rosters: learn about revocations and propagate ours.
        for peer in &peers {
            for community in peer.access().communities.clone() {
                if let Ok(Ok(updates)) = timeout(CONTROL_TIMEOUT, peer.get_roster(community)).await
                {
                    report.rosters_applied += self.apply_roster_updates(&community, updates)?.0;
                }
                if let Some(mine) = self.roster_updates(&community) {
                    let _ = timeout(CONTROL_TIMEOUT, peer.push_roster(community, mine)).await;
                }
            }
        }

        // 2. Versions of the spaces we read.
        let me = self.identity.id();
        let (reading, owned): (Vec<Space>, Vec<Space>) = {
            let state = self.state();
            state
                .spaces
                .values()
                .cloned()
                .partition(|s| !s.is_owned_by(&me))
        };
        for space in &reading {
            report.heads_fetched += self.refresh_heads_async(space, &peers).await;
        }

        // 3. Replication of our spaces to hosts.
        let factor = self.replication_factor.load(Ordering::SeqCst);
        for space in &owned {
            for host in choose_hosts(&space.id(), &peers, factor, &self.unreliable_hosts()) {
                let label = host.access().member.short();
                let outcome = self.replicate_async(net, space, host.clone()).await;
                report.replications.push(match outcome {
                    Ok(mut done) => {
                        done.host = label;
                        done
                    }
                    Err(e) => HostReport {
                        host: label,
                        space: space.id().to_string()[..8].to_string(),
                        heads_sent: 0,
                        chunks_sent: 0,
                        bytes_sent: 0,
                        skipped: false,
                        error: Some(e.to_string()),
                    },
                });
            }
        }
        Ok(report)
    }

    /// Sends a host what it is missing from one of our spaces: first the chunks, then
    /// the versions (so a host never has a version whose objects it lacks).
    ///
    /// Robust to interruptions: uploads resume where the host is, and a round of
    /// retries reconnects to the host before resending what did not succeed. A
    /// definitive refusal (quota, rights) interrupts immediately.
    pub(crate) fn fetch_chunk_remote_pub(&self, id: &ChunkId) -> Option<Vec<u8>> {
        self.fetch_chunk_remote(id)
    }

    /// Lists, at each reachable host, the chunks it holds for us.
    pub(crate) fn list_all_hosted(&self) -> Vec<(crate::maintenance::HostListing, Vec<ChunkId>)> {
        let Some(net) = self.net() else {
            return Vec::new();
        };
        if Handle::try_current().is_ok() {
            return Vec::new();
        }
        net.handle().block_on(async {
            let (peers, _) = self.connect_known(&net, true).await;
            let mut out = Vec::new();
            for peer in peers.into_iter().filter(|p| p.access().can_host()) {
                let label = peer.access().member.short();
                let mut ids = Vec::new();
                let mut after = None;
                let mut error = None;
                loop {
                    match timeout(CONTROL_TIMEOUT, peer.list_hosted(after, 4096)).await {
                        Ok(Ok((page, more))) => {
                            after = page.last().copied();
                            ids.extend(page);
                            if !more {
                                break;
                            }
                        }
                        Ok(Err(e)) => {
                            error = Some(e.to_string());
                            break;
                        }
                        Err(_) => {
                            error = Some("timed out".into());
                            break;
                        }
                    }
                }
                out.push((
                    crate::maintenance::HostListing {
                        label,
                        peer: Some(peer),
                        error,
                    },
                    ids,
                ));
            }
            out
        })
    }

    /// Asks every reachable host to forget the versions of a deleted space. One entry per host:
    /// its label and the error, if it could not be asked.
    pub(crate) fn drop_space_on_hosts(&self, space: SpaceId) -> Vec<(String, Option<String>)> {
        let Some(net) = self.net() else {
            return Vec::new();
        };
        if Handle::try_current().is_ok() {
            return Vec::new();
        }
        net.handle().block_on(async {
            let (peers, _) = self.connect_known(&net, true).await;
            let mut out = Vec::new();
            for peer in peers.into_iter().filter(|p| p.access().can_host()) {
                let error = match timeout(CONTROL_TIMEOUT, peer.drop_space(space)).await {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(e.to_string()),
                    Err(_) => Some("timed out".to_string()),
                };
                out.push((peer.access().member.short(), error));
            }
            out
        })
    }

    /// Asks a host to forget `ids` (in batches).
    pub(crate) fn drop_on_host(&self, peer: &Peer, ids: &[ChunkId]) -> Result<usize, String> {
        let net = self.net().ok_or("network stopped")?;
        net.handle().block_on(async {
            let mut dropped = 0;
            for batch in ids.chunks(1024) {
                dropped += timeout(CONTROL_TIMEOUT, peer.drop_chunks(batch.to_vec()))
                    .await
                    .map_err(|_| "timed out".to_string())?
                    .map_err(|e| e.to_string())?;
            }
            Ok(dropped)
        })
    }

    pub(crate) async fn replicate_pub(
        &self,
        net: &Arc<NetState>,
        space: &Space,
        host: Peer,
    ) -> Result<HostReport, NetError> {
        self.replicate_async(net, space, host).await
    }

    pub(crate) async fn connect_known_pub(&self, net: &Arc<NetState>) -> (Vec<Peer>, Vec<String>) {
        self.connect_known(net, true).await
    }

    pub(crate) async fn replicate_async(
        &self,
        net: &Arc<NetState>,
        space: &Space,
        host: Peer,
    ) -> Result<HostReport, NetError> {
        let mut host = host;
        let mut report = HostReport {
            host: String::new(),
            space: space.id().to_string()[..8].to_string(),
            heads_sent: 0,
            chunks_sent: 0,
            bytes_sent: 0,
            skipped: false,
            error: None,
        };
        // Only the newest version to begin with: a space with tens of thousands of versions must
        // not have them all read and checked at each pass just to find that nothing changed.
        let tip = self
            .heads
            .latest(&space.id())
            .map_err(|e| NetError::Protocol(e.to_string()))?;
        let Some(tip) = tip.as_ref() else {
            report.skipped = true;
            return Ok(report);
        };
        let device = host.device();
        let cache_key = (device, space.id());
        let tip_hash = tip.hash();
        let before = self.replicated.locked().get(&cache_key).copied();
        if before.is_some_and(|r| r.tip == tip_hash) {
            report.skipped = true;
            return Ok(report);
        }

        // Chunks missing at the host. Those it was found to have at the last check are not asked
        // about again, only the ones found since: asking about every chunk of a library of
        // hundreds of thousands, after each write, is a round trip per thousand each time. A full
        // check is made now and then (the host may have lost some), and again after a restart.
        let after = before
            .filter(|r| r.checked_at.elapsed() < FULL_CHECK_EVERY)
            .map(|r| r.checkpoint);
        let snapshot =
            tokio::task::block_in_place(|| self.retained_snapshot(&self.library, space, after))
                .map_err(|e| NetError::Protocol(e.to_string()))?;
        let ids = &snapshot.chunks;
        let mut pending: Vec<ChunkId> = Vec::new();
        for batch in ids.chunks(HAVE_BATCH) {
            let have = host.have_chunks(batch).await?;
            pending.extend(
                batch
                    .iter()
                    .zip(have)
                    .filter(|(_, h)| !h)
                    .map(|(id, _)| *id),
            );
        }

        for round in 0..ATTEMPT_ROUNDS {
            if pending.is_empty() {
                break;
            }
            // At most REPLICATION_PARALLELISM chunks are in flight, the next one is started as one
            // ends: a task per missing chunk, all started at once, held a few hundred bytes each
            // (a host that lacks a library of hundreds of thousands of chunks took the node's
            // whole memory before the first one was sent).
            let mut queue = std::mem::take(&mut pending).into_iter();
            let mut tasks = JoinSet::new();
            let mut fatal = None;
            loop {
                while tasks.len() < REPLICATION_PARALLELISM {
                    let Some(id) = queue.next() else { break };
                    let (host, local) = (host.clone(), self.local_chunks.clone());
                    tasks.spawn(async move {
                        let sent = match local.get(&id) {
                            Ok(bytes) => {
                                host.put_chunk(id, &bytes).await.map(|_| bytes.len() as u64)
                            }
                            Err(e) => Err(NetError::Protocol(format!("local chunk {id}: {e}"))),
                        };
                        (id, sent)
                    });
                }
                let Some(done) = tasks.join_next().await else {
                    break;
                };
                let Ok((id, sent)) = done else { continue };
                match sent {
                    Ok(size) => {
                        report.chunks_sent += 1;
                        report.bytes_sent += size;
                    }
                    Err(e) if is_transient(&e) => pending.push(id),
                    Err(e) => {
                        // Quota, rights, inconsistency: no point insisting.
                        tasks.abort_all();
                        fatal = Some(e);
                        break;
                    }
                }
            }
            if let Some(e) = fatal {
                return Err(e);
            }
            if pending.is_empty() {
                break;
            }
            tracing::debug!(
                "{} chunk(s) to resend (round {round}): reconnecting",
                pending.len()
            );
            tokio::time::sleep(backoff(round)).await;
            // If the outage is still ongoing, reconnection fails: that is no reason to give
            // up everything, the next round will try again.
            match self.reconnect(net, &device).await {
                Ok(peer) => host = peer,
                Err(e) if is_transient(&e) => {}
                Err(e) => return Err(e),
            }
        }
        if !pending.is_empty() {
            return Err(NetError::Connect(format!(
                "{} chunk(s) could not be sent after {ATTEMPT_ROUNDS} attempts",
                pending.len()
            )));
        }

        // Missing versions (with a reconnection if the link dropped in the meantime).
        let history = self
            .heads
            .history(&space.id())
            .map_err(|e| NetError::Protocol(e.to_string()))?;
        for round in 0..ATTEMPT_ROUNDS {
            match self.push_heads(space, &history, &host, &mut report).await {
                Ok(()) => break,
                Err(e) if is_transient(&e) && round + 1 < ATTEMPT_ROUNDS => {
                    tokio::time::sleep(backoff(round)).await;
                    match self.reconnect(net, &device).await {
                        Ok(peer) => host = peer,
                        Err(e) if is_transient(&e) => {}
                        Err(e) => return Err(e),
                    }
                }
                Err(e) => return Err(e),
            }
        }
        let checked_at = match (snapshot.complete, before) {
            (false, Some(r)) => r.checked_at,
            _ => Instant::now(),
        };
        self.replicated.locked().insert(
            cache_key,
            Replicated {
                tip: tip_hash,
                checkpoint: snapshot.checkpoint,
                checked_at,
            },
        );
        Ok(report)
    }

    pub(crate) async fn push_heads(
        &self,
        space: &Space,
        history: &[amana_library::Head],
        host: &Peer,
        report: &mut HostReport,
    ) -> Result<(), NetError> {
        let first_missing = match host.head_tip(space.id()).await? {
            None => 0,
            Some((seq, hash)) => {
                let ours = history.get(seq as usize);
                if ours.map(|h| h.hash()) != Some(hash) {
                    return Err(NetError::Protocol(
                        "the host has a version that diverges from ours".into(),
                    ));
                }
                seq as usize + 1
            }
        };
        for batch in history[first_missing..].chunks(MAX_HEADS_PER_MESSAGE) {
            host.put_heads(batch.to_vec()).await?;
            report.heads_sent += batch.len();
        }
        Ok(())
    }

    /// Re-establishes the connection to a known peer (after an interruption).
    pub(crate) async fn reconnect(
        &self,
        net: &Arc<NetState>,
        device: &DeviceId,
    ) -> Result<Peer, NetError> {
        net.forget(device);
        let addr = self
            .state()
            .peers
            .iter()
            .find(|p| device_of(&p.addr) == *device)
            .map(|p| p.addr.clone())
            .ok_or_else(|| NetError::Connect("peer removed in the meantime".into()))?;
        let peer = net.network.connect(addr).await?;
        net.remember(*device, peer.clone());
        Ok(peer)
    }

    /// Does the access granted to a peer (at the handshake) still hold?
    ///
    /// Used on both sides: by the server on each request received, and by us before
    /// reusing an open connection.
    pub(crate) fn access_valid(&self, access: &PeerAccess) -> bool {
        let now = self.clock.now();
        let me = self.identity.id();
        if access.same_member && access.member == me {
            return true;
        }
        let state = self.state();
        let still_in_a_community = access.communities.iter().any(|id| {
            state
                .communities
                .iter()
                .any(|c| c.id() == *id && !c.is_revoked(&access.member, now))
        });
        let still_reader = access.reads_my_spaces
            && state
                .spaces
                .values()
                .any(|s| s.is_owned_by(&me) && s.readers().any(|r| r.id == access.member));
        let still_owner = access.owns_spaces_i_read
            && state
                .spaces
                .values()
                .any(|s| !s.is_owned_by(&me) && s.owner() == access.member);
        still_in_a_community || still_reader || still_owner
    }

    // ----- Roster ---------------------------------------------------------------------

    pub(crate) fn roster_updates(&self, community: &CommunityId) -> Option<Vec<CommunityUpdate>> {
        self.state()
            .communities
            .iter()
            .find(|c| c.id() == *community)
            .map(|c| c.export_updates())
    }

    /// Applies received roster updates. Returns (applied, rejected).
    pub(crate) fn apply_roster_updates(
        &self,
        community: &CommunityId,
        updates: Vec<CommunityUpdate>,
    ) -> Result<(usize, usize), NodeError> {
        let now = self.clock.now();
        let mut state = self.state();
        let Some(c) = state.communities.iter_mut().find(|c| c.id() == *community) else {
            return Ok((0, updates.len()));
        };
        let report = c.apply_many(updates, now);
        if report.applied > 0 {
            self.persist(state)?;
        }
        Ok((report.applied, report.rejected.len()))
    }
}

/// Hosts of a space: one device per member, chosen stably (hash of
/// the space and the member) to spread the load across members.
///
/// Demoted hosts (repeated audit failures) come after the others: we only fall back to them
/// when there are not enough alternatives.
pub(crate) fn choose_hosts<'a>(
    space: &SpaceId,
    peers: &'a [Peer],
    factor: usize,
    unreliable: &std::collections::HashSet<MemberId>,
) -> Vec<&'a Peer> {
    let mut by_member: HashMap<MemberId, &Peer> = HashMap::new();
    for peer in peers.iter().filter(|p| p.access().can_host()) {
        by_member.entry(peer.access().member).or_insert(peer);
    }
    let mut hosts: Vec<&Peer> = by_member.into_values().collect();
    hosts.sort_by_key(|p| {
        (
            unreliable.contains(&p.access().member),
            Hash::of_parts(&[
                space.as_hash().as_bytes(),
                p.access().member.verifying_key().as_bytes(),
            ]),
        )
    });
    hosts.truncate(factor);
    hosts
}

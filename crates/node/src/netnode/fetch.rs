//! On-demand chunk reads and retrieval of shared-space versions.
use super::*;

impl Node {
    // ----- On-demand reads ------------------------------------------------------------

    /// Fetches a chunk from peers (called by the storage when it is missing locally).
    pub(crate) fn fetch_chunk_remote(&self, id: &ChunkId) -> Option<Vec<u8>> {
        // Called from a runtime task: we cannot block, so we give up.
        if Handle::try_current().is_ok() {
            return None;
        }
        let net = self.net()?;
        net.handle.block_on(self.fetch_chunk_async(&net, id))
    }

    /// Downloads a chunk from peers, with resumption.
    ///
    /// Bytes already received are kept from one peer to the next and from one attempt to the next. A
    /// transport error on a peer we were connected to (outage, timeout) triggers a
    /// new round with reconnection; if nobody has the chunk, we stop immediately.
    pub(crate) async fn fetch_chunk_async(
        &self,
        net: &Arc<NetState>,
        id: &ChunkId,
    ) -> Option<Vec<u8>> {
        let attempt = async {
            let mut partial = PartialChunk::new(*id);
            let mut reconnect = false;
            // Has a connection already broken mid-transfer? Then we persevere, even if
            // reconnection still fails (the outage may last longer than one round).
            let mut broken = false;
            for round in 0..ATTEMPT_ROUNDS {
                let (peers, unreachable) = self.connect_known(net, reconnect).await;
                let mut transport_error = broken && peers.is_empty() && !unreachable.is_empty();
                for peer in peers.iter().filter(|p| p.access().can_fetch_from()) {
                    match peer.resume_chunk(&mut partial).await {
                        Ok(true) => return partial.into_bytes(),
                        Ok(false) => {}
                        Err(e) if is_transient(&e) => transport_error = true,
                        Err(_) => {} // refusal, lying peer: try the next one
                    }
                }
                if !transport_error {
                    return None; // nobody has it (or nobody wants to give it to us)
                }
                broken = true;
                tracing::debug!(
                    "download interrupted at {} bytes (round {round}): resuming",
                    partial.received()
                );
                reconnect = true;
                tokio::time::sleep(backoff(round)).await;
            }
            None
        };
        timeout(FETCH_OVERALL_CAP, attempt).await.ok().flatten()
    }

    /// Downloads in parallel those chunks that are missing locally. Returns how many were
    /// fetched. Each chunk keeps its resume state from one round to the next.
    pub(crate) fn prefetch_chunks(&self, ids: &[ChunkId]) -> usize {
        let Some(net) = self.net() else { return 0 };
        if Handle::try_current().is_ok() {
            return 0;
        }
        let mut pending: HashMap<ChunkId, PartialChunk> = ids
            .iter()
            .filter(|id| !self.local_chunks.has(id).unwrap_or(true))
            .map(|id| (*id, PartialChunk::new(*id)))
            .collect();
        if pending.is_empty() {
            return 0;
        }
        net.handle.block_on(async {
            let mut fetched = 0;
            let mut reconnect = false;
            let mut broken = false;
            for round in 0..ATTEMPT_ROUNDS {
                if pending.is_empty() {
                    break;
                }
                let (peers, unreachable) = self.connect_known(&net, reconnect).await;
                let readers: Vec<Peer> = peers
                    .into_iter()
                    .filter(|p| p.access().can_fetch_from())
                    .collect();
                if readers.is_empty() {
                    // Nobody to talk to. If a connection just broke, the outage may be
                    // ongoing: we retry. Otherwise (no peer ever answered), we stop.
                    if broken && !unreachable.is_empty() {
                        reconnect = true;
                        tokio::time::sleep(backoff(round)).await;
                        continue;
                    }
                    break;
                }
                let permits = Arc::new(tokio::sync::Semaphore::new(PREFETCH_PARALLELISM));
                let mut tasks = JoinSet::new();
                for (id, mut partial) in pending.drain() {
                    let (readers, permits) = (readers.clone(), permits.clone());
                    tasks.spawn(async move {
                        let _permit = permits.acquire_owned().await.ok();
                        let mut transport_error = false;
                        for peer in &readers {
                            match peer.resume_chunk(&mut partial).await {
                                Ok(true) => return (id, partial, Fetch::Done),
                                Ok(false) => {}
                                Err(e) if is_transient(&e) => transport_error = true,
                                Err(_) => {}
                            }
                        }
                        let outcome = if transport_error {
                            Fetch::Retry
                        } else {
                            Fetch::Missing
                        };
                        (id, partial, outcome)
                    });
                }
                while let Some(done) = tasks.join_next().await {
                    let Ok((id, partial, outcome)) = done else {
                        continue;
                    };
                    match outcome {
                        Fetch::Done => {
                            if let Some(bytes) = partial.into_bytes() {
                                if self.local_chunks.put(id, &bytes).is_ok() {
                                    fetched += 1;
                                }
                            }
                        }
                        Fetch::Retry => {
                            pending.insert(id, partial);
                        }
                        Fetch::Missing => {}
                    }
                }
                if pending.is_empty() {
                    break;
                }
                reconnect = true;
                broken = true;
                tokio::time::sleep(backoff(round)).await;
            }
            fetched
        })
    }

    /// Prefetches the chunks of a file of a shared space, in parallel.
    pub(crate) fn prefetch_file(&self, space: &Space, path: &str) {
        if self.net().is_none() {
            return;
        }
        // Missing folders are fetched on demand while reading the tree.
        if let Ok(ids) = self.library.file_chunks(space, path) {
            self.prefetch_chunks(&ids);
        }
    }

    // ----- Versions -------------------------------------------------------------------

    /// Updates the versions of a shared space from peers (best-effort, time-bounded).
    pub(crate) fn refresh_space(&self, space: &Space) -> usize {
        let Some(net) = self.net() else { return 0 };
        if Handle::try_current().is_ok() {
            return 0;
        }
        // `timeout` must be created *inside* the runtime: hence the enclosing async block.
        net.handle
            .block_on(async {
                timeout(REFRESH_TIMEOUT, async {
                    let (peers, _) = self.connect_known(&net, false).await;
                    self.refresh_heads_async(space, &peers).await
                })
                .await
            })
            .unwrap_or(0)
    }

    /// Fetches the new versions of `space` from peers. Returns how many were added.
    pub(crate) async fn refresh_heads_async(&self, space: &Space, peers: &[Peer]) -> usize {
        let owner = space.owner();
        let mut added = 0;
        for peer in peers.iter().filter(|p| p.access().can_fetch_from()) {
            while let Ok(latest) = self.heads.latest(&space.id()) {
                let tip = latest.map(|h| (h.body.seq, h.hash()));
                let incoming = match timeout(
                    CONTROL_TIMEOUT,
                    peer.get_heads(space.id(), tip.map(|(seq, _)| seq)),
                )
                .await
                {
                    Ok(Ok(heads)) if !heads.is_empty() => heads,
                    _ => break,
                };
                let received = incoming.len();
                let verified = match verify_head_chain(&space.id(), &owner, tip, incoming) {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!("versions rejected from a peer: {e}");
                        break;
                    }
                };
                let mut stored = 0;
                for head in &verified {
                    if self.heads.append(head).is_err() {
                        break; // a concurrent write took its place: we will retry
                    }
                    stored += 1;
                }
                added += stored;
                if stored == 0 || received < MAX_HEADS_PER_MESSAGE {
                    break;
                }
            }
        }
        if added > 0 {
            self.emit(crate::hooks::FileEvent::Changed);
        }
        added
    }

    /// Downloads a complete local copy of a shared space (latest version) and will
    /// serve it again to other peers.
    pub fn pull_space(&self, name: &str) -> Result<PullReport, NodeError> {
        let space = self.space(name)?;
        let net = self.net_required()?;
        let heads_fetched = self.refresh_space(&space);
        // Tree traversal: missing folders are downloaded on demand.
        let ids = self.library.reachable_chunks(&space, false)?;
        let already_local = ids
            .iter()
            .filter(|id| self.local_chunks.has(id).unwrap_or(false))
            .count();
        let chunks_fetched = self.prefetch_chunks(&ids);
        let missing = ids
            .iter()
            .filter(|id| !self.local_chunks.has(id).unwrap_or(false))
            .count();
        let _ = net;
        if missing > 0 {
            return Err(NodeError::Network(format!(
                "{missing} chunk(s) not found among the known peers"
            )));
        }
        Ok(PullReport {
            heads_fetched,
            chunks_fetched,
            already_local,
        })
    }
}

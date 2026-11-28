//! Lecture à la demande des chunks et récupération des versions d'espaces partagés.
use super::*;

impl Node {
    // ----- Lecture à la demande -------------------------------------------------------

    /// Récupère un chunk chez les pairs (appelé par le stockage quand il manque en local).
    pub(crate) fn fetch_chunk_remote(&self, id: &ChunkId) -> Option<Vec<u8>> {
        // Appelé depuis une tâche du runtime: on ne peut pas bloquer, on renonce.
        if Handle::try_current().is_ok() {
            return None;
        }
        let net = self.net()?;
        net.handle.block_on(self.fetch_chunk_async(&net, id))
    }

    /// Télécharge un chunk chez les pairs, avec reprise.
    ///
    /// Les octets déjà reçus sont conservés d'un pair à l'autre et d'une tentative à l'autre. Une
    /// erreur de transport sur un pair auquel on était connecté (coupure, délai) déclenche un
    /// nouveau tour avec reconnexion; si personne n'a le chunk, on s'arrête tout de suite.
    pub(crate) async fn fetch_chunk_async(
        &self,
        net: &Arc<NetState>,
        id: &ChunkId,
    ) -> Option<Vec<u8>> {
        let attempt = async {
            let mut partial = PartialChunk::new(*id);
            let mut reconnect = false;
            // Une connexion a-t-elle déjà cassé en plein transfert ? Alors on persévère, même si
            // la reconnexion échoue encore (la coupure peut durer plus qu'un tour).
            let mut broken = false;
            for round in 0..ATTEMPT_ROUNDS {
                let (peers, unreachable) = self.connect_known(net, reconnect).await;
                let mut transport_error = broken && peers.is_empty() && !unreachable.is_empty();
                for peer in peers.iter().filter(|p| p.access().can_fetch_from()) {
                    match peer.resume_chunk(&mut partial).await {
                        Ok(true) => return partial.into_bytes(),
                        Ok(false) => {}
                        Err(e) if is_transient(&e) => transport_error = true,
                        Err(_) => {} // refus, pair qui ment: on essaie le suivant
                    }
                }
                if !transport_error {
                    return None; // personne ne l'a (ou personne ne veut nous le donner)
                }
                broken = true;
                tracing::debug!(
                    "téléchargement interrompu à {} octets (tour {round}): reprise",
                    partial.received()
                );
                reconnect = true;
                tokio::time::sleep(backoff(round)).await;
            }
            None
        };
        timeout(FETCH_OVERALL_CAP, attempt).await.ok().flatten()
    }

    /// Télécharge en parallèle ceux des chunks qui manquent en local. Renvoie combien ont été
    /// récupérés. Chaque chunk garde son état de reprise d'un tour à l'autre.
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
                    // Personne à qui parler. Si une connexion vient de casser, la coupure dure
                    // peut-être: on réessaie. Sinon (aucun pair n'a jamais répondu), on s'arrête.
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

    /// Précharge les chunks d'un fichier d'un espace partagé, en parallèle.
    pub(crate) fn prefetch_file(&self, space: &Space, path: &str) {
        if self.net().is_none() {
            return;
        }
        // Les dossiers manquants se récupèrent à la demande pendant la lecture de l'arbre.
        if let Ok(ids) = self.library.file_chunks(space, path) {
            self.prefetch_chunks(&ids);
        }
    }

    // ----- Versions -------------------------------------------------------------------

    /// Met à jour les versions d'un espace partagé auprès des pairs (au mieux, borné dans le temps).
    pub(crate) fn refresh_space(&self, space: &Space) -> usize {
        let Some(net) = self.net() else { return 0 };
        if Handle::try_current().is_ok() {
            return 0;
        }
        // `timeout` doit être créé *dans* le runtime: d'où le bloc asynchrone englobant.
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

    /// Récupère les nouvelles versions de `space` chez les pairs. Renvoie combien ont été ajoutées.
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
                        tracing::warn!("versions refusées d'un pair: {e}");
                        break;
                    }
                };
                let mut stored = 0;
                for head in &verified {
                    if self.heads.append(head).is_err() {
                        break; // une écriture concurrente a pris la place: on réessaiera
                    }
                    stored += 1;
                }
                added += stored;
                if stored == 0 || received < MAX_HEADS_PER_MESSAGE {
                    break;
                }
            }
        }
        added
    }

    /// Télécharge une copie locale complète d'un espace partagé (dernière version) et la
    /// resservira aux autres pairs.
    pub fn pull_space(&self, name: &str) -> Result<PullReport, NodeError> {
        let space = self.space(name)?;
        let net = self.net_required()?;
        let heads_fetched = self.refresh_space(&space);
        // Parcours de l'arbre: les dossiers manquants se téléchargent à la demande.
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
                "{missing} chunk(s) introuvable(s) chez les pairs connus"
            )));
        }
        Ok(PullReport {
            heads_fetched,
            chunks_fetched,
            already_local,
        })
    }
}

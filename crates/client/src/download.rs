//! Multi-peer download: each chunk comes from whichever trusted peer has it.

use std::{
    collections::HashMap,
    io::Write,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use amana_crypto::Hasher;
use amana_library::{open_chunk, ChunkRef, FileRecord};
use amana_net::{Fetched, Network, Outcome, PartialChunk, Peer, Swarm, Verify};
use amana_remote::Session;
use tokio::{sync::mpsc, time::timeout};

use crate::{decode_ticket, ClientError, DownloadOptions};

/// What one peer contributed to a download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerShare {
    /// The peer's device key (hexadecimal).
    pub device: String,
    pub chunks: usize,
    /// Encrypted bytes received from this peer.
    pub bytes: u64,
}

/// Outcome of a download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadReport {
    /// Size of the file.
    pub size: u64,
    pub chunks: usize,
    /// Hash of the content (hexadecimal), as recorded in the version.
    pub content_hash: String,
    /// Modification time, Unix seconds.
    pub modified: u64,
    /// Peers reached, whether or not they served anything.
    pub peers_reached: usize,
    /// Peers that served at least one chunk.
    pub shares: Vec<PeerShare>,
}

struct Source {
    peer: Peer,
    device: String,
}

/// How long a peer that could not be reached is left alone before it is tried again.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// Once a first peer is connected, how long the others are waited for: a peer that is down must
/// not hold a download back for as long as its connection attempt lasts.
const GRACE: Duration = Duration::from_millis(400);

/// The peers downloads come from, kept from one download to the next: a connection costs round
/// trips (handshake, path discovery), a gallery asks for hundreds of files, and a peer that is
/// down is not tried again at each of them.
#[derive(Default)]
pub(crate) struct Peers {
    live: Mutex<HashMap<String, Peer>>,
    failed: Mutex<HashMap<String, Instant>>,
}

impl Peers {
    /// Closes the connections, so that the transfers under way fail at once, and forgets them.
    pub(crate) fn close_all(&self) {
        for peer in self.live.lock().unwrap_or_else(|e| e.into_inner()).values() {
            peer.close();
        }
        self.clear();
    }

    /// Forgets the connections (after an error: they may be the reason).
    pub(crate) fn clear(&self) {
        self.live.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

pub(crate) async fn download(
    network: &Network,
    session: &Session,
    record: &FileRecord,
    out: &mut dyn Write,
    options: DownloadOptions,
    peers: &Arc<Peers>,
) -> Result<DownloadReport, ClientError> {
    let sources = connect_all(network, session, options, peers).await;
    if sources.is_empty() && !record.chunks.is_empty() {
        return Err(ClientError::Invalid(
            "no peer could be reached to download from".into(),
        ));
    }
    let peers_reached = sources.len();
    let total = record.chunks.len();

    // Each peer pulls chunks from a shared queue at its own pace, and every chunk is decrypted
    // and checked as it arrives (a peer whose bytes do not decrypt is not asked again for it).
    let per_peer = options
        .parallelism
        .max(1)
        .div_ceil(peers_reached.max(1))
        .max(4);
    let window = per_peer * peers_reached.max(1) * 2;
    let sealed_chunks = Arc::new(record.chunks.clone());
    let verify: Verify<Vec<u8>> = {
        let chunks = sealed_chunks.clone();
        Box::new(move |index, sealed| open_chunk(&chunks[index], sealed).ok())
    };
    let mut swarm = Swarm::start(
        sources.into_iter().map(|s| s.peer).collect(),
        record
            .chunks
            .iter()
            .map(|c| PartialChunk::new(c.id))
            .collect(),
        per_peer,
        verify,
    );
    swarm.allow(window);

    let mut shares: HashMap<String, (usize, u64)> = HashMap::new();
    let mut ready: HashMap<usize, Vec<u8>> = HashMap::new();
    let mut hasher = Hasher::new();
    let mut written: u64 = 0;
    let mut next_write = 0usize;
    while next_write < total {
        let Some(Fetched { index, outcome }) = swarm.next().await else {
            break;
        };
        match outcome {
            Outcome::Done {
                value,
                sealed_len,
                from,
            } => {
                let entry = shares.entry(from.to_string()).or_default();
                entry.0 += 1;
                entry.1 += sealed_len;
                ready.insert(index, value);
            }
            Outcome::Missing | Outcome::Interrupted(_) => {
                return Err(ClientError::Invalid(format!(
                    "chunk {} of the file is unavailable on every reachable peer",
                    index + 1
                )));
            }
        }
        while let Some(plain) = ready.remove(&next_write) {
            hasher.update(&plain);
            out.write_all(&plain)?;
            written += plain.len() as u64;
            next_write += 1;
        }
        swarm.allow(next_write + window);
    }
    out.flush()?;

    if written != record.size || hasher.finalize() != record.content_hash {
        return Err(ClientError::Invalid(
            "the downloaded file does not match its recorded size or hash".into(),
        ));
    }
    let mut shares: Vec<PeerShare> = shares
        .into_iter()
        .map(|(device, (chunks, bytes))| PeerShare {
            device,
            chunks,
            bytes,
        })
        .collect();
    shares.sort_by(|a, b| b.chunks.cmp(&a.chunks).then(a.device.cmp(&b.device)));
    Ok(DownloadReport {
        size: record.size,
        chunks: total,
        content_hash: record.content_hash.to_string(),
        modified: record.modified.as_secs(),
        peers_reached,
        shares,
    })
}

/// The plain content of some chunks of a file, in the order given, each from whichever peer has
/// it and checked as it arrives: what a player that jumps about in a video needs, instead of the
/// whole file.
pub(crate) async fn fetch_chunks(
    network: &Network,
    session: &Session,
    chunks: &[ChunkRef],
    options: DownloadOptions,
    peers: &Arc<Peers>,
) -> Result<Vec<Vec<u8>>, ClientError> {
    if chunks.is_empty() {
        return Ok(Vec::new());
    }
    let sources = connect_all(network, session, options, peers).await;
    if sources.is_empty() {
        return Err(ClientError::Invalid(
            "no peer could be reached to download from".into(),
        ));
    }
    let per_peer = options.parallelism.max(1).div_ceil(sources.len()).max(4);
    let owned = Arc::new(chunks.to_vec());
    let verify: Verify<Vec<u8>> = {
        let chunks = owned.clone();
        Box::new(move |index, sealed| open_chunk(&chunks[index], sealed).ok())
    };
    let mut swarm = Swarm::start(
        sources.into_iter().map(|s| s.peer).collect(),
        chunks.iter().map(|c| PartialChunk::new(c.id)).collect(),
        per_peer,
        verify,
    );
    swarm.allow(chunks.len());
    let mut got: Vec<Option<Vec<u8>>> = vec![None; chunks.len()];
    for _ in 0..chunks.len() {
        let Some(Fetched { index, outcome }) = swarm.next().await else {
            break;
        };
        match outcome {
            Outcome::Done { value, .. } => got[index] = Some(value),
            Outcome::Missing | Outcome::Interrupted(_) => {
                return Err(ClientError::Invalid(
                    "a chunk of the file is unavailable on every reachable peer".into(),
                ));
            }
        }
    }
    got.into_iter()
        .map(|c| c.ok_or_else(|| ClientError::Invalid("a chunk of the file did not arrive".into())))
        .collect()
}

/// The peers the node vouches for: the ones already connected, else the first that answers (and
/// the others that answer within [`GRACE`]). The attempts that are not over go on in the
/// background, so that the next download finds those peers connected.
async fn connect_all(
    network: &Network,
    session: &Session,
    options: DownloadOptions,
    peers: &Arc<Peers>,
) -> Vec<Source> {
    let mut sources: Vec<Source> = Vec::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<Source>();
    let mut attempts = 0usize;
    // A peer that failed is left alone only while another one serves: with none, try them all.
    let any_live = {
        let live = peers.live.lock().unwrap_or_else(|e| e.into_inner());
        session
            .peers
            .iter()
            .any(|p| live.get(&p.device).is_some_and(Peer::is_open))
    };
    for plan in &session.peers {
        let live = peers
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&plan.device)
            .filter(|p| p.is_open())
            .cloned();
        if let Some(peer) = live {
            sources.push(Source {
                peer,
                device: plan.device.clone(),
            });
            continue;
        }
        let recently_failed = peers
            .failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&plan.device)
            .is_some_and(|at| at.elapsed() < RETRY_AFTER);
        let Ok(addr) = decode_ticket(&plan.ticket) else {
            continue;
        };
        if recently_failed && any_live {
            continue;
        }
        attempts += 1;
        let (network, device, peers, tx) = (
            network.clone(),
            plan.device.clone(),
            peers.clone(),
            tx.clone(),
        );
        tokio::spawn(async move {
            let connected = timeout(options.connect_timeout, network.connect(addr))
                .await
                .ok()
                .and_then(Result::ok)
                .filter(|peer| peer.access().can_fetch_from());
            match connected {
                Some(peer) => {
                    peers
                        .live
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(device.clone(), peer.clone());
                    let _ = tx.send(Source { peer, device });
                }
                None => {
                    peers
                        .failed
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(device, Instant::now());
                }
            }
        });
    }
    drop(tx);
    // Nobody connected yet: wait for the first one (all the attempts end, one way or another, and
    // the channel closes), then briefly for the others.
    if sources.is_empty() && attempts > 0 {
        if let Some(first) = rx.recv().await {
            sources.push(first);
            let _ = timeout(GRACE, async {
                while let Some(more) = rx.recv().await {
                    sources.push(more);
                }
            })
            .await;
        }
    }
    // A stable order.
    sources.sort_by(|a, b| a.device.cmp(&b.device));
    sources
}

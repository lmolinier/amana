//! Multi-peer download: each chunk comes from whichever trusted peer has it.

use std::{
    collections::HashMap,
    io::Write,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use amana_crypto::Hasher;
use amana_library::{open_chunk, ChunkRef, FileRecord};
use amana_net::{NetError, Network, Peer};
use amana_remote::Session;
use tokio::{sync::Semaphore, task::JoinSet, time::timeout};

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
    /// Set after a transport failure: the other peers take over.
    dead: AtomicBool,
}

type Shares = Arc<Mutex<HashMap<String, (usize, u64)>>>;

pub(crate) async fn download(
    network: &Network,
    session: &Session,
    record: &FileRecord,
    out: &mut dyn Write,
    options: DownloadOptions,
) -> Result<DownloadReport, ClientError> {
    let sources = Arc::new(connect_all(network, session, options).await);
    if sources.is_empty() && !record.chunks.is_empty() {
        return Err(ClientError::Invalid(
            "no peer could be reached to download from".into(),
        ));
    }

    let shares: Shares = Arc::new(Mutex::new(HashMap::new()));
    let permits = Arc::new(Semaphore::new(options.parallelism.max(1)));
    let total = record.chunks.len();
    let window = options.parallelism.max(1) * 2;

    let mut tasks: JoinSet<(usize, Result<Vec<u8>, ClientError>)> = JoinSet::new();
    let mut ready: HashMap<usize, Vec<u8>> = HashMap::new();
    let mut hasher = Hasher::new();
    let mut written: u64 = 0;
    let (mut next_spawn, mut next_write) = (0usize, 0usize);

    while next_write < total {
        // Keep a bounded number of chunks in flight or waiting to be written in order.
        while next_spawn < total && next_spawn - next_write < window {
            let index = next_spawn;
            let chunk = record.chunks[index].clone();
            let (sources, shares, permits) = (sources.clone(), shares.clone(), permits.clone());
            tasks.spawn(async move {
                let _permit = permits.acquire_owned().await.ok();
                (index, fetch(&sources, &shares, index, &chunk).await)
            });
            next_spawn += 1;
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        let (index, result) =
            joined.map_err(|e| ClientError::Invalid(format!("download task: {e}")))?;
        ready.insert(index, result?);
        while let Some(plain) = ready.remove(&next_write) {
            hasher.update(&plain);
            out.write_all(&plain)?;
            written += plain.len() as u64;
            next_write += 1;
        }
    }
    out.flush()?;

    if written != record.size || hasher.finalize() != record.content_hash {
        return Err(ClientError::Invalid(
            "the downloaded file does not match its recorded size or hash".into(),
        ));
    }
    let mut shares: Vec<PeerShare> = shares
        .lock()
        .expect("shares lock")
        .iter()
        .map(|(device, (chunks, bytes))| PeerShare {
            device: device.clone(),
            chunks: *chunks,
            bytes: *bytes,
        })
        .collect();
    shares.sort_by(|a, b| b.chunks.cmp(&a.chunks).then(a.device.cmp(&b.device)));
    Ok(DownloadReport {
        size: record.size,
        chunks: total,
        content_hash: record.content_hash.to_string(),
        modified: record.modified.as_secs(),
        peers_reached: sources.len(),
        shares,
    })
}

/// Connects to every peer the node vouches for, in parallel. Unreachable peers are skipped.
async fn connect_all(
    network: &Network,
    session: &Session,
    options: DownloadOptions,
) -> Vec<Source> {
    let mut tasks = JoinSet::new();
    for plan in &session.peers {
        let Ok(addr) = decode_ticket(&plan.ticket) else {
            continue;
        };
        let (network, device) = (network.clone(), plan.device.clone());
        tasks.spawn(async move {
            let peer = timeout(options.connect_timeout, network.connect(addr))
                .await
                .ok()?
                .ok()?;
            Some(Source {
                peer,
                device,
                dead: AtomicBool::new(false),
            })
        });
    }
    let mut sources = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        if let Ok(Some(source)) = joined {
            if source.peer.access().can_fetch_from() {
                sources.push(source);
            }
        }
    }
    // A stable order, so that the rotation below spreads chunks the same way every time.
    sources.sort_by(|a, b| a.device.cmp(&b.device));
    sources
}

/// One chunk: tries the peers starting at a different one for each chunk (which spreads the load
/// across them), moving on when a peer does not have it or fails.
async fn fetch(
    sources: &[Source],
    shares: &Shares,
    index: usize,
    chunk: &ChunkRef,
) -> Result<Vec<u8>, ClientError> {
    for step in 0..sources.len() {
        let source = &sources[(index + step) % sources.len()];
        if source.dead.load(Ordering::Relaxed) {
            continue;
        }
        match source.peer.get_chunk(&chunk.id).await {
            Ok(Some(sealed)) => match open_chunk(chunk, &sealed) {
                Ok(plain) => {
                    let mut shares = shares.lock().expect("shares lock");
                    let entry = shares.entry(source.device.clone()).or_default();
                    entry.0 += 1;
                    entry.1 += sealed.len() as u64;
                    return Ok(plain);
                }
                // The bytes match the chunk's address but do not decrypt: this peer is not
                // to be trusted with this file. Try another.
                Err(_) => continue,
            },
            Ok(None) => continue,
            Err(NetError::Remote { .. } | NetError::HashMismatch) => continue,
            Err(_) => source.dead.store(true, Ordering::Relaxed),
        }
    }
    Err(ClientError::Invalid(format!(
        "chunk {} of the file is unavailable on every reachable peer",
        index + 1
    )))
}

//! Downloading many chunks from several peers at once, against real peers (QUIC on the loopback
//! interface): who serves what, and what happens when a peer is slow, lies, lacks a chunk or
//! goes away.
//!
//! These are the guarantees that reads rely on, for the node (web interface, accounts, `pull`)
//! as well as for the thin clients: the split follows the speeds, a bad peer costs one retry and
//! not the download, and a chunk that nobody can give ends as such instead of hanging.

mod common;

use std::{sync::Arc, time::Duration};

use amana_identity::DeviceId;
use amana_net::{Fetched, Network, Outcome, PartialChunk, Peer, Swarm, Verify};
use amana_storage::{ChunkId, ChunkStore};
use common::{blob, FakeNode};
use tokio::time::{timeout, Instant};

const WAIT: Duration = Duration::from_secs(60);

struct Server {
    node: Arc<FakeNode>,
    net: Network,
}

struct Bench {
    reader: Network,
    servers: Vec<Server>,
    peers: Vec<Peer>,
}

/// `n` servers in the reader's community, and the reader connected to each of them.
async fn bench(n: usize) -> Bench {
    let reader_node = FakeNode::new();
    let nodes: Vec<Arc<FakeNode>> = (0..n).map(|_| FakeNode::new()).collect();
    reader_node.found_family(&nodes.iter().collect::<Vec<_>>());
    let reader = reader_node.start().await;
    let mut servers = Vec::new();
    let mut peers = Vec::new();
    for node in nodes {
        let net = node.start().await;
        peers.push(reader.connect(net.addr()).await.expect("connection"));
        servers.push(Server { node, net });
    }
    Bench {
        reader,
        servers,
        peers,
    }
}

impl Bench {
    async fn shutdown(self) {
        self.reader.shutdown().await;
        for server in self.servers {
            server.net.shutdown().await;
        }
    }

    fn device(&self, server: usize) -> DeviceId {
        self.servers[server].node.device_id()
    }
}

/// `count` chunks of `size` bytes: their ids and their bytes.
fn chunks(count: usize, size: usize, seed: u64) -> (Vec<ChunkId>, Vec<Vec<u8>>) {
    let bytes: Vec<Vec<u8>> = (0..count)
        .map(|i| blob(size, seed + i as u64 * 2))
        .collect();
    (bytes.iter().map(|b| ChunkId::of(b)).collect(), bytes)
}

fn give(server: &Server, bytes: &[Vec<u8>], which: impl Fn(usize) -> bool) {
    for (i, b) in bytes.iter().enumerate() {
        if which(i) {
            server.node.chunks.put_bytes(b).unwrap();
        }
    }
}

fn start(
    peers: &[Peer],
    ids: &[ChunkId],
    per_peer: usize,
    verify: Verify<Vec<u8>>,
) -> Swarm<Vec<u8>> {
    Swarm::start(
        peers.to_vec(),
        ids.iter().map(|id| PartialChunk::new(*id)).collect(),
        per_peer,
        verify,
    )
}

/// Accepts the bytes the chunk is expected to have.
fn expecting(bytes: &[Vec<u8>]) -> Verify<Vec<u8>> {
    let expected = bytes.to_vec();
    Box::new(move |i, got| (got == expected[i].as_slice()).then(|| got.to_vec()))
}

/// Everything that ends, by chunk.
async fn all(swarm: &mut Swarm<Vec<u8>>, count: usize) -> Vec<Fetched<Vec<u8>>> {
    let mut out = Vec::new();
    timeout(WAIT, async {
        while let Some(fetched) = swarm.next().await {
            out.push(fetched);
        }
    })
    .await
    .expect("every chunk must end, one way or another");
    assert_eq!(out.len(), count, "one result per chunk");
    out.sort_by_key(|f| f.index);
    out
}

fn served_by(results: &[Fetched<Vec<u8>>], device: DeviceId) -> usize {
    results
        .iter()
        .filter(|f| matches!(&f.outcome, Outcome::Done { from, .. } if *from == device))
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_chunk_comes_from_a_peer_that_has_it_and_a_chunk_nobody_has_ends_as_missing() {
    let b = bench(3).await;
    let (ids, bytes) = chunks(10, 64 * 1024, 1);
    // Chunk i is held by one server only; the last one by none.
    for (s, server) in b.servers.iter().enumerate() {
        give(server, &bytes[..9], |i| i % 3 == s);
    }
    let mut swarm = start(&b.peers, &ids, 2, expecting(&bytes));
    swarm.allow(ids.len());
    let results = all(&mut swarm, ids.len()).await;

    for (i, fetched) in results.iter().enumerate().take(9) {
        match &fetched.outcome {
            Outcome::Done {
                value,
                sealed_len,
                from,
            } => {
                assert_eq!(value, &bytes[i]);
                assert_eq!(*sealed_len, bytes[i].len() as u64);
                assert_eq!(
                    *from,
                    b.device(i % 3),
                    "chunk {i} came from a peer without it"
                );
            }
            other => panic!("chunk {i}: {other:?}"),
        }
    }
    assert!(
        matches!(results[9].outcome, Outcome::Missing),
        "{:?}",
        results[9]
    );
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_peer_serves_less_than_a_fast_one() {
    let b = bench(2).await;
    let (ids, bytes) = chunks(24, 128 * 1024, 3);
    for server in &b.servers {
        give(server, &bytes, |_| true);
    }
    // The first server needs 150 ms for each piece it sends.
    b.servers[0]
        .node
        .stall_ms
        .store(150, std::sync::atomic::Ordering::SeqCst);
    let mut swarm = start(&b.peers, &ids, 2, expecting(&bytes));
    swarm.allow(ids.len());
    let results = all(&mut swarm, ids.len()).await;

    let (slow, fast) = (
        served_by(&results, b.device(0)),
        served_by(&results, b.device(1)),
    );
    assert_eq!(slow + fast, ids.len(), "{results:?}");
    // A blind rotation would give 12 each; here the slow one only gets what it took at the start.
    assert!(slow <= 4 && fast >= 20, "slow {slow}, fast {fast}");
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_lies_is_set_aside_and_the_chunk_comes_from_another() {
    let b = bench(2).await;
    let (ids, bytes) = chunks(12, 64 * 1024, 5);
    for server in &b.servers {
        give(server, &bytes, |_| true);
    }
    b.servers[0]
        .node
        .corrupt_chunks
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut swarm = start(&b.peers, &ids, 2, expecting(&bytes));
    swarm.allow(ids.len());
    let results = all(&mut swarm, ids.len()).await;

    assert_eq!(served_by(&results, b.device(1)), ids.len(), "{results:?}");
    for (fetched, expected) in results.iter().zip(&bytes) {
        let Outcome::Done { value, .. } = &fetched.outcome else {
            panic!("{fetched:?}");
        };
        assert_eq!(value, expected);
    }
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bytes_the_verifier_refuses_are_not_taken_and_the_other_chunks_are_not_affected() {
    let b = bench(2).await;
    let (ids, bytes) = chunks(6, 64 * 1024, 7);
    for server in &b.servers {
        give(server, &bytes, |_| true);
    }
    // Chunk 2 does not decrypt, whoever sends it.
    let expected = bytes.clone();
    let verify: Verify<Vec<u8>> =
        Box::new(move |i, got| (i != 2 && got == expected[i].as_slice()).then(|| got.to_vec()));
    let mut swarm = start(&b.peers, &ids, 2, verify);
    swarm.allow(ids.len());
    let results = all(&mut swarm, ids.len()).await;

    for (i, fetched) in results.iter().enumerate() {
        if i == 2 {
            assert!(matches!(fetched.outcome, Outcome::Missing), "{fetched:?}");
        } else {
            assert!(
                matches!(fetched.outcome, Outcome::Done { .. }),
                "{fetched:?}"
            );
        }
    }
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_goes_away_hands_its_chunks_over() {
    let mut b = bench(2).await;
    let (ids, bytes) = chunks(16, 64 * 1024, 9);
    for server in &b.servers {
        give(server, &bytes, |_| true);
    }
    // The first server is gone before anything is asked.
    let gone = b.servers.remove(0);
    gone.net.shutdown().await;
    let mut swarm = start(&b.peers, &ids, 2, expecting(&bytes));
    swarm.allow(ids.len());
    let results = all(&mut swarm, ids.len()).await;

    assert_eq!(
        served_by(&results, b.servers[0].node.device_id()),
        ids.len()
    );
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn when_every_peer_is_gone_the_chunks_end_as_interrupted_not_missing() {
    let mut b = bench(1).await;
    let (ids, bytes) = chunks(4, 64 * 1024, 11);
    give(&b.servers[0], &bytes, |_| true);
    b.servers.remove(0).net.shutdown().await;
    let mut swarm = start(&b.peers, &ids, 2, expecting(&bytes));
    swarm.allow(ids.len());
    let results = all(&mut swarm, ids.len()).await;

    // Asking again later may work: the caller can tell it apart from "nobody has it".
    for fetched in &results {
        assert!(
            matches!(fetched.outcome, Outcome::Interrupted(_)),
            "{fetched:?}"
        );
    }
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_any_peer_every_chunk_ends_at_once() {
    let (ids, bytes) = chunks(3, 1024, 13);
    let mut swarm = start(&[], &ids, 2, expecting(&bytes));
    swarm.allow(ids.len());
    let results = all(&mut swarm, ids.len()).await;
    assert!(results
        .iter()
        .all(|f| matches!(f.outcome, Outcome::Missing)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chunk_stuck_on_a_stalled_peer_is_taken_over_by_an_idle_one() {
    let b = bench(2).await;
    let (ids, bytes) = chunks(1, 64 * 1024, 15);
    for server in &b.servers {
        give(server, &bytes, |_| true);
    }
    // One chunk, two peers: whoever takes it, it must not wait for the one that needs 4 s.
    b.servers[0]
        .node
        .stall_ms
        .store(4000, std::sync::atomic::Ordering::SeqCst);
    let started = Instant::now();
    let mut swarm = start(&b.peers, &ids, 1, expecting(&bytes));
    swarm.allow(ids.len());
    let results = all(&mut swarm, ids.len()).await;

    assert!(
        started.elapsed() < Duration::from_millis(3000),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(served_by(&results, b.device(1)), 1, "{results:?}");
    drop(swarm);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_started_beyond_what_the_consumer_allows() {
    let b = bench(1).await;
    let (ids, bytes) = chunks(6, 64 * 1024, 17);
    give(&b.servers[0], &bytes, |_| true);
    let mut swarm = start(&b.peers, &ids, 4, expecting(&bytes));

    // Not allowed yet: nothing happens.
    assert!(timeout(Duration::from_millis(400), swarm.next())
        .await
        .is_err());
    assert!(b.servers[0].node.range_log.lock().unwrap().is_empty());

    // One chunk allowed: one chunk arrives, and nothing else is asked for.
    swarm.allow(1);
    let first = timeout(WAIT, swarm.next()).await.unwrap().unwrap();
    assert_eq!(first.index, 0);
    assert!(timeout(Duration::from_millis(400), swarm.next())
        .await
        .is_err());
    assert_eq!(b.servers[0].node.range_log.lock().unwrap().len(), 1);

    // The rest follows when it is allowed.
    swarm.allow(ids.len());
    let mut rest = Vec::new();
    for _ in 1..ids.len() {
        rest.push(timeout(WAIT, swarm.next()).await.unwrap().unwrap().index);
    }
    rest.sort_unstable();
    assert_eq!(rest, [1, 2, 3, 4, 5]);
    assert!(
        swarm.next().await.is_none(),
        "one result per chunk, then the end"
    );
    b.shutdown().await;
}

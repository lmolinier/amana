//! Mesures de performance (ignorées par défaut): `cargo test --release -p amana-node --test perf
//! -- --ignored --nocapture`.

mod support;

use std::time::{Duration, Instant};

use amana_node::{
    schedule::{BandwidthPolicy, RateSpec},
    KdfParams, Node,
};
use amana_storage::ChunkStore;
use amana_store_fs::FsChunkStore;
use support::*;

fn fresh_node() -> (tempfile::TempDir, Node) {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    node.limits_set(BandwidthPolicy {
        disk: Some(RateSpec::Unlimited),
        ..BandwidthPolicy::default()
    })
    .unwrap();
    (dir, node)
}

fn put_many(dir: &std::path::Path, n: u64) {
    let store = FsChunkStore::open(dir.join("chunks")).unwrap();
    for i in 0..n {
        store.put_bytes(&random(1_500, 2 * i + 2)).unwrap();
    }
}

#[test]
#[ignore]
fn scrub_cost_per_chunk_must_not_grow_with_the_store() {
    for n in [1_000u64, 4_000, 8_000] {
        let (dir, node) = fresh_node();
        put_many(dir.path(), n);
        let t = Instant::now();
        let s = node.scrub_now().unwrap();
        let took = t.elapsed();
        println!(
            "scrub de {} chunks: {:.2} s ({:.0} µs/chunk)",
            s.checked,
            took.as_secs_f64(),
            took.as_micros() as f64 / s.checked as f64
        );
    }
}

#[test]
#[ignore]
fn file_throughput() {
    let (_dir, node) = fresh_node();
    node.create_space("docs").unwrap();
    let data = random(64 << 20, 6);
    let t = Instant::now();
    node.add_file("docs", "gros.bin", data.as_slice()).unwrap();
    let add = t.elapsed();
    let t = Instant::now();
    let back = read(&node, "docs", "gros.bin").unwrap();
    let get = t.elapsed();
    assert_eq!(back.len(), data.len());
    println!(
        "64 Mio: écriture {:.2} s ({:.0} Mio/s), lecture {:.2} s ({:.0} Mio/s)",
        add.as_secs_f64(),
        64.0 / add.as_secs_f64(),
        get.as_secs_f64(),
        64.0 / get.as_secs_f64()
    );
}

#[test]
#[ignore]
fn store_operations_at_scale() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let n = 5_000u64;
    let ids: Vec<_> = (0..n)
        .map(|i| store.put_bytes(&random(1_500, 2 * i + 2)).unwrap())
        .collect();
    let t = Instant::now();
    let scan = store.scan().unwrap();
    println!("scan de {} chunks isolés: {:?}", scan.len(), t.elapsed());
    let t = Instant::now();
    let (mut after, mut pages) = (None, 0);
    loop {
        let (page, more) = store.ids_after(after.as_ref(), 500).unwrap();
        after = page.last().copied();
        pages += 1;
        if !more {
            break;
        }
    }
    println!(
        "{pages} pages de 500 ids (liste des chunks hébergés): {:?}",
        t.elapsed()
    );
    let t = Instant::now();
    for id in ids.iter().take(2_000) {
        store.get(id).unwrap();
    }
    println!("2000 lectures isolées: {:?}", t.elapsed());
    store
        .pack(
            &amana_store_fs::PackOptions {
                min_age: Duration::ZERO,
                ..Default::default()
            },
            |_| true,
        )
        .unwrap();
    let t = Instant::now();
    let scan = store.scan().unwrap();
    println!("scan de {} chunks en pack: {:?}", scan.len(), t.elapsed());
    let t = Instant::now();
    for id in ids.iter().take(2_000) {
        store.get(id).unwrap();
    }
    println!("2000 lectures en pack: {:?}", t.elapsed());
    let t = Instant::now();
    for id in ids.iter().take(2_000) {
        store.has(id).unwrap();
    }
    println!("2000 `has` en pack: {:?}", t.elapsed());
}

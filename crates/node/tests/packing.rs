//! Regroupement des petits chunks en packs, vu du nœud.

mod support;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use support::*;

use amana_node::{
    schedule::{BandwidthPolicy, RateSpec},
    GcOptions, KdfParams, Node, RetentionPolicy,
};
use amana_storage::ChunkStore;
use amana_store_fs::FsChunkStore;
use tokio::runtime::Runtime;

fn pack_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir.join("packs"))
        .map(|d| {
            d.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "pack"))
                .collect()
        })
        .unwrap_or_default()
}

const FILES: u64 = 70;

/// Alice, un espace avec beaucoup de petits fichiers; chez Bob si `with_host`.
fn world(rt: &Runtime, with_host: bool) -> (Member, Option<Member>) {
    let alice = Member::new(rt);
    let bob = with_host.then(|| Member::new(rt));
    if let Some(bob) = &bob {
        alice.node.found_community("Famille").unwrap();
        admit(&alice, bob);
        alice
            .node
            .peer_add(&bob.node.net_info().unwrap().ticket)
            .unwrap();
        alice.node.set_replication_factor(1);
    }
    alice.node.create_space("docs").unwrap();
    for i in 0..FILES {
        alice
            .node
            .add_file(
                "docs",
                &format!("n{i}.txt"),
                random(4_000, 2 * i + 2).as_slice(),
            )
            .unwrap();
    }
    if bob.is_some() {
        alice.node.sync_now().unwrap();
    }
    (alice, bob)
}

fn check_all_readable(node: &Node) {
    for i in 0..FILES {
        assert_eq!(
            read(node, "docs", &format!("n{i}.txt")).unwrap(),
            random(4_000, 2 * i + 2),
            "n{i}"
        );
    }
}

#[test]
fn small_chunks_are_packed_and_everything_keeps_working() {
    let rt = Runtime::new().unwrap();
    let (alice, _) = world(&rt, false);
    let dir = alice.node.dir().join("chunks");
    let before = local_files(&dir).len();
    assert!(before >= FILES as usize);

    // Trop récents: rien n'est regroupé.
    let r = alice.node.pack_now(false).unwrap();
    assert_eq!(r.done.chunks_packed, 0, "{r:?}");

    age_chunks(&dir);
    let stats_before = alice.node.pack_now(true).unwrap().local;
    let r = alice.node.pack_now(false).unwrap();
    assert!(r.done.chunks_packed >= FILES as usize, "{r:?}");
    assert!(r.done.packs_written >= 1);
    assert!(
        local_files(&dir).len() < before / 4,
        "{} → {}",
        before,
        local_files(&dir).len()
    );
    assert!(!pack_files(&dir).is_empty());
    // Mêmes octets de chunks avant et après.
    let (b, a) = (stats_before, r.local);
    assert_eq!(
        b.loose_bytes + b.packed_bytes,
        a.loose_bytes + a.packed_bytes
    );
    assert!(a.packed_chunks >= FILES as usize);

    check_all_readable(&alice.node);
    let s = alice.node.scrub_now().unwrap();
    assert_eq!((s.corrupt, s.missing_reachable), (0, 0), "{s:?}");
    assert!(
        s.checked as usize >= before,
        "la vérification relit aussi les packs"
    );

    // Écrire après le regroupement marche, et un nouveau chunk reste isolé.
    alice
        .node
        .add_file("docs", "neuf.txt", random(3_000, 7).as_slice())
        .unwrap();
    assert_eq!(
        read(&alice.node, "docs", "neuf.txt").unwrap(),
        random(3_000, 7)
    );
}

#[test]
fn a_node_reopens_with_its_packs() {
    let dir = tempfile::tempdir().unwrap();
    {
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        node.create_space("docs").unwrap();
        for i in 0..FILES {
            node.add_file(
                "docs",
                &format!("n{i}.txt"),
                random(4_000, 2 * i + 2).as_slice(),
            )
            .unwrap();
        }
        age_chunks(&dir.path().join("chunks"));
        assert!(node.pack_now(false).unwrap().done.chunks_packed > 0);
    }
    let node = Node::open(dir.path(), PASS).unwrap();
    check_all_readable(&node);
    assert!(node.pack_now(true).unwrap().local.packed_chunks > 0);
}

#[test]
fn a_corrupted_packed_chunk_is_found_by_the_scrub_and_restored_from_a_host() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, true);
    let dir = alice.node.dir().join("chunks");
    age_chunks(&dir);
    alice.node.pack_now(false).unwrap();
    let pack = pack_files(&dir).remove(0);

    // Retourne un bit au milieu des octets d'un chunk (position lue dans l'index).
    let idx = fs::read(pack.with_extension("idx")).unwrap();
    let entry = &idx[12 + 44 * 5..12 + 44 * 6];
    let offset = u64::from_le_bytes(entry[32..40].try_into().unwrap());
    let len = u32::from_le_bytes(entry[40..44].try_into().unwrap());
    let mut raw = fs::read(&pack).unwrap();
    raw[(offset + len as u64 / 2) as usize] ^= 0x20;
    fs::write(&pack, raw).unwrap();

    let s = alice.node.scrub_now().unwrap();
    assert_eq!(s.corrupt, 1, "{s:?}");
    assert_eq!(s.repaired, 1, "{s:?}");
    assert!(s.unrepaired.is_empty(), "{s:?}");
    check_all_readable(&alice.node);
    let again = alice.node.scrub_now().unwrap();
    assert_eq!(again.corrupt, 0, "{again:?}");
}

#[test]
fn hosted_chunks_are_packed_audited_and_dropped_like_any_other() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = world(&rt, true);
    let bob = bob.unwrap();
    let hosted: Vec<PathBuf> = fs::read_dir(bob.node.dir().join("hosted"))
        .unwrap()
        .flatten()
        .map(|e| e.path().join("chunks"))
        .collect();
    for h in &hosted {
        age_chunks(h);
    }
    let used_before: u64 = bob.node.hosting_info().owners.iter().map(|o| o.used).sum();
    let r = bob.node.pack_now(false).unwrap();
    assert!(r.done.chunks_packed >= FILES as usize, "{r:?}");
    assert!(r.hosted.packed_chunks >= FILES as usize);
    let used_after: u64 = bob.node.hosting_info().owners.iter().map(|o| o.used).sum();
    assert_eq!(used_before, used_after, "le quota ne change pas");

    // Le propriétaire audite: les preuves se calculent depuis les packs.
    let audit = alice.node.audit_now(10_000).unwrap();
    assert!(audit.hosts[0].healthy(), "{audit:?}");
    assert_eq!(audit.hosts[0].missing + audit.hosts[0].corrupt, 0);
    assert!(audit.hosts[0].ok >= FILES as usize);

    // Et la rétention + `gc --hosted` libèrent aussi ce qui est en pack chez l'hébergeur.
    for i in 0..5u64 {
        alice
            .node
            .add_file("docs", "n0.txt", random(4_000, 500 + 2 * i).as_slice())
            .unwrap();
    }
    alice.node.sync_now().unwrap();
    alice
        .node
        .retention_set(RetentionPolicy {
            keep_versions: Some(1),
            ..Default::default()
        })
        .unwrap();
    let g = alice
        .node
        .gc_now(GcOptions {
            grace: Duration::ZERO,
            hosted: true,
            ..GcOptions::default()
        })
        .unwrap();
    assert!(g.hosts[0].dropped > 0, "{g:?}");
    let audit = alice.node.audit_now(10_000).unwrap();
    assert!(audit.hosts[0].healthy(), "{audit:?}");
    // Le compactage rend la place des morts.
    let before = bob.node.pack_now(true).unwrap().hosted;
    assert!(before.dead_bytes > 0, "{before:?}");
}

#[test]
fn gc_deletes_packed_orphans_and_compaction_returns_the_space() {
    let rt = Runtime::new().unwrap();
    let (alice, _) = world(&rt, false);
    let dir = alice.node.dir().join("chunks");
    // 200 orphelins minuscules, déposés à côté puis regroupés avec le reste.
    let side = FsChunkStore::open(&dir).unwrap();
    let junk: Vec<_> = (0..200u64)
        .map(|i| side.put_bytes(&random(3_000, 1000 + 2 * i)).unwrap())
        .collect();
    drop(side);
    age_chunks(&dir);
    alice.node.pack_now(false).unwrap();
    assert!(!pack_files(&dir).is_empty());
    let size_before: u64 = pack_files(&dir)
        .iter()
        .map(|p| fs::metadata(p).unwrap().len())
        .sum();

    let g = alice
        .node
        .gc_now(GcOptions {
            grace: Duration::ZERO,
            ..GcOptions::default()
        })
        .unwrap();
    assert_eq!(g.local_orphans, 200, "{g:?}");
    let s = alice.node.pack_now(true).unwrap().local;
    assert!(s.dead_bytes >= 200 * 3_000, "{s:?}");

    let r = alice.node.pack_now(false).unwrap();
    assert!(
        r.done.packs_compacted >= 1 && r.done.reclaimed_bytes >= 200 * 3_000 / 2,
        "{r:?}"
    );
    let size_after: u64 = pack_files(&dir)
        .iter()
        .map(|p| fs::metadata(p).unwrap().len())
        .sum();
    assert!(size_after < size_before, "{size_before} → {size_after}");
    assert_eq!(r.local.dead_bytes, 0);
    check_all_readable(&alice.node);
    let check = FsChunkStore::open(&dir).unwrap();
    assert!(junk.iter().all(|id| !check.has(id).unwrap()));
}

#[test]
fn packing_respects_the_disk_budget_and_stops_cleanly_when_paused() {
    let rt = Runtime::new().unwrap();
    let (alice, _) = world(&rt, false);
    let dir = alice.node.dir().join("chunks");
    age_chunks(&dir);
    alice
        .node
        .limits_set(BandwidthPolicy {
            disk: Some(RateSpec::Paused),
            ..BandwidthPolicy::default()
        })
        .unwrap();
    let r = alice.node.pack_now(false).unwrap();
    assert_eq!(r.done.chunks_packed, 0, "en pause: rien ne bouge");
    check_all_readable(&alice.node);

    alice.node.limits_set(BandwidthPolicy::default()).unwrap();
    let r = alice.node.pack_now(false).unwrap();
    assert!(r.done.chunks_packed > 0);
    check_all_readable(&alice.node);
}

#[test]
fn the_background_pass_packs_on_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = Arc::new(node);
    node.create_space("docs").unwrap();
    for i in 0..FILES {
        node.add_file(
            "docs",
            &format!("n{i}.txt"),
            random(4_000, 2 * i + 2).as_slice(),
        )
        .unwrap();
    }
    age_chunks(&dir.path().join("chunks"));
    node.start_maintenance(amana_node::MaintenanceOptions {
        scrub_interval: Duration::from_secs(3600),
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let done = node.maintenance_status().scrub.last_completed.is_some();
        if done && node.pack_now(true).unwrap().local.packed_chunks > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "aucun regroupement automatique");
        std::thread::sleep(Duration::from_millis(100));
    }
    node.stop_maintenance();
    check_all_readable(&node);
}

fn local_files(dir: &Path) -> Vec<PathBuf> {
    files_under(dir, true)
}

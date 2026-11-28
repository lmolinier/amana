//! Rétention des versions et plafond du cache de lecture.

mod support;

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use support::*;

use amana_node::{GcOptions, KdfParams, Node, RetentionPolicy};
use tokio::runtime::Runtime;

const VERSIONS: u64 = 8;

/// Alice réécrit 8 fois le même fichier: 8 versions, chacune avec ses propres chunks.
fn rewrite_world(rt: &Runtime, with_host: bool) -> (Member, Option<Member>, Vec<u8>) {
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
    let mut last = Vec::new();
    for v in 0..VERSIONS {
        last = random(300_000, 2 * v + 2);
        alice
            .node
            .add_file("docs", "doc.bin", last.as_slice())
            .unwrap();
    }
    (alice, bob, last)
}

fn now_gc() -> GcOptions {
    GcOptions {
        grace: Duration::ZERO,
        ..GcOptions::default()
    }
}

#[test]
fn without_a_policy_nothing_is_ever_reclaimed() {
    let rt = Runtime::new().unwrap();
    let (alice, _, _) = rewrite_world(&rt, false);
    let before = local_chunks(&alice.node).len();
    let r = alice.node.gc_now(now_gc()).unwrap();
    assert_eq!(r.local_orphans, 0, "{r:?}");
    assert_eq!(local_chunks(&alice.node).len(), before);
    let info = alice.node.retention_info().unwrap();
    assert_eq!((info.spaces[0].versions, info.spaces[0].retained), (8, 8));
}

#[test]
fn keeping_the_last_versions_frees_the_data_of_older_ones() {
    let rt = Runtime::new().unwrap();
    let (alice, _, last) = rewrite_world(&rt, false);
    let before = local_chunks(&alice.node).len();
    let history_before = alice.node.history("docs").unwrap().len();

    let info = alice
        .node
        .retention_set(RetentionPolicy {
            keep_versions: Some(2),
            ..Default::default()
        })
        .unwrap();
    assert_eq!((info.spaces[0].versions, info.spaces[0].retained), (8, 2));

    // Simulation d'abord: on voit ce qui partirait.
    let dry = alice
        .node
        .gc_now(GcOptions {
            dry_run: true,
            ..now_gc()
        })
        .unwrap();
    assert!(
        dry.local_orphans > 0 && dry.local_bytes >= 5 * 300_000,
        "{dry:?}"
    );
    assert_eq!(local_chunks(&alice.node).len(), before);

    let r = alice.node.gc_now(now_gc()).unwrap();
    assert_eq!(r.local_orphans, dry.local_orphans);
    let after = local_chunks(&alice.node).len();
    assert!(after < before / 2, "{before} → {after}");

    // La dernière version est intacte; l'historique (dates, signatures) aussi.
    assert_eq!(read(&alice.node, "docs", "doc.bin").unwrap(), last);
    assert_eq!(alice.node.history("docs").unwrap().len(), history_before);

    // La vérification ne s'inquiète pas de ce qui a été libéré volontairement.
    let s = alice.node.scrub_now().unwrap();
    assert_eq!((s.corrupt, s.missing_reachable), (0, 0), "{s:?}");
    assert!(s.unrepaired.is_empty(), "{s:?}");

    // Et on peut continuer à écrire.
    let newer = random(300_000, 999);
    alice
        .node
        .add_file("docs", "doc.bin", newer.as_slice())
        .unwrap();
    assert_eq!(read(&alice.node, "docs", "doc.bin").unwrap(), newer);
}

#[test]
fn age_and_count_are_a_union_and_everything_here_is_recent() {
    let rt = Runtime::new().unwrap();
    let (alice, _, _) = rewrite_world(&rt, false);
    let before = local_chunks(&alice.node).len();
    alice
        .node
        .retention_set(RetentionPolicy {
            keep_versions: Some(1),
            keep_days: Some(1),
            ..Default::default()
        })
        .unwrap();
    let info = alice.node.retention_info().unwrap();
    assert_eq!(info.spaces[0].retained, 8, "toutes ont moins d'un jour");
    let r = alice.node.gc_now(now_gc()).unwrap();
    assert_eq!(r.local_orphans, 0);
    assert_eq!(local_chunks(&alice.node).len(), before);
}

#[test]
fn replication_and_audit_follow_the_policy_and_hosts_can_forget_the_old_data() {
    let rt = Runtime::new().unwrap();
    let (alice, bob, last) = rewrite_world(&rt, true);
    let bob = bob.unwrap();
    alice.node.sync_now().unwrap();
    let hosted_all = hosted_chunks(&bob.node).len();

    alice
        .node
        .retention_set(RetentionPolicy {
            keep_versions: Some(2),
            ..Default::default()
        })
        .unwrap();
    alice
        .node
        .gc_now(GcOptions {
            hosted: true,
            ..now_gc()
        })
        .unwrap();
    let hosted_kept = hosted_chunks(&bob.node).len();
    assert!(hosted_kept < hosted_all / 2, "{hosted_all} → {hosted_kept}");

    // L'audit ne réclame pas ce qui a été libéré, et tout ce qui est gardé est présent.
    let audit = alice.node.audit_now(10_000).unwrap();
    assert_eq!(
        audit.hosts[0].missing + audit.hosts[0].corrupt,
        0,
        "{audit:?}"
    );
    assert!(audit.hosts[0].healthy());

    // Une nouvelle écriture se réplique normalement, sans renvoyer l'ancien contenu.
    let newer = random(300_000, 777);
    alice
        .node
        .add_file("docs", "doc.bin", newer.as_slice())
        .unwrap();
    let report = alice.node.sync_now().unwrap();
    assert!(
        report.replications.iter().all(|r| r.error.is_none()),
        "{report:?}"
    );
    let grew = hosted_chunks(&bob.node).len() - hosted_kept;
    assert!(
        grew <= 8,
        "seule la nouvelle version est envoyée ({grew} chunks)"
    );
    let _ = last;
}

#[test]
fn the_read_cache_is_capped_by_evicting_the_oldest_chunks_and_stays_correct() {
    let rt = Runtime::new().unwrap();
    let alice = Member::new(&rt);
    let bob = Member::new(&rt);
    alice.node.found_community("Famille").unwrap();
    admit(&alice, &bob);
    alice.node.create_space("docs").unwrap();
    let files: Vec<Vec<u8>> = (0..8u64).map(|i| random(400_000, 2 * i + 2)).collect();
    for (i, f) in files.iter().enumerate() {
        alice
            .node
            .add_file("docs", &format!("f{i}.bin"), f.as_slice())
            .unwrap();
    }
    let grant = alice
        .node
        .share_space(
            "docs",
            &bob.node.identity_info().unwrap().member_token,
            false,
        )
        .unwrap();
    bob.node.accept_grant(&grant.token, Some("docs")).unwrap();
    bob.node
        .peer_add(&alice.node.net_info().unwrap().ticket)
        .unwrap();
    for (i, f) in files.iter().enumerate() {
        assert_eq!(&read(&bob.node, "docs", &format!("f{i}.bin")).unwrap(), f);
    }
    let size_of = |n: &Node| -> u64 {
        local_chunks(n)
            .iter()
            .map(|p| fs::metadata(p).unwrap().len())
            .sum()
    };
    let full = size_of(&bob.node);
    assert!(full >= 3_000_000);

    // Pas de plafond: rien ne bouge.
    let r = bob.node.gc_now(now_gc()).unwrap();
    assert_eq!(r.cache_evicted, 0);

    let cap = 1_000_000u64;
    bob.node
        .retention_set(RetentionPolicy {
            cache_max_bytes: Some(cap),
            ..Default::default()
        })
        .unwrap();
    let dry = bob
        .node
        .gc_now(GcOptions {
            dry_run: true,
            ..now_gc()
        })
        .unwrap();
    assert!(
        dry.cache_evicted > 0 && dry.cache_bytes >= 3_000_000,
        "{dry:?}"
    );
    assert_eq!(size_of(&bob.node), full, "simulation: rien d'évincé");

    let r = bob.node.gc_now(now_gc()).unwrap();
    assert_eq!(r.cache_evicted, dry.cache_evicted);
    let after = size_of(&bob.node);
    assert!(after <= cap, "cache {after} > plafond {cap}");
    assert!(after > 0, "on n'a pas tout évincé");

    // Tout reste lisible: ce qui a été évincé se récupère chez Alice.
    for (i, f) in files.iter().enumerate() {
        assert_eq!(&read(&bob.node, "docs", &format!("f{i}.bin")).unwrap(), f);
    }
}

#[test]
fn the_cache_evicts_the_least_recently_used_not_the_oldest() {
    let rt = Runtime::new().unwrap();
    let alice = Member::new(&rt);
    let bob = Member::new(&rt);
    alice.node.found_community("Famille").unwrap();
    admit(&alice, &bob);
    alice.node.create_space("docs").unwrap();
    let files: Vec<Vec<u8>> = (0..8u64).map(|i| random(400_000, 2 * i + 2)).collect();
    for (i, f) in files.iter().enumerate() {
        alice
            .node
            .add_file("docs", &format!("f{i}.bin"), f.as_slice())
            .unwrap();
    }
    let grant = alice
        .node
        .share_space(
            "docs",
            &bob.node.identity_info().unwrap().member_token,
            false,
        )
        .unwrap();
    bob.node.accept_grant(&grant.token, Some("docs")).unwrap();
    bob.node
        .peer_add(&alice.node.net_info().unwrap().ticket)
        .unwrap();
    bob.node.set_use_granularity(Duration::ZERO);

    // Lecture dans l'ordre f0 … f7; on retient les chunks arrivés avec f0.
    let mut first_file_chunks = Vec::new();
    for (i, f) in files.iter().enumerate() {
        assert_eq!(&read(&bob.node, "docs", &format!("f{i}.bin")).unwrap(), f);
        if i == 0 {
            first_file_chunks = local_chunks(&bob.node);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    // f0 est le plus ancien… mais on le relit: il devient le plus récemment utilisé.
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(&read(&bob.node, "docs", "f0.bin").unwrap(), &files[0]);
    std::thread::sleep(Duration::from_millis(30));

    bob.node
        .retention_set(RetentionPolicy {
            cache_max_bytes: Some(1_300_000),
            ..Default::default()
        })
        .unwrap();
    let r = bob.node.gc_now(now_gc()).unwrap();
    assert!(r.cache_evicted > 0, "{r:?}");
    let remaining = local_chunks(&bob.node);
    for kept in &first_file_chunks {
        assert!(
            remaining.contains(kept),
            "f0, relu en dernier, ne devait pas être évincé (FIFO l'aurait fait)"
        );
    }
    // Les fichiers les moins utilisés sont partis; tout reste lisible.
    assert!(remaining.len() < 8 * 2);
    for (i, f) in files.iter().enumerate() {
        assert_eq!(&read(&bob.node, "docs", &format!("f{i}.bin")).unwrap(), f);
    }
}

#[test]
fn the_cap_never_touches_data_from_ones_own_spaces() {
    let rt = Runtime::new().unwrap();
    let (alice, _, last) = rewrite_world(&rt, false);
    alice
        .node
        .retention_set(RetentionPolicy {
            cache_max_bytes: Some(1),
            ..Default::default()
        })
        .unwrap();
    let before = local_chunks(&alice.node).len();
    let r = alice.node.gc_now(now_gc()).unwrap();
    assert_eq!(r.cache_evicted, 0, "{r:?}");
    assert_eq!(local_chunks(&alice.node).len(), before);
    assert_eq!(read(&alice.node, "docs", "doc.bin").unwrap(), last);
}

#[test]
fn the_policy_persists_and_rejects_nonsense() {
    let dir = tempfile::tempdir().unwrap();
    let policy = RetentionPolicy {
        keep_versions: Some(5),
        keep_days: Some(30),
        cache_max_bytes: Some(1 << 30),
    };
    {
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        for bad in [
            RetentionPolicy {
                keep_versions: Some(0),
                ..Default::default()
            },
            RetentionPolicy {
                keep_days: Some(0),
                ..Default::default()
            },
            RetentionPolicy {
                cache_max_bytes: Some(0),
                ..Default::default()
            },
        ] {
            assert!(node.retention_set(bad).is_err());
        }
        assert_eq!(
            node.retention_info().unwrap().policy,
            RetentionPolicy::default()
        );
        node.retention_set(policy.clone()).unwrap();
    }
    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.retention_info().unwrap().policy, policy);
}

#[test]
fn the_background_pass_applies_the_policy_on_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = Arc::new(node);
    node.create_space("docs").unwrap();
    for v in 0..6u64 {
        node.add_file("docs", "doc.bin", random(200_000, 2 * v + 2).as_slice())
            .unwrap();
    }
    node.retention_set(RetentionPolicy {
        keep_versions: Some(1),
        ..Default::default()
    })
    .unwrap();
    // Les chunks ont plus d'une heure (délai de grâce du nettoyage automatique).
    let past = SystemTime::now() - Duration::from_secs(2 * 3600);
    for p in local_chunks(&node) {
        fs::OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(past)
            .unwrap();
    }
    let before = local_chunks(&node).len();
    node.start_maintenance(amana_node::MaintenanceOptions {
        scrub_interval: Duration::from_secs(3600),
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while node.maintenance_status().last_gc.is_none() {
        assert!(Instant::now() < deadline, "aucun nettoyage automatique");
        std::thread::sleep(Duration::from_millis(100));
    }
    node.stop_maintenance();
    let after = local_chunks(&node).len();
    assert!(after < before / 2, "{before} → {after}");
}

#[test]
fn retention_updates_change_only_what_is_asked() {
    use amana_node::Change;
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    assert!(node
        .retention_update(Change::Keep, Change::Keep, Change::Keep)
        .is_err());
    node.retention_update(Change::Set(5), Change::Set(30), Change::Set(1 << 30))
        .unwrap();
    let p = node
        .retention_update(Change::Set(8), Change::Keep, Change::Keep)
        .unwrap()
        .policy;
    assert_eq!(
        (p.keep_versions, p.keep_days, p.cache_max_bytes),
        (Some(8), Some(30), Some(1 << 30))
    );
    let p = node
        .retention_update(Change::Keep, Change::Clear, Change::Keep)
        .unwrap()
        .policy;
    assert_eq!(
        (p.keep_versions, p.keep_days, p.cache_max_bytes),
        (Some(8), None, Some(1 << 30))
    );
    // Une valeur absurde est refusée et ne change rien.
    assert!(node
        .retention_update(Change::Set(0), Change::Keep, Change::Keep)
        .is_err());
    assert_eq!(node.retention_info().unwrap().policy.keep_versions, Some(8));
}

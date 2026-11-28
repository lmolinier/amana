//! Vérification d'intégrité en tâche de fond, nettoyage des orphelins, budget disque.

mod support;

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};
use support::*;

use amana_node::{
    schedule::{BandwidthPolicy, RateSpec},
    GcOptions, KdfParams, Node,
};
use amana_storage::ChunkStore;
use amana_store_fs::FsChunkStore;
use tokio::runtime::Runtime;

/// Alice possède « docs » (10 fichiers), répliqué chez Bob si `replicate`.
fn world(rt: &Runtime, replicate: bool) -> (Member, Member) {
    let alice = Member::new(rt);
    let bob = Member::new(rt);
    alice.node.found_community("Famille").unwrap();
    admit(&alice, &bob);
    alice
        .node
        .peer_add(&bob.node.net_info().unwrap().ticket)
        .unwrap();
    alice.node.set_replication_factor(1);
    alice.node.create_space("docs").unwrap();
    for i in 0..10u64 {
        alice
            .node
            .add_file(
                "docs",
                &format!("f{i}.bin"),
                random(300_000, 2 * i + 2).as_slice(),
            )
            .unwrap();
    }
    if replicate {
        alice.node.sync_now().unwrap();
    }
    (alice, bob)
}

// ----- Vérification --------------------------------------------------------------------

#[test]
fn scrub_finds_a_corrupted_local_chunk_and_gets_it_back_from_a_host() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, true);
    let clean = alice.node.scrub_now().unwrap();
    assert!(clean.checked >= 10 && clean.corrupt == 0, "{clean:?}");
    assert!(clean.unrepaired.is_empty() && !clean.in_progress);
    assert!(clean.last_completed.is_some());

    let files = local_chunks(&alice.node);
    let victim = files[files.len() / 3].clone();
    let before = fs::read(&victim).unwrap();
    flip_a_bit(&victim);

    let s = alice.node.scrub_now().unwrap();
    assert_eq!(s.corrupt, 1, "{s:?}");
    assert_eq!(s.repaired, 1, "{s:?}");
    assert!(s.unrepaired.is_empty(), "{s:?}");
    assert_eq!(
        fs::read(&victim).unwrap(),
        before,
        "chunk rendu à l'identique"
    );
    for i in 0..10 {
        read(&alice.node, "docs", &format!("f{i}.bin")).unwrap();
    }
}

#[test]
fn scrub_reports_what_nobody_can_give_back_and_retries_later() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, false); // aucune copie chez un hébergeur
    let files = local_chunks(&alice.node);
    let victim = files[0].clone();
    flip_a_bit(&victim);
    let s = alice.node.scrub_now().unwrap();
    assert_eq!(s.corrupt, 1);
    assert_eq!(s.repaired, 0);
    assert_eq!(s.unrepaired.len(), 1, "{s:?}");
    assert!(
        !victim.exists(),
        "le chunk altéré est retiré, pas laissé en place"
    );

    // Une copie existe enfin ailleurs? Impossible: tout était local. On le dit tel quel, et la
    // liste reste signalée à chaque passe. Une fois la réplication faite avec le chunk absent, la
    // liste ne se vide pas toute seule.
    let again = alice.node.scrub_now().unwrap();
    assert_eq!(again.unrepaired.len(), 1, "{again:?}");
    assert_eq!(
        alice.node.maintenance_status().scrub.unrepaired,
        again.unrepaired
    );
}

#[test]
fn scrub_notices_a_vanished_local_file_and_restores_it() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, true);
    let files = local_chunks(&alice.node);
    let victim = files[files.len() / 2].clone();
    let before = fs::read(&victim).unwrap();
    fs::remove_file(&victim).unwrap();
    let s = alice.node.scrub_now().unwrap();
    assert_eq!(s.missing_reachable, 1, "{s:?}");
    assert_eq!(s.repaired, 1, "{s:?}");
    assert_eq!(fs::read(&victim).unwrap(), before);
}

#[test]
fn scrub_drops_corrupted_hosted_chunks_and_the_owner_resends_them() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = world(&rt, true);
    let hosted = hosted_chunks(&bob.node);
    let total = hosted.len();
    flip_a_bit(&hosted[total / 2]);

    let s = bob.node.scrub_now().unwrap();
    assert_eq!(s.corrupt, 1, "{s:?}");
    assert_eq!(s.hosted_dropped, 1, "{s:?}");
    assert_eq!(hosted_chunks(&bob.node).len(), total - 1);

    // Le propriétaire s'en aperçoit à l'audit et renvoie le chunk.
    let audit = alice.node.audit_now(10_000).unwrap();
    assert_eq!(audit.hosts[0].repaired, 1, "{audit:?}");
    assert_eq!(hosted_chunks(&bob.node).len(), total);
}

#[test]
fn scrub_state_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        node.create_space("docs").unwrap();
        node.add_file("docs", "a", random(10_000, 2).as_slice())
            .unwrap();
        let s = node.scrub_now().unwrap();
        assert!(s.checked > 0 && s.last_completed.is_some());
    }
    let node = Node::open(dir.path(), PASS).unwrap();
    let s = node.maintenance_status().scrub;
    assert!(s.last_completed.is_some() && s.checked > 0, "{s:?}");
    assert!(!s.in_progress);
}

// ----- Budget disque -------------------------------------------------------------------

#[test]
fn the_disk_budget_bounds_how_fast_the_scrub_reads() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    node.create_space("docs").unwrap();
    for i in 0..6u64 {
        node.add_file(
            "docs",
            &format!("f{i}"),
            random(1_000_000, 2 * i + 2).as_slice(),
        )
        .unwrap();
    }
    let status = node.maintenance_status();
    assert!(
        matches!(status.disk_rate, RateSpec::Limited { .. }),
        "défaut borné"
    );

    // Sans limite: très rapide.
    node.limits_set(BandwidthPolicy {
        disk: Some(RateSpec::Unlimited),
        ..BandwidthPolicy::default()
    })
    .unwrap();
    let t = Instant::now();
    let s = node.scrub_now().unwrap();
    let fast = t.elapsed();
    let bytes = s.bytes;
    assert!(bytes >= 6_000_000, "{bytes}");
    assert!(fast < Duration::from_secs(5), "{fast:?}");

    // 2 Mio/s: les ~6 Mo prennent au moins 2,5 s.
    node.limits_set(BandwidthPolicy {
        disk: Some(RateSpec::Limited {
            bytes_per_sec: 2 * 1024 * 1024,
        }),
        ..BandwidthPolicy::default()
    })
    .unwrap();
    let t = Instant::now();
    let s = node.scrub_now().unwrap();
    let slow = t.elapsed();
    assert_eq!(s.bytes, bytes);
    let expected = bytes as f64 / (2.0 * 1024.0 * 1024.0) - 0.6; // moins la rafale
    assert!(
        slow.as_secs_f64() >= expected,
        "{bytes} octets à 2 Mio/s en {slow:?} (≥ {expected:.1} s attendu)"
    );
    assert!(slow < Duration::from_secs(30), "{slow:?}");
    assert!(node.maintenance_status().disk_bytes >= 2 * bytes);
}

#[test]
fn a_paused_budget_stops_background_work_and_resuming_works() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    node.create_space("docs").unwrap();
    node.add_file("docs", "a", random(50_000, 2).as_slice())
        .unwrap();
    node.limits_set(BandwidthPolicy {
        disk: Some(RateSpec::Paused),
        ..BandwidthPolicy::default()
    })
    .unwrap();
    assert!(node.scrub_now().is_err(), "pas de vérification en pause");
    node.limits_set(BandwidthPolicy::default()).unwrap();
    assert!(node.scrub_now().is_ok());
}

// ----- Nettoyage -----------------------------------------------------------------------

#[test]
fn gc_removes_only_old_unreferenced_chunks() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, true);
    let store = FsChunkStore::open(alice.node.dir().join("chunks")).unwrap();
    let junk: Vec<_> = (0..3u64)
        .map(|i| store.put_bytes(&random(5_000, 100 + 2 * i)).unwrap())
        .collect();
    let referenced_before = local_chunks(&alice.node).len() - 3;

    // Tout est récent: rien n'est supprimé.
    let r = alice.node.gc_now(GcOptions::default()).unwrap();
    assert_eq!((r.local_orphans, r.skipped_recent), (0, 3), "{r:?}");
    assert!(junk.iter().all(|id| store.has(id).unwrap()));

    // Simulation: compte sans supprimer.
    let r = alice
        .node
        .gc_now(GcOptions {
            dry_run: true,
            grace: Duration::ZERO,
            hosted: false,
        })
        .unwrap();
    assert_eq!(r.local_orphans, 3, "{r:?}");
    assert!(r.local_bytes >= 15_000);
    assert!(
        junk.iter().all(|id| store.has(id).unwrap()),
        "rien supprimé"
    );

    // Pour de vrai.
    let r = alice
        .node
        .gc_now(GcOptions {
            grace: Duration::ZERO,
            ..GcOptions::default()
        })
        .unwrap();
    assert_eq!(r.local_orphans, 3);
    assert!(junk.iter().all(|id| !store.has(id).unwrap()));
    assert_eq!(local_chunks(&alice.node).len(), referenced_before);
    for i in 0..10 {
        read(&alice.node, "docs", &format!("f{i}.bin")).unwrap();
    }
    let s = alice.node.scrub_now().unwrap();
    assert_eq!((s.corrupt, s.missing_reachable), (0, 0), "{s:?}");
}

#[test]
fn gc_refuses_to_delete_anything_when_an_owned_space_is_damaged() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, false);
    let store = FsChunkStore::open(alice.node.dir().join("chunks")).unwrap();
    let junk = store.put_bytes(&random(5_000, 300)).unwrap();
    // Un dossier de l'espace disparaît: on ne sait plus ce qui est référencé.
    for f in local_chunks(&alice.node) {
        let id: amana_storage::ChunkId = f.file_name().unwrap().to_str().unwrap().parse().unwrap();
        if id != junk {
            fs::remove_file(f).unwrap();
        }
    }
    let err = alice
        .node
        .gc_now(GcOptions {
            grace: Duration::ZERO,
            ..GcOptions::default()
        })
        .unwrap_err();
    assert!(err.to_string().contains("rien n'a été supprimé"), "{err}");
    assert!(store.has(&junk).unwrap(), "le nettoyage n'a rien touché");
}

#[test]
fn gc_keeps_the_partial_cache_of_a_space_read_on_demand() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = world(&rt, false);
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
    // Bob ne lit qu'un fichier sur dix: son cache est partiel.
    let one = read(&bob.node, "docs", "f3.bin").unwrap();
    assert_eq!(one.len(), 300_000);
    let cached = local_chunks(&bob.node).len();
    let store = FsChunkStore::open(bob.node.dir().join("chunks")).unwrap();
    let junk = store.put_bytes(&random(5_000, 400)).unwrap();

    let r = bob
        .node
        .gc_now(GcOptions {
            grace: Duration::ZERO,
            ..GcOptions::default()
        })
        .expect("un cache partiel n'est pas une erreur");
    assert_eq!(r.local_orphans, 1, "{r:?}");
    assert!(!store.has(&junk).unwrap());
    assert_eq!(local_chunks(&bob.node).len(), cached, "le cache est intact");
    assert_eq!(read(&bob.node, "docs", "f3.bin").unwrap(), one);
}

#[test]
fn gc_can_ask_hosts_to_forget_orphans_but_only_on_request() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = world(&rt, true);
    let alice_id = alice.node.identity_info().unwrap().member_id;
    let host_store =
        FsChunkStore::open(bob.node.dir().join("hosted").join(&alice_id).join("chunks")).unwrap();
    let orphan = host_store.put_bytes(&random(7_000, 500)).unwrap();
    let hosted_total = hosted_chunks(&bob.node).len();

    // Sans `hosted`, les hébergeurs ne sont pas touchés.
    let r = alice
        .node
        .gc_now(GcOptions {
            grace: Duration::ZERO,
            ..GcOptions::default()
        })
        .unwrap();
    assert!(r.hosts.is_empty());
    assert!(host_store.has(&orphan).unwrap());

    // Simulation chez les hébergeurs.
    let r = alice
        .node
        .gc_now(GcOptions {
            dry_run: true,
            grace: Duration::ZERO,
            hosted: true,
        })
        .unwrap();
    assert_eq!(r.hosts.len(), 1);
    assert_eq!((r.hosts[0].orphans, r.hosts[0].dropped), (1, 0), "{r:?}");
    assert!(host_store.has(&orphan).unwrap());

    // Pour de vrai: l'orphelin part, les chunks référencés restent.
    let r = alice
        .node
        .gc_now(GcOptions {
            grace: Duration::ZERO,
            hosted: true,
            ..GcOptions::default()
        })
        .unwrap();
    assert_eq!(r.hosts[0].dropped, 1, "{r:?}");
    assert!(!host_store.has(&orphan).unwrap());
    assert_eq!(hosted_chunks(&bob.node).len(), hosted_total - 1);
    let audit = alice.node.audit_now(10_000).unwrap();
    assert!(audit.hosts[0].healthy());
    assert_eq!(
        audit.hosts[0].missing + audit.hosts[0].corrupt,
        0,
        "{audit:?}"
    );
}

#[test]
fn an_interrupted_scrub_resumes_where_it_stopped_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let total;
    {
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        node.create_space("docs").unwrap();
        for i in 0..30u64 {
            node.add_file(
                "docs",
                &format!("f{i}"),
                random(20_000, 2 * i + 2).as_slice(),
            )
            .unwrap();
        }
        total = local_chunks(&node).len() as u64;
        assert!(total >= 30);
        assert!(!node.scrub_partial(10).unwrap());
        let s = node.maintenance_status().scrub;
        assert!(s.in_progress && s.checked == 10, "{s:?}");
    }
    // Redémarrage au milieu de la passe.
    let node = Node::open(dir.path(), PASS).unwrap();
    let s = node.maintenance_status().scrub;
    assert!(s.in_progress && s.checked == 10, "{s:?}");
    while !node.scrub_partial(7).unwrap() {}
    let s = node.maintenance_status().scrub;
    assert!(!s.in_progress && s.last_completed.is_some());
    assert_eq!(
        s.checked, total,
        "chaque chunk relu exactement une fois: {s:?}"
    );
}

#[test]
fn the_background_thread_runs_a_first_pass_on_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = Arc::new(node);
    node.create_space("docs").unwrap();
    node.add_file("docs", "a", random(100_000, 2).as_slice())
        .unwrap();
    node.start_maintenance(amana_node::MaintenanceOptions {
        scrub_interval: Duration::from_secs(3600),
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while node.maintenance_status().scrub.last_completed.is_none() {
        assert!(Instant::now() < deadline, "aucune passe en 15 s");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(node.maintenance_status().scrub.checked > 0);
    node.stop_maintenance();
}

#[test]
fn a_chunk_that_comes_back_clears_the_unrepaired_list_without_counting_as_repaired() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, false); // pas de copie ailleurs
    let victim = local_chunks(&alice.node)[0].clone();
    let original = fs::read(&victim).unwrap();
    flip_a_bit(&victim);
    let s = alice.node.scrub_now().unwrap();
    assert_eq!(s.unrepaired.len(), 1, "{s:?}");
    assert!(!victim.exists());

    // L'utilisateur restaure le fichier depuis une sauvegarde de son côté.
    fs::write(&victim, &original).unwrap();
    let s = alice.node.scrub_now().unwrap();
    assert!(s.unrepaired.is_empty(), "la liste doit se vider: {s:?}");
    assert_eq!((s.corrupt, s.repaired), (0, 0), "{s:?}");
}

#[test]
fn the_background_thread_waits_while_paused_and_resumes_as_soon_as_the_pause_ends() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = Arc::new(node);
    node.create_space("docs").unwrap();
    node.add_file("docs", "a", random(100_000, 2).as_slice())
        .unwrap();
    node.limits_set(BandwidthPolicy {
        disk: Some(RateSpec::Paused),
        ..BandwidthPolicy::default()
    })
    .unwrap();
    node.start_maintenance(amana_node::MaintenanceOptions {
        scrub_interval: Duration::from_secs(3600),
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(800));
    let s = node.maintenance_status().scrub;
    assert!(
        s.last_completed.is_none() && s.checked == 0,
        "en pause: {s:?}"
    );

    // La levée de la pause réveille le thread (sans attendre son délai d'inactivité de 30 s).
    let t = Instant::now();
    node.limits_set(BandwidthPolicy::default()).unwrap();
    while node.maintenance_status().scrub.last_completed.is_none() {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "le thread n'a pas repris"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    node.stop_maintenance();
}

#[test]
fn stopping_the_background_thread_interrupts_a_slow_pass() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = Arc::new(node);
    node.create_space("docs").unwrap();
    for i in 0..6u64 {
        node.add_file(
            "docs",
            &format!("f{i}"),
            random(200_000, 2 * i + 2).as_slice(),
        )
        .unwrap();
    }
    // 50 Kio/s pour plus d'un Mo: la passe durerait ~20 s.
    node.limits_set(BandwidthPolicy {
        disk: Some(RateSpec::Limited {
            bytes_per_sec: 50 * 1024,
        }),
        ..BandwidthPolicy::default()
    })
    .unwrap();
    node.start_maintenance(amana_node::MaintenanceOptions {
        scrub_interval: Duration::from_secs(3600),
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    node.stop_maintenance();
    std::thread::sleep(Duration::from_millis(500));
    let at_stop = node.maintenance_status().scrub;
    assert!(
        at_stop.in_progress && at_stop.last_completed.is_none(),
        "{at_stop:?}"
    );
    std::thread::sleep(Duration::from_millis(1500));
    let later = node.maintenance_status().scrub;
    assert_eq!(
        later.checked, at_stop.checked,
        "plus aucune progression après l'arrêt"
    );
}

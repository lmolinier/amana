//! Background integrity check, orphan garbage collection, disk budget.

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

/// Alice owns "docs" (10 files), replicated onto Bob if `replicate`.
fn world(rt: &Runtime, replicate: bool) -> (Member, Member) {
    let alice = Member::new(rt);
    let bob = Member::new(rt);
    alice.node.found_community("Family").unwrap();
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

// ----- Integrity check --------------------------------------------------------------------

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
        "chunk restored identically"
    );
    for i in 0..10 {
        read(&alice.node, "docs", &format!("f{i}.bin")).unwrap();
    }
}

#[test]
fn scrub_reports_what_nobody_can_give_back_and_retries_later() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, false); // no copy on any host
    let files = local_chunks(&alice.node);
    let victim = files[0].clone();
    flip_a_bit(&victim);
    let s = alice.node.scrub_now().unwrap();
    assert_eq!(s.corrupt, 1);
    assert_eq!(s.repaired, 0);
    assert_eq!(s.unrepaired.len(), 1, "{s:?}");
    assert!(
        !victim.exists(),
        "the damaged chunk is removed, not left in place"
    );

    // Does a copy finally exist elsewhere? Impossible: everything was local. This is reported
    // as is, and the list is flagged on every pass. Once replication has run with the chunk
    // missing, the list does not empty by itself.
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

    // The owner notices during the audit and resends the chunk.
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

// ----- Disk budget -------------------------------------------------------------------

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
        "bounded default"
    );

    // No limit: very fast.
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

    // 2 MiB/s: the ~6 MB take at least 2.5 s.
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
    let expected = bytes as f64 / (2.0 * 1024.0 * 1024.0) - 0.6; // minus the burst
    assert!(
        slow.as_secs_f64() >= expected,
        "{bytes} bytes at 2 MiB/s in {slow:?} (>= {expected:.1} s expected)"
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
    assert!(node.scrub_now().is_err(), "no integrity check while paused");
    node.limits_set(BandwidthPolicy::default()).unwrap();
    assert!(node.scrub_now().is_ok());
}

// ----- Garbage collection -----------------------------------------------------------------------

#[test]
fn gc_removes_only_old_unreferenced_chunks() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, true);
    let store = FsChunkStore::open(alice.node.dir().join("chunks")).unwrap();
    let junk: Vec<_> = (0..3u64)
        .map(|i| store.put_bytes(&random(5_000, 100 + 2 * i)).unwrap())
        .collect();
    let referenced_before = local_chunks(&alice.node).len() - 3;

    // Everything is recent: nothing is deleted.
    let r = alice.node.gc_now(GcOptions::default()).unwrap();
    assert_eq!((r.local_orphans, r.skipped_recent), (0, 3), "{r:?}");
    assert!(junk.iter().all(|id| store.has(id).unwrap()));

    // Dry run: counts without deleting.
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
        "nothing deleted"
    );

    // For real.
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
    // A folder of the space disappears: we no longer know what is referenced.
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
    assert!(err.to_string().contains("nothing was deleted"), "{err}");
    assert!(
        store.has(&junk).unwrap(),
        "garbage collection touched nothing"
    );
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
    // Bob only reads one file out of ten: his cache is partial.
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
        .expect("a partial cache is not an error");
    assert_eq!(r.local_orphans, 1, "{r:?}");
    assert!(!store.has(&junk).unwrap());
    assert_eq!(local_chunks(&bob.node).len(), cached, "the cache is intact");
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

    // Without `hosted`, hosts are untouched.
    let r = alice
        .node
        .gc_now(GcOptions {
            grace: Duration::ZERO,
            ..GcOptions::default()
        })
        .unwrap();
    assert!(r.hosts.is_empty());
    assert!(host_store.has(&orphan).unwrap());

    // Dry run on the hosts.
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

    // For real: the orphan goes, referenced chunks stay.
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
fn deleting_a_space_removes_it_here_and_at_the_hosts_but_keeps_what_another_space_shares() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = world(&rt, true);
    let alice_id = alice.node.identity_info().unwrap().member_id;
    // A second space with the same content as one file of "docs": its chunks are shared.
    alice.node.create_space("copy").unwrap();
    alice
        .node
        .add_file("copy", "f0.bin", random(300_000, 2).as_slice())
        .unwrap();
    alice.node.sync_now().unwrap();
    let hosted_before = hosted_chunks(&bob.node).len();
    assert!(hosted_before > 0);
    let heads_at_host = bob.node.dir().join("hosted").join(&alice_id).join("heads");
    assert!(fs::read_dir(&heads_at_host).unwrap().count() > 0);

    // The name must be repeated, and a space shared with us is not deleted this way.
    assert!(alice.node.delete_space("docs", "nope").is_err());

    let report = alice.node.delete_space("docs", "docs").unwrap();
    assert!(report.local_chunks > 0, "{report:?}");
    assert_eq!(report.hosts.len(), 1);
    assert!(report.hosts[0].error.is_none(), "{report:?}");
    assert!(alice.node.spaces().iter().all(|s| s.name != "docs"));
    // The other space still reads, so what it shares was kept, here and at the host.
    let mut out = Vec::new();
    alice.node.read_file("copy", "f0.bin", &mut out).unwrap();
    assert_eq!(out, random(300_000, 2));
    let hosted_after = hosted_chunks(&bob.node).len();
    assert!(
        hosted_after < hosted_before,
        "{hosted_after} / {hosted_before}"
    );
    let audit = alice.node.audit_now(10_000).unwrap();
    assert_eq!(
        audit.hosts[0].missing + audit.hosts[0].corrupt,
        0,
        "{audit:?}"
    );
    // Only the remaining space's versions are left at the host.
    assert_eq!(fs::read_dir(&heads_at_host).unwrap().count(), 1);
    // Deleted twice: it is gone.
    assert!(alice.node.delete_space("docs", "docs").is_err());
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
    // Restart in the middle of the pass.
    let node = Node::open(dir.path(), PASS).unwrap();
    let s = node.maintenance_status().scrub;
    assert!(s.in_progress && s.checked == 10, "{s:?}");
    while !node.scrub_partial(7).unwrap() {}
    let s = node.maintenance_status().scrub;
    assert!(!s.in_progress && s.last_completed.is_some());
    assert_eq!(s.checked, total, "each chunk re-read exactly once: {s:?}");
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
        assert!(Instant::now() < deadline, "no pass within 15 s");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(node.maintenance_status().scrub.checked > 0);
    node.stop_maintenance();
}

#[test]
fn a_chunk_that_comes_back_clears_the_unrepaired_list_without_counting_as_repaired() {
    let rt = Runtime::new().unwrap();
    let (alice, _bob) = world(&rt, false); // no copy elsewhere
    let victim = local_chunks(&alice.node)[0].clone();
    let original = fs::read(&victim).unwrap();
    flip_a_bit(&victim);
    let s = alice.node.scrub_now().unwrap();
    assert_eq!(s.unrepaired.len(), 1, "{s:?}");
    assert!(!victim.exists());

    // The user restores the file from a backup of their own.
    fs::write(&victim, &original).unwrap();
    let s = alice.node.scrub_now().unwrap();
    assert!(s.unrepaired.is_empty(), "the list must empty: {s:?}");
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
        "while paused: {s:?}"
    );

    // Lifting the pause wakes the thread (without waiting for its 30 s idle delay).
    let t = Instant::now();
    node.limits_set(BandwidthPolicy::default()).unwrap();
    while node.maintenance_status().scrub.last_completed.is_none() {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "the thread did not resume"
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
    // 50 KiB/s for over a MB: the pass would take ~20 s.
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
        "no more progress after stopping"
    );
}

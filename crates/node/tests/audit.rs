//! Audit des hébergeurs: défis de présence, réparation, rétrogradation.

mod support;

use std::fs;
use support::*;

use amana_node::{KdfParams, Node};
use tokio::runtime::Runtime;

/// Alice possède « docs » (12 fichiers) répliqué chez `hosts` (factor 1 ou plus).
fn world(rt: &Runtime, hosts: usize, factor: usize) -> (Member, Vec<Member>) {
    let alice = Member::new(rt);
    alice.node.found_community("Famille").unwrap();
    let others: Vec<Member> = (0..hosts).map(|_| Member::new(rt)).collect();
    for other in &others {
        admit(&alice, other);
        alice.node.peer_add(&other.ticket()).unwrap();
    }
    alice.node.set_replication_factor(factor);
    alice.node.create_space("docs").unwrap();
    for i in 0..12u64 {
        alice
            .node
            .add_file(
                "docs",
                &format!("f{i}.bin"),
                random(400_000, i + 1).as_slice(),
            )
            .unwrap();
    }
    (alice, others)
}

const ALL: usize = 10_000;

#[test]
fn a_healthy_host_passes_the_audit() {
    let rt = Runtime::new().unwrap();
    let (alice, hosts) = world(&rt, 1, 1);
    alice.node.sync_now().unwrap();
    assert!(!hosted_chunks(&hosts[0].node).is_empty());

    let r = alice.node.audit_now(ALL).unwrap();
    assert_eq!(r.hosts.len(), 1, "{r:?}");
    let h = &r.hosts[0];
    assert!(h.challenged >= 12 && h.ok == h.challenged, "{h:?}");
    assert_eq!((h.missing, h.corrupt, h.repaired), (0, 0, 0));
    assert!(h.healthy());
    assert_eq!(r.spaces[0].copies, 1);
    assert!(r.demoted.is_empty());

    // L'échantillon borne le travail.
    let small = alice.node.audit_now(3).unwrap();
    assert_eq!(small.hosts[0].challenged, 3);
}

#[test]
fn lost_chunks_are_detected_and_repaired() {
    let rt = Runtime::new().unwrap();
    let (alice, hosts) = world(&rt, 1, 1);
    alice.node.sync_now().unwrap();
    let bob = &hosts[0];
    let files = hosted_chunks(&bob.node);
    let total = files.len();
    for f in files.iter().take(3) {
        fs::remove_file(f).unwrap(); // le disque de l'hébergeur a perdu ces chunks
    }
    assert_eq!(hosted_chunks(&bob.node).len(), total - 3);

    // Sans audit, la synchronisation croit que tout est en place (elle n'a rien à renvoyer).
    let sync = alice.node.sync_now().unwrap();
    assert!(sync.replications.iter().all(|r| r.skipped), "{sync:?}");
    assert_eq!(hosted_chunks(&bob.node).len(), total - 3);

    let r = alice.node.audit_now(ALL).unwrap();
    let h = &r.hosts[0];
    assert_eq!(h.missing, 3, "{h:?}");
    assert_eq!(h.repaired, 3, "{h:?}");
    assert!(h.healthy());
    assert_eq!(hosted_chunks(&bob.node).len(), total, "chunks renvoyés");

    let again = alice.node.audit_now(ALL).unwrap();
    assert_eq!(again.hosts[0].missing + again.hosts[0].corrupt, 0);
}

#[test]
fn a_corrupted_chunk_is_dropped_by_the_host_and_resent() {
    let rt = Runtime::new().unwrap();
    let (alice, hosts) = world(&rt, 1, 1);
    alice.node.sync_now().unwrap();
    let bob = &hosts[0];
    let files = hosted_chunks(&bob.node);
    let victim = &files[files.len() / 2];
    let mut bytes = fs::read(victim).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x40; // un bit retourné sur le disque
    fs::write(victim, &bytes).unwrap();

    let r = alice.node.audit_now(ALL).unwrap();
    let h = &r.hosts[0];
    assert_eq!(h.missing + h.corrupt, 1, "{h:?}");
    assert_eq!(h.repaired, 1, "{h:?}");
    assert!(h.healthy());
    // Le chunk est de nouveau intact sur l'hébergeur…
    let restored = fs::read(victim).unwrap();
    assert!(restored != bytes);
    // …et son quota est cohérent avec ce qui est réellement sur le disque.
    let on_disk: u64 = hosted_chunks(&bob.node)
        .iter()
        .map(|f| fs::metadata(f).unwrap().len())
        .sum();
    let used: u64 = bob.node.hosting_info().owners.iter().map(|o| o.used).sum();
    assert_eq!(used, on_disk);
}

#[test]
fn a_host_that_lost_everything_is_refilled() {
    let rt = Runtime::new().unwrap();
    let (alice, hosts) = world(&rt, 1, 1);
    alice.node.sync_now().unwrap();
    let bob = &hosts[0];
    let total = hosted_chunks(&bob.node).len();
    for f in hosted_chunks(&bob.node) {
        fs::remove_file(f).unwrap();
    }
    let r = alice.node.audit_now(ALL).unwrap();
    let h = &r.hosts[0];
    assert_eq!(h.missing, total, "{h:?}");
    assert_eq!(h.repaired, total, "{h:?}");
    assert_eq!(hosted_chunks(&bob.node).len(), total);
}

#[test]
fn repeated_failures_demote_a_host_in_favour_of_another() {
    let rt = Runtime::new().unwrap();
    let (alice, hosts) = world(&rt, 2, 1);
    alice.node.sync_now().unwrap();

    // Facteur 1: un seul des deux membres héberge. On l'identifie par son audit.
    let first = alice.node.audit_now(ALL).unwrap();
    let favourite = first.hosts[0].host.clone();
    let holder = hosts
        .iter()
        .find(|h| !hosted_chunks(&h.node).is_empty())
        .expect("un hébergeur");

    for round in 1..=2 {
        for f in hosted_chunks(&holder.node).iter().take(2) {
            fs::remove_file(f).unwrap();
        }
        let r = alice.node.audit_now(ALL).unwrap();
        assert_eq!(r.hosts[0].host, favourite, "tour {round}");
        assert!(r.hosts[0].missing >= 1);
        if round == 2 {
            assert_eq!(r.demoted, vec![favourite.clone()], "{r:?}");
        } else {
            assert!(r.demoted.is_empty());
        }
    }

    // L'audit suivant porte sur l'autre membre, et la synchronisation y envoie les données.
    alice.node.sync_now().unwrap();
    let next = alice.node.audit_now(ALL).unwrap();
    assert_eq!(next.hosts.len(), 1);
    assert_ne!(next.hosts[0].host, favourite, "{next:?}");
    assert!(next.hosts[0].healthy() && next.hosts[0].ok > 0, "{next:?}");
}

#[test]
fn audit_needs_a_network_and_handles_having_no_host() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    assert!(node.audit_now(4).is_err(), "pas de réseau démarré");

    let rt = Runtime::new().unwrap();
    let alone = Member::new(&rt);
    alone.node.create_space("docs").unwrap();
    let r = alone.node.audit_now(4).unwrap();
    assert!(r.hosts.is_empty());
}

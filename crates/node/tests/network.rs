//! Full nodes really talking to each other (QUIC on the loopback interface): on-demand reads,
//! cross hosting, quotas, revocation, offline.

use std::{
    fs,
    path::Path,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

use amana_node::{KdfParams, NetOptions, Node, NodeError, SyncReport};
use tempfile::TempDir;
use tokio::runtime::Runtime;

const PASS: &str = "correct horse battery";

struct Member {
    // Field order = drop order: the node stops before its directory disappears.
    node: Arc<Node>,
    _dir: TempDir,
}

impl Member {
    fn new(rt: &Runtime) -> Self {
        Self::with(rt, false)
    }

    fn with(rt: &Runtime, auto_sync: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        let node = Arc::new(node);
        node.start_network(
            rt.handle().clone(),
            NetOptions {
                listen: vec!["127.0.0.1:0".parse().unwrap()],
                advertise: vec![],
                sync_interval: Duration::from_millis(300),
                auto_sync,
                portmap: false,
                ..NetOptions::default()
            },
        )
        .unwrap();
        Self { node, _dir: dir }
    }

    fn ticket(&self) -> String {
        self.node.net_info().unwrap().ticket
    }

    fn id(&self) -> String {
        self.node.identity_info().unwrap().member_id
    }

    fn fingerprint(&self) -> String {
        self.node.identity_info().unwrap().fingerprint
    }

    fn member_token(&self) -> String {
        self.node.identity_info().unwrap().member_token
    }

    fn read(&self, space: &str, path: &str) -> Result<Vec<u8>, NodeError> {
        let mut out = Vec::new();
        self.node.read_file(space, path, &mut out)?;
        Ok(out)
    }

    /// Connects to the given peer.
    fn meets(&self, other: &Member) {
        self.node.peer_add(&other.ticket()).unwrap();
    }

    fn data_dir(&self) -> &Path {
        self.node.dir()
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        self.node.stop_network();
    }
}

/// Alice founds "Family" and admits `joiner`.
fn join_family(alice: &Member, joiner: &Member) {
    if alice.node.communities().is_empty() {
        alice.node.found_community("Family").unwrap();
    }
    let invite = alice.node.community_invite("Family", 3600).unwrap();
    let started = joiner.node.community_join(&invite.token).unwrap();
    let welcome = alice
        .node
        .community_admit("Family", &started.token, &joiner.fingerprint())
        .unwrap();
    joiner.node.community_accept(&welcome.token).unwrap();
}

/// Alice shares her space `space` with `reader` (who stores it as `as_name`).
fn share(alice: &Member, space: &str, reader: &Member, as_name: &str) {
    let grant = alice
        .node
        .share_space(space, &reader.member_token(), false)
        .unwrap();
    reader
        .node
        .accept_grant(&grant.token, Some(as_name))
        .unwrap();
}

/// Reproducible pseudo-random data.
fn data(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn add(node: &Node, space: &str, path: &str, bytes: &[u8]) {
    node.add_file(space, path, bytes).unwrap();
}

fn files_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files_in(&path));
        } else {
            out.push(path);
        }
    }
    out
}

fn replicated_ok(report: &SyncReport) -> usize {
    report
        .replications
        .iter()
        .filter(|r| r.error.is_none() && !r.skipped)
        .count()
}

// ----- Peers ----------------------------------------------------------------------------

#[test]
fn trusted_peers_connect_and_strangers_do_not() {
    let rt = Runtime::new().unwrap();
    let (alice, bob, carol) = (Member::new(&rt), Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);

    let peer = bob.node.peer_add(&alice.ticket()).unwrap();
    assert!(peer.connected && peer.can_host);
    assert_eq!(peer.member.as_deref(), Some(alice.id().as_str()));
    let listed = bob.node.net_info().unwrap().peers;
    assert_eq!(listed.len(), 1);
    assert!(listed[0].connected);

    // Carol is in none of Alice's communities: rejected.
    let err = carol.node.peer_add(&alice.ticket()).unwrap_err();
    assert!(matches!(err, NodeError::Network(_)), "{err}");
    assert!(carol.node.net_info().unwrap().peers.is_empty());

    // Invalid inputs.
    assert!(matches!(
        bob.node.peer_add(&bob.ticket()),
        Err(NodeError::Invalid(_))
    ));
    assert!(bob.node.peer_add("anything").is_err());
    let wrong_kind = alice.node.community_invite("Family", 3600).unwrap().token;
    let err = bob.node.peer_add(&wrong_kind).unwrap_err();
    assert!(err.to_string().contains("an invitation"), "{err}");

    // Removing a peer.
    bob.node.peer_remove(&peer.device[..8]).unwrap();
    assert!(bob.node.net_info().unwrap().peers.is_empty());
    assert!(bob.node.peer_remove("zz").is_err());
}

// ----- On-demand reads -----------------------------------------------------------------

#[test]
fn a_shared_space_is_read_over_the_network_without_copying_anything() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    alice.node.create_space("photos").unwrap();
    let big = data(3 * 1024 * 1024, 5); // several chunks
    add(&alice.node, "photos", "2026/summer/big.bin", &big);
    add(&alice.node, "photos", "2026/note.txt", b"hello");
    share(&alice, "photos", &bob, "photos-alice");
    bob.meets(&alice);

    // Bob has nothing: no versions, no chunks. The read fetches them.
    assert_eq!(
        bob.read("photos-alice", "2026/summer/big.bin").unwrap(),
        big
    );
    assert_eq!(bob.read("photos-alice", "2026/note.txt").unwrap(), b"hello");
    assert_eq!(bob.node.list("photos-alice", "2026").unwrap().len(), 2);
    assert_eq!(bob.node.history("photos-alice").unwrap().len(), 2);

    // A new version from Alice arrives on the next read.
    add(&alice.node, "photos", "2026/note.txt", b"hello, version 2");
    assert_eq!(
        bob.read("photos-alice", "2026/note.txt").unwrap(),
        b"hello, version 2"
    );
    assert_eq!(bob.node.history("photos-alice").unwrap().len(), 3);

    // Read-only, even over the network.
    assert!(matches!(
        bob.node.add_file("photos-alice", "intruder.txt", &b"x"[..]),
        Err(NodeError::Library(_))
    ));
}

#[test]
fn what_was_read_stays_available_when_the_owner_goes_offline() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    alice.node.create_space("photos").unwrap();
    add(&alice.node, "photos", "read.txt", b"already read");
    share(&alice, "photos", &bob, "photos");
    bob.meets(&alice);
    assert_eq!(bob.read("photos", "read.txt").unwrap(), b"already read");

    add(&alice.node, "photos", "new.txt", b"never read");
    alice.node.stop_network();

    // What Bob already fetched stays readable, without a network, and his version does not go back.
    assert_eq!(bob.read("photos", "read.txt").unwrap(), b"already read");
    assert_eq!(bob.node.history("photos").unwrap().len(), 1);
    // What he never saw is not found as long as no peer has it.
    assert!(bob.read("photos", "new.txt").is_err());
}

#[test]
fn a_reader_outside_the_community_reads_directly_from_the_owner_and_is_never_a_host() {
    let rt = Runtime::new().unwrap();
    let (alice, dave) = (Member::new(&rt), Member::new(&rt));
    alice.node.found_community("Family").unwrap();
    alice.node.create_space("photos").unwrap();
    add(&alice.node, "photos", "a.txt", b"for a friend");
    share(&alice, "photos", &dave, "at-alice");

    // Dave is not family: he still reads the space that was shared with him.
    dave.meets(&alice);
    assert_eq!(dave.read("at-alice", "a.txt").unwrap(), b"for a friend");

    // Alice may know him, but he is not a host: nothing is sent to him.
    let peer = alice.node.peer_add(&dave.ticket()).unwrap();
    assert!(!peer.can_host);
    let report = alice.node.sync_now().unwrap();
    assert!(report.replications.is_empty(), "{report:?}");
    assert!(dave.node.hosting_info().owners.is_empty());
}

#[test]
fn pull_makes_a_complete_local_copy() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    alice.node.create_space("docs").unwrap();
    let big = data(2 * 1024 * 1024, 9);
    add(&alice.node, "docs", "a/big.bin", &big);
    add(&alice.node, "docs", "b/small.txt", b"small");
    share(&alice, "docs", &bob, "docs");
    bob.meets(&alice);

    let report = bob.node.pull_space("docs").unwrap();
    assert!(report.chunks_fetched >= 3, "{report:?}");
    // Second time: everything is already there.
    let again = bob.node.pull_space("docs").unwrap();
    assert_eq!(again.chunks_fetched, 0);

    alice.node.stop_network();
    assert_eq!(bob.read("docs", "a/big.bin").unwrap(), big);
    assert_eq!(bob.read("docs", "b/small.txt").unwrap(), b"small");
}

// ----- Cross hosting -------------------------------------------------------------------

#[test]
fn a_host_serves_the_space_when_the_owner_is_offline_without_being_able_to_read_it() {
    let rt = Runtime::new().unwrap();
    let (alice, bob, carol) = (Member::new(&rt), Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    join_family(&alice, &carol);
    let marker = "CONFIDENTIAL-MARKER-9876543210";
    alice.node.create_space("photos").unwrap();
    add(
        &alice.node,
        "photos",
        "private/secret.txt",
        marker.as_bytes(),
    );
    add(
        &alice.node,
        "photos",
        "private/big.bin",
        &data(2 * 1024 * 1024, 3),
    );
    share(&alice, "photos", &carol, "photos-alice");

    // Alice knows Bob and Carol: sync spreads her data across them.
    alice.meets(&bob);
    alice.meets(&carol);
    let report = alice.node.sync_now().unwrap();
    assert_eq!(replicated_ok(&report), 2, "{report:?}");
    assert!(report
        .replications
        .iter()
        .all(|r| r.chunks_sent > 0 && r.heads_sent == 2));

    // Bob hosts for Alice.
    let hosting = bob.node.hosting_info();
    assert_eq!(hosting.owners.len(), 1);
    assert_eq!(hosting.owners[0].member, alice.id());
    assert!(hosting.owners[0].used > 2 * 1024 * 1024);

    // But Bob can read nothing: no space, and no plaintext byte on his disk.
    assert!(bob.node.spaces().is_empty());
    for path in files_in(bob.data_dir()) {
        let bytes = fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(marker), "{}", path.display());
        assert!(!text.contains("secret.txt"), "{}", path.display());
        assert!(!text.contains("private"), "{}", path.display());
    }

    // Alice shuts down. Carol, who now only knows Bob, reads from Bob's copy.
    alice.node.stop_network();
    carol.meets(&bob);
    assert_eq!(
        carol.read("photos-alice", "private/secret.txt").unwrap(),
        marker.as_bytes()
    );
    assert_eq!(carol.node.history("photos-alice").unwrap().len(), 2);
}

#[test]
fn a_cached_copy_is_not_hosting_until_the_owner_replicates() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    alice.node.create_space("docs").unwrap();
    add(&alice.node, "docs", "a.bin", &data(600 * 1024, 2));
    share(&alice, "docs", &bob, "docs");
    bob.meets(&alice);
    alice.meets(&bob);

    // Bob reads: he keeps the chunks in cache, but does not yet host anything for Alice.
    assert_eq!(bob.read("docs", "a.bin").unwrap().len(), 600 * 1024);
    assert!(bob.node.hosting_info().owners.is_empty());

    // Alice's replication still sends everything: hosting is a commitment, counted in Bob's
    // quota, not a mere cache.
    let report = alice.node.sync_now().unwrap();
    let sent = &report.replications[0];
    assert!(sent.error.is_none() && sent.chunks_sent > 0, "{report:?}");
    let hosting = bob.node.hosting_info();
    assert_eq!(hosting.owners.len(), 1);
    assert!(hosting.owners[0].used >= 600 * 1024);
}

#[test]
fn replication_is_incremental_and_idempotent() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    alice.node.create_space("docs").unwrap();
    add(&alice.node, "docs", "a.bin", &data(1024 * 1024, 1));
    alice.meets(&bob);

    let first = alice.node.sync_now().unwrap();
    assert_eq!(replicated_ok(&first), 1, "{first:?}");
    let first_bytes = first.replications[0].bytes_sent;
    assert!(first_bytes > 1024 * 1024);

    // Nothing changed: nothing to send.
    let second = alice.node.sync_now().unwrap();
    assert!(second.replications.iter().all(|r| r.skipped), "{second:?}");

    // One more small file: only the new objects go, not the big file.
    add(&alice.node, "docs", "small.txt", b"small");
    let third = alice.node.sync_now().unwrap();
    let sent = &third.replications[0];
    assert!(sent.error.is_none() && !sent.skipped, "{third:?}");
    assert!(sent.bytes_sent < 10_000, "{} bytes", sent.bytes_sent);
    assert_eq!(sent.heads_sent, 1);
}

#[test]
fn the_replication_factor_limits_how_many_hosts_are_used() {
    let rt = Runtime::new().unwrap();
    let (alice, bob, carol, dan) = (
        Member::new(&rt),
        Member::new(&rt),
        Member::new(&rt),
        Member::new(&rt),
    );
    for other in [&bob, &carol, &dan] {
        join_family(&alice, other);
        alice.meets(other);
    }
    alice.node.create_space("docs").unwrap();
    add(&alice.node, "docs", "a.txt", b"content");

    alice.node.set_replication_factor(1);
    let report = alice.node.sync_now().unwrap();
    assert_eq!(replicated_ok(&report), 1, "{report:?}");
    let hosts = [&bob, &carol, &dan]
        .iter()
        .filter(|m| !m.node.hosting_info().owners.is_empty())
        .count();
    assert_eq!(hosts, 1);

    alice.node.set_replication_factor(3);
    alice.node.sync_now().unwrap();
    let hosts = [&bob, &carol, &dan]
        .iter()
        .filter(|m| !m.node.hosting_info().owners.is_empty())
        .count();
    assert_eq!(hosts, 3);
}

#[test]
fn hosting_quotas_are_enforced_per_host_and_reported() {
    let rt = Runtime::new().unwrap();
    let (alice, bob, carol) = (Member::new(&rt), Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    join_family(&alice, &carol);
    alice.meets(&bob);
    alice.meets(&carol);
    alice.node.create_space("docs").unwrap();
    add(&alice.node, "docs", "big.bin", &data(512 * 1024, 4));

    bob.node.set_hosting_quota(10_000); // too small for 512 KiB
    let report = alice.node.sync_now().unwrap();
    let refused: Vec<_> = report
        .replications
        .iter()
        .filter(|r| r.error.as_deref().is_some_and(|e| e.contains("quota")))
        .collect();
    assert_eq!(refused.len(), 1, "{report:?}");
    // The other host did receive the data.
    assert_eq!(replicated_ok(&report), 1, "{report:?}");
    assert!(bob
        .node
        .hosting_info()
        .owners
        .iter()
        .all(|o| o.used <= 10_000));
    assert_eq!(bob.node.hosting_info().quota, 10_000);
}

// ----- Revocation ---------------------------------------------------------------------------

#[test]
fn a_removed_member_loses_hosting_and_the_news_spreads_through_sync() {
    let rt = Runtime::new().unwrap();
    let (alice, bob, carol) = (Member::new(&rt), Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    join_family(&alice, &carol);
    alice.meets(&bob);
    alice.meets(&carol);
    carol.meets(&alice);
    carol.meets(&bob);
    alice.node.create_space("docs").unwrap();
    add(&alice.node, "docs", "a.txt", b"content");
    alice.node.sync_now().unwrap();
    assert!(!bob.node.hosting_info().owners.is_empty());

    // Alice removes Bob. Carol learns about it by syncing with Alice.
    std::thread::sleep(Duration::from_millis(1100)); // the revocation must be later than the admission
    alice
        .node
        .community_remove("Family", &bob.id()[..8])
        .unwrap();
    let learned = carol.node.sync_now().unwrap();
    assert!(learned.rosters_applied >= 1, "{learned:?}");
    let members = carol.node.community_members("Family").unwrap();
    assert!(
        members.iter().all(|m| m.member_id != bob.id()),
        "{members:?}"
    );

    // Bob is now rejected by Alice and by Carol.
    std::thread::sleep(Duration::from_millis(1100));
    let report = alice.node.sync_now().unwrap();
    assert!(
        report
            .unreachable
            .iter()
            .any(|u| u.contains(&bob.id()[..8])),
        "{report:?}"
    );
    assert!(report.replications.iter().all(|r| r.host != bob.id()[..8]));
    assert!(matches!(
        bob.node.peer_add(&alice.ticket()),
        Err(NodeError::Network(_))
    ));
    assert!(matches!(
        bob.node.peer_add(&carol.ticket()),
        Err(NodeError::Network(_))
    ));
}

// ----- Robustness ---------------------------------------------------------------------------

#[test]
fn unreachable_peers_do_not_block_reads_or_sync() {
    let rt = Runtime::new().unwrap();
    let (alice, bob, carol) = (Member::new(&rt), Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    join_family(&alice, &carol);
    alice.node.create_space("docs").unwrap();
    add(&alice.node, "docs", "a.txt", b"content");
    share(&alice, "docs", &bob, "docs");
    bob.meets(&carol);
    bob.meets(&alice);
    carol.node.stop_network(); // a known peer, but switched off

    // The first read waits for the switched-off peer only once, briefly.
    let started = Instant::now();
    assert_eq!(bob.read("docs", "a.txt").unwrap(), b"content");
    assert!(
        started.elapsed() < Duration::from_secs(9),
        "read: {:?}",
        started.elapsed()
    );
    // Later ones skip it right away: it is set aside for a while.
    let started = Instant::now();
    assert_eq!(bob.read("docs", "a.txt").unwrap(), b"content");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "re-read: {:?}",
        started.elapsed()
    );
    // Explicit sync, on the other hand, retries and reports it.
    let report = bob.node.sync_now().unwrap();
    assert!(!report.unreachable.is_empty(), "{report:?}");
}

#[test]
fn concurrent_reads_syncs_and_writes_do_not_deadlock() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    alice.node.create_space("docs").unwrap();
    for i in 0..5 {
        add(
            &alice.node,
            "docs",
            &format!("f{i}.txt"),
            format!("file {i}").as_bytes(),
        );
    }
    share(&alice, "docs", &bob, "docs");
    alice.meets(&bob);
    bob.meets(&alice);

    let (done, finished) = mpsc::channel();
    std::thread::scope(|scope| {
        let (alice, bob) = (&alice, &bob);
        let tx = done.clone();
        scope.spawn(move || {
            for _ in 0..4 {
                alice.node.sync_now().unwrap();
            }
            tx.send("sync alice").unwrap();
        });
        let tx = done.clone();
        scope.spawn(move || {
            for i in 0..5 {
                let bytes = bob.read("docs", &format!("f{i}.txt")).unwrap();
                assert_eq!(bytes, format!("file {i}").as_bytes());
            }
            tx.send("reads bob").unwrap();
        });
        let tx = done.clone();
        scope.spawn(move || {
            for i in 5..10 {
                add(&alice.node, "docs", &format!("f{i}.txt"), b"new");
            }
            tx.send("writes alice").unwrap();
        });
        let tx = done.clone();
        scope.spawn(move || {
            for _ in 0..3 {
                bob.node.sync_now().unwrap();
            }
            tx.send("sync bob").unwrap();
        });
        drop(done);
        for _ in 0..4 {
            finished
                .recv_timeout(Duration::from_secs(60))
                .expect("deadlock: a task did not finish");
        }
    });
}

#[test]
fn automatic_sync_replicates_after_a_write() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::with(&rt, true), Member::with(&rt, true));
    join_family(&alice, &bob);
    alice.meets(&bob);
    alice.node.create_space("docs").unwrap();
    add(&alice.node, "docs", "a.txt", b"automatic backup");

    // With no command at all: the write triggers replication onto Bob.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if bob.node.hosting_info().owners.iter().any(|o| o.used > 0) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the automatic backup did not happen"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn another_device_of_the_same_member_is_trusted() {
    let rt = Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (nas, mnemonic) = {
        let dir = tempfile::tempdir().unwrap();
        let (node, mnemonic) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        let node = Arc::new(node);
        node.start_network(
            rt.handle().clone(),
            NetOptions {
                listen: vec!["127.0.0.1:0".parse().unwrap()],
                auto_sync: false,
                portmap: false,
                ..NetOptions::default()
            },
        )
        .unwrap();
        (Member { node, _dir: dir }, mnemonic)
    };
    // The "phone": same identity (24 words), another device.
    let phone =
        Arc::new(Node::recover(dir.path(), &mnemonic, PASS, KdfParams::INSECURE_FAST).unwrap());
    phone
        .start_network(
            rt.handle().clone(),
            NetOptions {
                listen: vec!["127.0.0.1:0".parse().unwrap()],
                auto_sync: false,
                portmap: false,
                ..NetOptions::default()
            },
        )
        .unwrap();
    assert_eq!(phone.identity_info().unwrap().member_id, nas.id());

    // No community in common, but it is the same member: immediate trust.
    let peer = phone.peer_add(&nas.ticket()).unwrap();
    assert!(peer.can_host);
    assert_eq!(peer.member.as_deref(), Some(nas.id().as_str()));
    // The two devices have distinct network identities.
    assert_ne!(
        phone.net_info().unwrap().device,
        nas.node.net_info().unwrap().device
    );
    phone.stop_network();
}

// ----- Reading from several peers ------------------------------------------------------

/// The node's own read of a shared space (what the web interface and the family accounts do) uses
/// every member that holds the chunks, each at its own pace: three members at 1, 3 and 3 MiB/s
/// give about 7 MiB/s, not the 1 MiB/s of the slowest, which used to serve everything.
/// Prints the figures (`--nocapture`) so that the history can be followed.
#[test]
fn a_shared_space_is_read_from_every_member_at_its_own_pace() {
    use amana_node::schedule::{BandwidthPolicy, RateSpec};
    const MIB: u64 = 1024 * 1024;
    let cap = |node: &Node, rate: u64| {
        node.limits_set(BandwidthPolicy {
            default: Some(amana_node::schedule::LimitSpec {
                up: RateSpec::Limited {
                    bytes_per_sec: rate,
                },
                down: RateSpec::Unlimited,
            }),
            ..BandwidthPolicy::default()
        })
        .unwrap();
    };
    let rt = Runtime::new().unwrap();
    let (alice, bob, carol, dave) = (
        Member::new(&rt),
        Member::new(&rt),
        Member::new(&rt),
        Member::new(&rt),
    );
    for other in [&bob, &carol, &dave] {
        join_family(&alice, other);
    }
    alice.meets(&bob);
    alice.meets(&carol);
    alice.node.create_space("docs").unwrap();
    let big = data(12 * MIB as usize, 11);
    add(&alice.node, "docs", "big.bin", &big);
    alice.node.sync_now().unwrap(); // bob and carol now hold the chunks
    share(&alice, "docs", &dave, "docs");
    for peer in [&alice, &bob, &carol] {
        dave.meets(peer);
    }
    // Alice sits behind a slow line, the two hosts have a better one.
    cap(&alice.node, MIB);
    cap(&bob.node, 3 * MIB);
    cap(&carol.node, 3 * MIB);
    let before: Vec<u64> = [&alice, &bob, &carol]
        .iter()
        .map(|m| m.node.limits_info().sent_bytes)
        .collect();

    let t = Instant::now();
    let got = dave.read("docs", "big.bin").unwrap();
    let took = t.elapsed();
    assert_eq!(got, big);
    let sent: Vec<f64> = [&alice, &bob, &carol]
        .iter()
        .zip(&before)
        .map(|(m, b)| (m.node.limits_info().sent_bytes - b) as f64 / MIB as f64)
        .collect();
    println!(
        "12 MiB in {:.2} s ({:.1} MiB/s); sent by alice (1 MiB/s) {:.1}, bob (3) {:.1}, carol (3) {:.1} MiB",
        took.as_secs_f64(),
        12.0 / took.as_secs_f64(),
        sent[0],
        sent[1],
        sent[2]
    );
    // Alone, alice would need 12 s; and she only sends what she took before the others did.
    assert!(took < Duration::from_secs(8), "{took:?}");
    assert!(sent[0] < 6.0, "alice sent {:.1} of 12 MiB", sent[0]);
    assert!(sent[1] > 2.0 && sent[2] > 2.0, "{sent:?}");
}

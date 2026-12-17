//! The thin client against real nodes on the loopback interface: access control of the control
//! channel, uploads, and reads served by several members at once.

use std::{sync::Arc, time::Duration};

use amana_client::{Client, ClientError, ClientKey, ClientOptions, PairToken};
use amana_node::{KdfParams, NetOptions, Node};
use tempfile::TempDir;
use tokio::runtime::Runtime;

const PASS: &str = "correct horse battery";

struct Member {
    node: Arc<Node>,
    _dir: TempDir,
}

impl Member {
    fn new(rt: &Runtime) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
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
        Self { node, _dir: dir }
    }

    fn ticket(&self) -> String {
        self.node.net_info().unwrap().ticket
    }

    fn device(&self) -> String {
        self.node.net_info().unwrap().device
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        self.node.stop_network();
    }
}

fn admit(alice: &Member, other: &Member) {
    if alice.node.communities().is_empty() {
        alice.node.found_community("Family").unwrap();
    }
    let invite = alice.node.community_invite("Family", 3600).unwrap();
    let started = other.node.community_join(&invite.token).unwrap();
    let fingerprint = other.node.identity_info().unwrap().fingerprint;
    let welcome = alice
        .node
        .community_admit("Family", &started.token, &fingerprint)
        .unwrap();
    other.node.community_accept(&welcome.token).unwrap();
}

fn random(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E3779B97F4A7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

struct Setup {
    rt: Runtime,
    key_dir: TempDir,
}

fn setup() -> Setup {
    Setup {
        rt: Runtime::new().unwrap(),
        key_dir: tempfile::tempdir().unwrap(),
    }
}

fn key(setup: &Setup, name: &str) -> ClientKey {
    ClientKey::load_or_create(&setup.key_dir.path().join(name)).unwrap()
}

fn authorized(setup: &Setup, node: &Member, name: &str) -> Client {
    let key = key(setup, name);
    node.node
        .remote_authorize(&key.device_id().to_string(), name)
        .unwrap();
    Client::connect(&node.ticket(), &key, ClientOptions::default()).unwrap()
}

#[test]
fn an_unauthorized_key_is_refused_even_for_a_community_member() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let stranger = key(&s, "stranger");
    let client = Client::new(&alice.ticket(), &stranger, ClientOptions::default()).unwrap();
    let err = client.status().unwrap_err();
    assert!(matches!(err, ClientError::Refused), "{err:?}");
    assert!(client.spaces().is_err());
}

#[test]
fn revoking_a_client_cuts_it_off_on_its_open_connection() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let client = authorized(&s, &alice, "laptop");
    assert_eq!(client.status().unwrap().spaces, 0);

    let device = key(&s, "laptop").device_id().to_string();
    alice.node.remote_revoke(&device[..16]).unwrap();
    assert!(client.status().is_err());
    assert!(alice.node.remote_clients().is_empty());
}

#[test]
fn authorized_clients_are_listed_and_replaced_not_duplicated() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let k = key(&s, "phone");
    alice
        .node
        .remote_authorize(&k.device_id().to_string(), "phone")
        .unwrap();
    let clients = alice.node.remote_clients();
    assert_eq!(clients.len(), 1);
    assert_eq!(clients[0].label, "phone");
    // Authorizing again replaces the entry instead of duplicating it.
    alice
        .node
        .remote_authorize(&k.device_id().to_string(), "phone 2")
        .unwrap();
    assert_eq!(alice.node.remote_clients().len(), 1);
    // Garbage is refused.
    assert!(alice.node.remote_authorize("zz", "x").is_err());
    assert!(alice
        .node
        .remote_authorize(&k.device_id().to_string(), "")
        .is_err());
}

#[test]
fn commands_upload_and_list_through_the_control_channel() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let client = authorized(&s, &alice, "laptop");

    client.space_create("docs").unwrap();
    assert_eq!(client.spaces().unwrap()[0].name, "docs");

    // Several MiB: many chunks, streamed.
    let data = random(6 * 1024 * 1024 + 123, 1);
    let summary = client
        .put("docs", "big/file.bin", std::io::Cursor::new(data.clone()))
        .unwrap();
    assert_eq!(summary.size, data.len() as u64);
    assert!(summary.chunks > 1);

    let entries = client.ls("docs", "big").unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "file.bin");
    assert_eq!(client.history("docs").unwrap().len(), 1);

    // The node itself sees the same bytes.
    let mut seen = Vec::new();
    alice
        .node
        .read_file("docs", "big/file.bin", &mut seen)
        .unwrap();
    assert_eq!(seen, data);

    client.rm("docs", "big/file.bin").unwrap();
    assert!(client
        .ls("docs", "big")
        .map(|e| e.is_empty())
        .unwrap_or(true));

    // Errors from the node come back as messages.
    let err = client.ls("nope", "").unwrap_err();
    assert!(matches!(err, ClientError::Remote(_)), "{err}");
}

#[test]
fn a_range_of_a_file_is_read_without_the_rest_of_it() {
    let s = setup();
    let alice = Member::new(&s.rt);
    alice.node.create_space("docs").unwrap();
    let data = random(12 * 1024 * 1024, 11);
    alice
        .node
        .add_file("docs", "movie.bin", std::io::Cursor::new(data.clone()))
        .unwrap();
    let client = authorized(&s, &alice, "laptop");

    assert_eq!(
        client.open_range("docs", "movie.bin").unwrap(),
        data.len() as u64
    );
    // The start, a few kilobytes in the middle, a read that crosses chunks, and the end.
    for (offset, len) in [
        (0u64, 4096usize),
        (5_000_123, 70_000),
        (1_000_000, 6 * 1024 * 1024),
        (data.len() as u64 - 1000, 5000),
    ] {
        let got = client.read_range("docs", "movie.bin", offset, len).unwrap();
        let end = (offset as usize + len).min(data.len());
        assert_eq!(got, data[offset as usize..end], "offset {offset} len {len}");
    }
    // How far it is buffered: the parts held are in order and apart, inside the file, and the
    // network has brought at least what was read.
    let progress = client.range_progress("docs", "movie.bin").unwrap();
    assert_eq!(progress.size, data.len() as u64);
    assert!(progress.fetched > 0);
    assert!(!progress.held.is_empty());
    assert!(progress
        .held
        .iter()
        .all(|(a, b)| a < b && *b <= progress.size));
    assert!(progress.held.windows(2).all(|w| w[0].1 < w[1].0));
    assert!(client.range_progress("docs", "other.bin").is_none());
    // A player reading on from the start, a little at a time: the chunks ahead are fetched in the
    // background, and what it gets is the file.
    let mut played = Vec::new();
    while played.len() < data.len() {
        let got = client
            .read_range("docs", "movie.bin", played.len() as u64, 64 * 1024)
            .unwrap();
        assert!(!got.is_empty());
        played.extend_from_slice(&got);
    }
    assert_eq!(played, data);
    // Nothing past the end.
    assert!(client
        .read_range("docs", "movie.bin", data.len() as u64 + 10, 100)
        .unwrap()
        .is_empty());
    // A file that is not open yet is opened by the first read.
    alice
        .node
        .add_file("docs", "b.bin", std::io::Cursor::new(vec![7u8; 5000]))
        .unwrap();
    assert_eq!(
        client.read_range("docs", "b.bin", 4990, 100).unwrap(),
        vec![7u8; 10]
    );
}

#[test]
fn a_read_comes_from_every_member_that_has_the_chunks() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let bob = Member::new(&s.rt);
    let carol = Member::new(&s.rt);
    admit(&alice, &bob);
    admit(&alice, &carol);
    alice.node.peer_add(&bob.ticket()).unwrap();
    alice.node.peer_add(&carol.ticket()).unwrap();

    alice.node.create_space("docs").unwrap();
    let data = random(12 * 1024 * 1024, 7);
    alice
        .node
        .add_file("docs", "movie.bin", std::io::Cursor::new(data.clone()))
        .unwrap();
    // Alice replicates her space to both hosts.
    alice.node.sync_now().unwrap();

    let client = authorized(&s, &alice, "laptop");
    let mut out = Vec::new();
    let report = client.get("docs", "movie.bin", &mut out).unwrap();
    assert_eq!(out, data);
    assert_eq!(report.size, data.len() as u64);
    assert_eq!(report.peers_reached, 3, "alice, bob and carol");

    // The three members each served part of the file.
    let served = |device: String| {
        report
            .shares
            .iter()
            .find(|share| share.device == device)
            .map(|share| share.chunks)
            .unwrap_or(0)
    };
    for (who, device) in [
        ("alice", alice.device()),
        ("bob", bob.device()),
        ("carol", carol.device()),
    ] {
        assert!(served(device) > 0, "{who} served nothing: {report:?}");
    }
    assert_eq!(
        report.shares.iter().map(|s| s.chunks).sum::<usize>(),
        report.chunks
    );
    // The hosts' own counters agree: bytes really left bob's and carol's nodes.
    assert!(bob.node.limits_info().sent_bytes > 0);
    assert!(carol.node.limits_info().sent_bytes > 0);
}

#[test]
fn a_slow_member_serves_less_than_the_others() {
    use amana_node::schedule::{BandwidthPolicy, LimitSpec, RateSpec};
    let s = setup();
    let alice = Member::new(&s.rt);
    let bob = Member::new(&s.rt);
    let carol = Member::new(&s.rt);
    admit(&alice, &bob);
    admit(&alice, &carol);
    alice.node.peer_add(&bob.ticket()).unwrap();
    alice.node.peer_add(&carol.ticket()).unwrap();
    alice.node.create_space("docs").unwrap();
    let data = random(16 * 1024 * 1024, 13);
    alice
        .node
        .add_file("docs", "movie.bin", std::io::Cursor::new(data.clone()))
        .unwrap();
    alice.node.sync_now().unwrap();
    let client = authorized(&s, &alice, "laptop");
    // Alice is on a poor line; bob and carol are not limited.
    alice
        .node
        .limits_set(BandwidthPolicy {
            default: Some(LimitSpec {
                up: RateSpec::Limited {
                    bytes_per_sec: 512 * 1024,
                },
                down: RateSpec::Unlimited,
            }),
            ..BandwidthPolicy::default()
        })
        .unwrap();

    let mut out = Vec::new();
    let report = client.get("docs", "movie.bin", &mut out).unwrap();
    assert_eq!(out, data);
    let bytes = |device: String| {
        report
            .shares
            .iter()
            .find(|share| share.device == device)
            .map_or(0, |share| share.bytes)
    };
    let (slow, fast) = (
        bytes(alice.device()),
        bytes(bob.device()) + bytes(carol.device()),
    );
    assert!(
        slow * 3 < fast,
        "the slow member served {slow} bytes against {fast} for the others: {report:?}"
    );
}

#[test]
fn a_read_survives_a_member_going_offline() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let bob = Member::new(&s.rt);
    let carol = Member::new(&s.rt);
    admit(&alice, &bob);
    admit(&alice, &carol);
    alice.node.peer_add(&bob.ticket()).unwrap();
    alice.node.peer_add(&carol.ticket()).unwrap();
    alice.node.create_space("docs").unwrap();
    let data = random(8 * 1024 * 1024, 9);
    alice
        .node
        .add_file("docs", "a.bin", std::io::Cursor::new(data.clone()))
        .unwrap();
    alice.node.sync_now().unwrap();

    let bob_device = bob.device();
    bob.node.stop_network();
    std::thread::sleep(Duration::from_millis(200));

    let client = authorized(&s, &alice, "laptop");
    let mut out = Vec::new();
    let report = client.get("docs", "a.bin", &mut out).unwrap();
    assert_eq!(out, data);
    assert!(
        report.shares.iter().all(|share| share.device != bob_device),
        "{report:?}"
    );
    assert!(report.shares.len() >= 2, "{report:?}");
}

#[test]
fn a_client_cannot_read_a_file_that_does_not_exist() {
    let s = setup();
    let alice = Member::new(&s.rt);
    alice.node.create_space("docs").unwrap();
    let client = authorized(&s, &alice, "laptop");
    let mut out = Vec::new();
    assert!(client.get("docs", "missing.txt", &mut out).is_err());
    assert!(out.is_empty());
}

#[test]
fn folders_can_be_made_and_things_renamed_or_moved() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let client = authorized(&s, &alice, "laptop");
    client.space_create("docs").unwrap();

    client.mkdir("docs", "trips/2026").unwrap();
    let trips = client.ls("docs", "trips").unwrap();
    assert_eq!(
        (trips[0].name.as_str(), trips[0].kind.as_str()),
        ("2026", "dir")
    );
    assert!(client.mkdir("docs", "trips").is_err(), "already there");

    let data = random(200_000, 3);
    client
        .put("docs", "inbox/a.bin", std::io::Cursor::new(data.clone()))
        .unwrap();
    client
        .mv("docs", "inbox/a.bin", "trips/2026/b.bin")
        .unwrap();
    client.mv("docs", "trips", "journeys").unwrap();

    // The move does not touch the content, and the node reads it at the new place.
    let mut seen = Vec::new();
    client
        .get("docs", "journeys/2026/b.bin", &mut seen)
        .unwrap();
    assert_eq!(seen, data);
    assert!(client.get("docs", "inbox/a.bin", &mut Vec::new()).is_err());

    // Nothing is replaced and nothing loops.
    client
        .put("docs", "x", std::io::Cursor::new(b"1".to_vec()))
        .unwrap();
    client
        .put("docs", "y", std::io::Cursor::new(b"2".to_vec()))
        .unwrap();
    assert!(client.mv("docs", "x", "y").is_err());
    assert!(client.mv("docs", "journeys", "journeys/inside").is_err());
}

#[test]
fn the_tree_lists_every_file_of_every_folder_with_its_content_hash() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let client = authorized(&s, &alice, "phone");
    client.space_create("photos").unwrap();
    for (path, body) in [("a.jpg", "1"), ("2026/05/b.jpg", "22"), ("2026/c.jpg", "1")] {
        client
            .put(
                "photos",
                path,
                std::io::Cursor::new(body.as_bytes().to_vec()),
            )
            .unwrap();
    }
    client.mkdir("photos", "empty").unwrap();

    let tree = client.tree("photos").unwrap();
    let paths: Vec<&str> = tree.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        ["2026/05/b.jpg", "2026/c.jpg", "a.jpg"],
        "no folders"
    );
    assert_eq!(tree[1].content_hash, tree[2].content_hash, "same content");
    assert_ne!(tree[0].content_hash, tree[2].content_hash);
    assert_eq!(tree[0].size, 2);
    assert!(client.tree("nope").is_err());
}

/// A thin client reading a file held by three members at 1, 3 and 3 MiB/s gets about 7 MiB/s, not
/// the 1 MiB/s of the slowest. Prints the figures (`--nocapture`) so that the history can be
/// followed.
#[test]
fn a_client_reads_from_three_members_at_the_sum_of_their_speeds() {
    use amana_node::schedule::{BandwidthPolicy, LimitSpec, RateSpec};
    const MIB: u64 = 1024 * 1024;
    let cap = |node: &Node, rate: u64| {
        node.limits_set(BandwidthPolicy {
            default: Some(LimitSpec {
                up: RateSpec::Limited {
                    bytes_per_sec: rate,
                },
                down: RateSpec::Unlimited,
            }),
            ..BandwidthPolicy::default()
        })
        .unwrap();
    };
    let s = setup();
    let alice = Member::new(&s.rt);
    let bob = Member::new(&s.rt);
    let carol = Member::new(&s.rt);
    admit(&alice, &bob);
    admit(&alice, &carol);
    alice.node.peer_add(&bob.ticket()).unwrap();
    alice.node.peer_add(&carol.ticket()).unwrap();
    alice.node.create_space("docs").unwrap();
    let data = random(12 * MIB as usize, 11);
    alice
        .node
        .add_file("docs", "big.bin", std::io::Cursor::new(data.clone()))
        .unwrap();
    alice.node.sync_now().unwrap();
    let client = authorized(&s, &alice, "laptop");
    cap(&alice.node, MIB);
    cap(&bob.node, 3 * MIB);
    cap(&carol.node, 3 * MIB);

    let started = std::time::Instant::now();
    let mut out = Vec::new();
    let report = client.get("docs", "big.bin", &mut out).unwrap();
    let took = started.elapsed();
    assert_eq!(out, data);
    let by = |device: String| {
        report
            .shares
            .iter()
            .find(|share| share.device == device)
            .map_or(0.0, |share| share.bytes as f64 / MIB as f64)
    };
    println!(
        "12 MiB in {:.2} s ({:.1} MiB/s); sent by alice (1 MiB/s) {:.1}, bob (3) {:.1}, carol (3) {:.1} MiB",
        took.as_secs_f64(),
        12.0 / took.as_secs_f64(),
        by(alice.device()),
        by(bob.device()),
        by(carol.device())
    );
    let alice_share = by(alice.device());
    // Alone, alice would need 12 s. The margin is wide because shared CI runners are slow; what
    // proves the members worked together is how the bytes were shared, just below.
    assert!(took < Duration::from_secs(11), "{took:?}");
    assert!(alice_share < 6.0, "alice sent {alice_share:.1} of 12 MiB");
    assert!(
        by(bob.device()) > 2.0 && by(carol.device()) > 2.0,
        "{report:?}"
    );
}

#[test]
fn a_pairing_code_connects_a_new_device_once() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let issued = alice.node.pair_create("admin", None).unwrap();
    let token = PairToken::parse(&issued.token).expect("a pairing token");
    assert_eq!(
        token.ticket,
        alice.ticket(),
        "the token carries the node's address"
    );

    // Without a code, the node still refuses a stranger, whatever it knows.
    let phone = key(&s, "phone");
    let client = Client::new(&token.ticket, &phone, ClientOptions::default()).unwrap();
    assert!(client.status().is_err());

    // A label that is refused does not use the code up.
    assert!(client.pair(&token.code, "").is_err());
    assert_eq!(client.pair(&token.code, "phone").unwrap(), "admin");
    assert_eq!(client.status().unwrap().spaces, 0);
    let clients = alice.node.remote_clients();
    assert_eq!(clients.len(), 1);
    assert_eq!(clients[0].label, "phone");

    // Single use: another device with the same code is refused, and so is the first one again.
    let tablet = key(&s, "tablet");
    let other = Client::new(&token.ticket, &tablet, ClientOptions::default()).unwrap();
    assert!(other.pair(&token.code, "tablet").is_err());
    assert!(client.pair(&token.code, "phone").is_err());
    assert_eq!(alice.node.remote_clients().len(), 1);
}

#[test]
fn without_a_waiting_code_a_stranger_can_try_but_gets_nothing() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let thief = key(&s, "thief");
    let client = Client::new(&alice.ticket(), &thief, ClientOptions::default()).unwrap();
    // Any key may knock (it could be logging in with a passphrase); a wrong code gets nothing...
    let err = client.pair("0000-0000-0000-0000-0000", "x").unwrap_err();
    assert!(matches!(err, ClientError::Remote(_)), "{err:?}");
    // ...and everything else is refused.
    assert!(matches!(client.status().unwrap_err(), ClientError::Refused));
    assert!(alice.node.remote_clients().is_empty());
}

#[test]
fn a_device_that_already_belongs_somewhere_cannot_pair_again() {
    let s = setup();
    let alice = Member::new(&s.rt);
    let client = authorized(&s, &alice, "laptop");
    let issued = alice.node.pair_create("admin", None).unwrap();
    let token = PairToken::parse(&issued.token).unwrap();
    assert!(client.pair(&token.code, "laptop-again").is_err());
    // The code was not used up by the refusal.
    let phone = key(&s, "phone");
    let phone = Client::new(&token.ticket, &phone, ClientOptions::default()).unwrap();
    assert_eq!(phone.pair(&token.code, "phone").unwrap(), "admin");
}

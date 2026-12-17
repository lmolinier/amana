//! Finding a member through the nodes themselves: no central rendezvous service.

mod support;

use std::{
    thread,
    time::{Duration, Instant},
};

use support::*;
use tokio::runtime::Runtime;

fn directory_node(rt: &Runtime, seeds: Vec<String>) -> Member {
    Member::with_options(rt, move |o| {
        o.serve_directory = true;
        o.directory_seeds = seeds;
    })
}

fn user(rt: &Runtime, seeds: Vec<String>) -> Member {
    Member::with_options(rt, move |o| o.directory_seeds = seeds)
}

fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !condition() {
        assert!(Instant::now() < deadline, "{what}: not within 15 s");
        thread::sleep(Duration::from_millis(50));
    }
}

fn published(m: &Member) -> bool {
    m.node
        .net_info()
        .unwrap()
        .directory
        .is_some_and(|d| d.last_published.is_some())
}

fn nodes_known(m: &Member) -> usize {
    m.node.net_info().unwrap().directory.map_or(0, |d| d.nodes)
}

#[test]
fn a_member_is_found_through_directory_nodes_and_files_flow_without_a_ticket() {
    let rt = Runtime::new().unwrap();
    let d1 = directory_node(&rt, vec![]);
    let (alice, bob) = (user(&rt, vec![d1.ticket()]), user(&rt, vec![d1.ticket()]));
    alice.node.found_community("Family").unwrap();
    admit(&alice, &bob);
    wait_for("alice publishes", || published(&alice));
    wait_for("bob publishes", || published(&bob));
    assert!(d1.node.net_info().unwrap().directory.unwrap().serving);

    alice.node.create_space("docs").unwrap();
    alice
        .node
        .add_file("docs", "a.txt", random(50_000, 4).as_slice())
        .unwrap();
    let grant = alice
        .node
        .share_space(
            "docs",
            &bob.node.identity_info().unwrap().member_token,
            false,
        )
        .unwrap();
    bob.node.accept_grant(&grant.token, Some("docs")).unwrap();

    let alice_id = alice.node.identity_info().unwrap().member_id;
    let peer = bob.node.peer_add_member(&alice_id).unwrap();
    assert!(peer.connected);
    assert_eq!(read(&bob.node, "docs", "a.txt").unwrap(), random(50_000, 4));
}

#[test]
fn a_directory_node_can_be_given_by_a_name_instead_of_an_address() {
    let rt = Runtime::new().unwrap();
    let d1 = directory_node(&rt, vec![]);
    let info = d1.node.net_info().unwrap();
    let port = info
        .addresses
        .iter()
        .find_map(|a| a.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok()))
        .expect("a listening port");
    let by_name = format!("{}@localhost:{port}", info.device);

    let alice = user(&rt, vec![by_name.clone()]);
    wait_for("alice publishes through the named node", || {
        published(&alice)
    });
    assert_eq!(nodes_known(&alice), 1);

    // Offered again (the daily refresh): still one node, not a duplicate.
    assert_eq!(alice.node.directory_add_nodes(&[by_name]), 0);
    assert_eq!(nodes_known(&alice), 1);
    // A malformed or unresolvable entry is ignored.
    let unknown = format!("{}@no-such-host.invalid:7653", info.device);
    assert_eq!(
        alice.node.directory_add_nodes(&[unknown, "zz@x:1".into()]),
        0
    );
}

#[test]
fn directory_nodes_spread_by_gossip_and_a_route_survives_the_loss_of_a_node() {
    let rt = Runtime::new().unwrap();
    let d2 = directory_node(&rt, vec![]);
    // d1 knows d2; the users only know d1.
    let d1 = directory_node(&rt, vec![d2.ticket()]);
    let (alice, bob) = (user(&rt, vec![d1.ticket()]), user(&rt, vec![d1.ticket()]));
    alice.node.found_community("Family").unwrap();
    admit(&alice, &bob);
    // Asking d1 for its nodes teaches them about d2 (and d1 itself).
    wait_for("alice learns the other node", || nodes_known(&alice) == 2);
    wait_for("bob learns the other node", || nodes_known(&bob) == 2);
    wait_for("alice publishes to both", || {
        alice
            .node
            .net_info()
            .unwrap()
            .directory
            .is_some_and(|d| d.copies == 2)
    });

    // The first node disappears: the second still holds Alice's route.
    drop(d1);
    let alice_id = alice.node.identity_info().unwrap().member_id;
    let peer = bob.node.peer_add_member(&alice_id).unwrap();
    assert!(peer.connected);
    assert_eq!(peer.member.as_deref(), Some(alice_id.as_str()));
}

#[test]
fn a_stranger_is_found_but_trust_still_comes_from_the_community() {
    let rt = Runtime::new().unwrap();
    let d1 = directory_node(&rt, vec![]);
    let (alice, stranger) = (user(&rt, vec![d1.ticket()]), user(&rt, vec![d1.ticket()]));
    alice.node.found_community("Family").unwrap();
    wait_for("both publish", || published(&alice) && published(&stranger));
    let id = stranger.node.identity_info().unwrap().member_id;
    let err = alice.node.peer_add_member(&id).unwrap_err();
    assert!(matches!(err, amana_node::NodeError::Network(_)), "{err}");
    assert!(alice.node.net_info().unwrap().peers.is_empty());
}

#[test]
fn a_node_that_does_not_serve_the_directory_refuses_it() {
    let rt = Runtime::new().unwrap();
    let plain = user(&rt, vec![]);
    let alice = user(&rt, vec![plain.ticket()]);
    // The only node Alice knows does not serve: nothing can be published.
    let err = alice.node.rendezvous_publish().unwrap_err();
    assert!(matches!(err, amana_node::NodeError::Network(_)), "{err}");
    assert!(!plain.node.net_info().unwrap().directory.unwrap().serving);
}

static BOOTSTRAP_REPORTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[test]
fn the_cached_bootstrap_list_gives_directory_nodes_even_when_it_cannot_be_fetched() {
    use amana_bootstrap::{sign, Source};
    use amana_crypto::SigningKey;
    use amana_node::BootstrapOptions;
    use amana_shared_kernel::{Clock, SystemClock};

    let rt = Runtime::new().unwrap();
    let d1 = directory_node(&rt, vec![]);
    let key = SigningKey::generate();
    let cache = tempfile::tempdir().unwrap();
    let path = cache.path().join("bootstrap-list.json");
    let list = sign(
        Source {
            directory_nodes: vec![d1.ticket()],
            relays: vec![],
        },
        &key,
        SystemClock.now().as_secs(),
        Duration::from_secs(3600),
    )
    .unwrap();
    std::fs::write(&path, serde_json::to_vec(&list).unwrap()).unwrap();

    let options = BootstrapOptions {
        // Nobody listens there: the fetch fails at once, the cache still serves.
        url: "http://127.0.0.1:9/bootstrap.json".into(),
        key: key.verifying_key(),
        cache: path,
        report: |message| BOOTSTRAP_REPORTS.lock().unwrap().push(message.to_string()),
    };
    let alice = user_with_bootstrap(&rt, options);
    assert_eq!(nodes_known(&alice), 1, "the cached directory node is known");
    // The refresh thread falls back on the cache too: the list is reported as a new one.
    wait_for("the list is reported", || {
        BOOTSTRAP_REPORTS
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.starts_with("bootstrap list"))
    });
}

fn user_with_bootstrap(rt: &Runtime, options: amana_node::BootstrapOptions) -> Member {
    Member::with_options(rt, move |o| o.bootstrap = Some(options))
}

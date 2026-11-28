//! NAT traversal: relay fallback, then direct link (hole punching).
//!
//! Honest limitation: these tests run on the local machine. They prove the mechanics (relay,
//! switch to direct, tolerance to relay failure), not the behavior against real NATs
//! (symmetric, CGNAT), which cannot be simulated here.

mod common;

use std::time::{Duration, Instant};

use amana_net::{EndpointAddr, NetError, Network, PathKind, Peer, RelaySettings, Timeouts};
use amana_storage::ChunkStore;
use common::{blob, local_relay, FakeNode};

fn relay_only_addr(server: &Network, url: &str) -> EndpointAddr {
    EndpointAddr::new(server.addr().id).with_relay_url(url.parse().unwrap())
}

async fn wait_for_path(peer: &Peer, wanted: PathKind, max: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < max {
        if peer.path_kind() == wanted {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// Two nodes with NO direct path (one on IPv4, the other on IPv6): only the relay connects
/// them. The transfer must work, and the path must be the relay.
#[tokio::test(flavor = "multi_thread")]
async fn relay_connects_nodes_without_direct_path() {
    let (relay, url) = local_relay().await;
    let alice = FakeNode::with_quota(64 * 1024 * 1024);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let net_a = alice
        .start_relayed(false, Timeouts::default(), RelaySettings::new(&url))
        .await;
    let net_b = bob
        .start_relayed(true, Timeouts::default(), RelaySettings::new(&url))
        .await;

    // Alice's ticket contains the relay URL: that is all Bob receives.
    let ticket = net_a.addr();
    assert!(ticket.relay_urls().next().is_some(), "ticket without relay");
    let addr =
        EndpointAddr::new(ticket.id).with_relay_url(ticket.relay_urls().next().unwrap().clone());
    let peer = net_b
        .connect(addr)
        .await
        .expect("connection through the relay");
    assert_eq!(peer.path_kind(), PathKind::Relay);

    let data = blob(3 * 1024 * 1024, 7);
    let id = alice.chunks.put_bytes(&data).unwrap();
    let got = peer.get_chunk(&id).await.expect("read").unwrap();
    assert_eq!(got, data);

    let up = blob(2 * 1024 * 1024, 8);
    let up_id = amana_storage::ChunkId::of(&up);
    peer.put_chunk(up_id, &up).await.expect("upload");
    assert_eq!(alice.chunks.get(&up_id).unwrap(), up);
    assert_eq!(peer.path_kind(), PathKind::Relay, "still the relay");

    net_a.shutdown().await;
    net_b.shutdown().await;
    relay.shutdown().await.unwrap();
}

/// Connection started through the relay alone, then hole punching: the path becomes direct and
/// the link survives the relay shutting down.
#[tokio::test(flavor = "multi_thread")]
async fn relay_upgrades_to_direct_and_survives_relay_loss() {
    let (relay, url) = local_relay().await;
    let alice = FakeNode::with_quota(64 * 1024 * 1024);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let net_a = alice
        .start_relayed(false, Timeouts::default(), RelaySettings::new(&url))
        .await;
    let net_b = bob
        .start_relayed(false, Timeouts::default(), RelaySettings::new(&url))
        .await;

    let peer = net_b
        .connect(relay_only_addr(&net_a, &url))
        .await
        .expect("connection");
    assert!(
        wait_for_path(&peer, PathKind::Direct, Duration::from_secs(20)).await,
        "hole punching did not establish a direct path (path: {:?})",
        peer.path_kind()
    );

    relay.shutdown().await.unwrap();
    let data = blob(2 * 1024 * 1024, 9);
    let id = alice.chunks.put_bytes(&data).unwrap();
    let got = peer.get_chunk(&id).await.expect("read without relay");
    assert_eq!(got.as_deref(), Some(data.as_slice()));
    assert_eq!(peer.path_kind(), PathKind::Direct);

    net_a.shutdown().await;
    net_b.shutdown().await;
}

/// An unreachable relay must not prevent starting up or reaching a peer directly.
#[tokio::test(flavor = "multi_thread")]
async fn unreachable_relay_does_not_block_direct_connections() {
    let dead = "http://127.0.0.1:9"; // closed port
    let mut settings = RelaySettings::new(dead);
    settings.online_wait = Duration::from_millis(500);
    let alice = FakeNode::new();
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let t = Instant::now();
    let net_a = alice
        .start_relayed(false, Timeouts::default(), settings.clone())
        .await;
    let net_b = bob
        .start_relayed(false, Timeouts::default(), settings)
        .await;
    assert!(t.elapsed() < Duration::from_secs(10), "startup blocked");

    let peer = net_b
        .connect(net_a.addr())
        .await
        .expect("direct connection");
    assert_eq!(peer.path_kind(), PathKind::Direct);
    let data = blob(256 * 1024, 3);
    let id = alice.chunks.put_bytes(&data).unwrap();
    assert_eq!(peer.get_chunk(&id).await.unwrap().unwrap(), data);

    net_a.shutdown().await;
    net_b.shutdown().await;
}

/// Without a relay or reachable address, failure is clean and fast (no hang).
#[tokio::test(flavor = "multi_thread")]
async fn no_route_fails_cleanly() {
    let alice = FakeNode::new();
    let bob = FakeNode::new();
    let t = Timeouts {
        connect: Duration::from_secs(3),
        ..Timeouts::default()
    };
    let net_a = alice.start_with(t).await;
    let net_b = bob.start_v6(t).await;
    let addr = EndpointAddr::new(net_a.addr().id);
    let started = Instant::now();
    let r: Result<Peer, NetError> = net_b.connect(addr).await;
    assert!(r.is_err());
    assert!(started.elapsed() < Duration::from_secs(10));
    net_a.shutdown().await;
    net_b.shutdown().await;
}

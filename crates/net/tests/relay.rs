//! Traversée de NAT: repli par relais, puis liaison directe (perçage).
//!
//! Limite honnête: ces tests tournent sur la machine locale. Ils prouvent la mécanique (relais,
//! bascule vers le direct, tolérance à la panne du relais), pas le comportement face à de vrais
//! NAT (symétrique, CGNAT) qu'on ne peut pas simuler ici.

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

/// Deux nœuds qui n'ont AUCUN chemin direct (l'un en IPv4, l'autre en IPv6): seul le relais les
/// relie. Le transfert doit marcher, et le chemin doit être le relais.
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

    // Le billet d'Alice contient l'URL du relais: c'est tout ce que Bob reçoit.
    let ticket = net_a.addr();
    assert!(ticket.relay_urls().next().is_some(), "billet sans relais");
    let addr =
        EndpointAddr::new(ticket.id).with_relay_url(ticket.relay_urls().next().unwrap().clone());
    let peer = net_b.connect(addr).await.expect("connexion par le relais");
    assert_eq!(peer.path_kind(), PathKind::Relay);

    let data = blob(3 * 1024 * 1024, 7);
    let id = alice.chunks.put_bytes(&data).unwrap();
    let got = peer.get_chunk(&id).await.expect("lecture").unwrap();
    assert_eq!(got, data);

    let up = blob(2 * 1024 * 1024, 8);
    let up_id = amana_storage::ChunkId::of(&up);
    peer.put_chunk(up_id, &up).await.expect("dépôt");
    assert_eq!(alice.chunks.get(&up_id).unwrap(), up);
    assert_eq!(peer.path_kind(), PathKind::Relay, "toujours le relais");

    net_a.shutdown().await;
    net_b.shutdown().await;
    relay.shutdown().await.unwrap();
}

/// Connexion démarrée par le relais seul, puis perçage: le chemin passe en direct et la liaison
/// survit à l'arrêt du relais.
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
        .expect("connexion");
    assert!(
        wait_for_path(&peer, PathKind::Direct, Duration::from_secs(20)).await,
        "le perçage n'a pas établi de chemin direct (chemin: {:?})",
        peer.path_kind()
    );

    relay.shutdown().await.unwrap();
    let data = blob(2 * 1024 * 1024, 9);
    let id = alice.chunks.put_bytes(&data).unwrap();
    let got = peer.get_chunk(&id).await.expect("lecture sans relais");
    assert_eq!(got.as_deref(), Some(data.as_slice()));
    assert_eq!(peer.path_kind(), PathKind::Direct);

    net_a.shutdown().await;
    net_b.shutdown().await;
}

/// Un relais injoignable ne doit pas empêcher de démarrer ni de joindre un pair en direct.
#[tokio::test(flavor = "multi_thread")]
async fn unreachable_relay_does_not_block_direct_connections() {
    let dead = "http://127.0.0.1:9"; // port fermé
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
    assert!(t.elapsed() < Duration::from_secs(10), "démarrage bloqué");

    let peer = net_b
        .connect(net_a.addr())
        .await
        .expect("connexion directe");
    assert_eq!(peer.path_kind(), PathKind::Direct);
    let data = blob(256 * 1024, 3);
    let id = alice.chunks.put_bytes(&data).unwrap();
    assert_eq!(peer.get_chunk(&id).await.unwrap().unwrap(), data);

    net_a.shutdown().await;
    net_b.shutdown().await;
}

/// Sans relais ni adresse joignable, l'échec est net et rapide (pas de blocage).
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

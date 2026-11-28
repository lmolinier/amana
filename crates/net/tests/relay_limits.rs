//! Les limites du relais, mesurées: débit, adresses directes mortes, panne et reprise du relais.

mod common;

use std::time::{Duration, Instant};

use amana_net::{EndpointAddr, PartialChunk, PathKind, RelaySettings, Timeouts};
use amana_netsim::{Conditions, Proxy};
use amana_storage::ChunkStore;
use common::{blob, local_relay, local_relay_on, FakeNode};

fn quick() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(15),
        handshake: Duration::from_secs(10),
        stall: Duration::from_secs(10),
        idle: Duration::from_secs(5),
        keep_alive: Duration::from_secs(1),
    }
}

/// Débit par le relais comparé au direct, sur 16 Mio.
#[tokio::test(flavor = "multi_thread")]
async fn relay_throughput_vs_direct() {
    let (relay, url) = local_relay().await;
    let alice = FakeNode::with_quota(256 << 20);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let net_a = alice
        .start_relayed(false, Timeouts::default(), RelaySettings::new(&url))
        .await;
    let net_b = bob
        .start_relayed(true, Timeouts::default(), RelaySettings::new(&url))
        .await;
    let data = blob(16 << 20, 5);
    let id = alice.chunks.put_bytes(&data).unwrap();

    let via = EndpointAddr::new(net_a.addr().id).with_relay_url(url.parse().unwrap());
    let peer = net_b.connect(via).await.unwrap();
    assert_eq!(peer.path_kind(), PathKind::Relay);
    let t = Instant::now();
    let got = peer.get_chunk(&id).await.unwrap().unwrap();
    let relay_time = t.elapsed();
    assert_eq!(got, data);

    // Même chose en direct (deux nœuds IPv4, sans relais).
    let (c, d) = (FakeNode::new(), FakeNode::new());
    c.found_family(&[&d]);
    let (net_c, net_d) = (c.start().await, d.start().await);
    let id2 = c.chunks.put_bytes(&data).unwrap();
    let peer2 = net_d.connect(net_c.addr()).await.unwrap();
    let t = Instant::now();
    peer2.get_chunk(&id2).await.unwrap().unwrap();
    let direct_time = t.elapsed();
    println!(
        "16 Mio: relais {:.2} s ({:.1} Mio/s), direct {:.2} s ({:.1} Mio/s)",
        relay_time.as_secs_f64(),
        16.0 / relay_time.as_secs_f64(),
        direct_time.as_secs_f64(),
        16.0 / direct_time.as_secs_f64()
    );
    for n in [net_a, net_b, net_c, net_d] {
        n.shutdown().await;
    }
    relay.shutdown().await.unwrap();
}

/// Cas du NAT symétrique / CGNAT: les adresses directes publiées sont mortes (trou noir). La
/// connexion doit se faire quand même par le relais, sans attente démesurée.
#[tokio::test(flavor = "multi_thread")]
async fn dead_direct_addresses_fall_back_to_relay() {
    let (relay, url) = local_relay().await;
    let alice = FakeNode::with_quota(64 << 20);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let net_a = alice
        .start_relayed(false, quick(), RelaySettings::new(&url))
        .await;
    let net_b = bob
        .start_relayed(true, quick(), RelaySettings::new(&url))
        .await;

    // Le billet annonce une adresse publique qui ne répond pas (le NAT n'a rien ouvert).
    let dead = Proxy::start(([127, 0, 0, 1], 9).into(), Conditions::perfect(), 1)
        .await
        .unwrap();
    dead.blackhole(true);
    let addr = EndpointAddr::new(net_a.addr().id)
        .with_relay_url(url.parse().unwrap())
        .with_ip_addr(dead.addr());
    let t = Instant::now();
    let peer = net_b.connect(addr).await.expect("connexion");
    let connect_time = t.elapsed();
    println!("connexion malgré adresse morte: {connect_time:?}");
    assert!(connect_time < Duration::from_secs(10));
    assert_eq!(peer.path_kind(), PathKind::Relay);
    let data = blob(2 << 20, 6);
    let id = alice.chunks.put_bytes(&data).unwrap();
    assert_eq!(peer.get_chunk(&id).await.unwrap().unwrap(), data);
    net_a.shutdown().await;
    net_b.shutdown().await;
    relay.shutdown().await.unwrap();
}

/// Le relais tombe en plein transfert puis revient à la même adresse: le transfert reprend là
/// où il en était (reconnexion par le relais, reprise par morceaux).
#[tokio::test(flavor = "multi_thread")]
async fn relay_restart_mid_transfer_resumes() {
    let (relay, url) = local_relay().await;
    let port: u16 = url.rsplit(':').next().unwrap().parse().unwrap();
    let alice = FakeNode::with_quota(256 << 20);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let net_a = alice
        .start_relayed(false, quick(), RelaySettings::new(&url))
        .await;
    let net_b = bob
        .start_relayed(true, quick(), RelaySettings::new(&url))
        .await;
    let data = blob(24 << 20, 11);
    let id = alice.chunks.put_bytes(&data).unwrap();
    let via = EndpointAddr::new(net_a.addr().id).with_relay_url(url.parse().unwrap());
    let peer = net_b.connect(via.clone()).await.unwrap();
    assert_eq!(peer.path_kind(), PathKind::Relay);

    let mut partial = PartialChunk::new(id);
    let mut relay = Some(relay);
    let killer = {
        let r = relay.take().unwrap();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            r.shutdown().await.unwrap();
        })
    };
    let first = peer.resume_chunk(&mut partial).await;
    killer.await.unwrap();
    println!(
        "coupure du relais: premier essai {:?}, {} octets reçus",
        first.as_ref().map(|_| "terminé").map_err(|e| e.to_string()),
        partial.received()
    );
    let relay = local_relay_on(port).await;

    // Reconnexion (le relais est revenu) puis reprise.
    let mut done = first.unwrap_or(false);
    let before = partial.received();
    let mut attempts = 0;
    while !done && attempts < 10 {
        attempts += 1;
        tokio::time::sleep(Duration::from_secs(2)).await;
        if let Ok(p) = net_b.connect(via.clone()).await {
            done = p.resume_chunk(&mut partial).await.unwrap_or(false);
        }
    }
    assert!(
        done,
        "le transfert n'a pas repris après le retour du relais"
    );
    assert_eq!(partial.into_bytes().unwrap(), data);
    println!("repris après {attempts} tentative(s), depuis {before} octets");
    net_a.shutdown().await;
    net_b.shutdown().await;
    relay.shutdown().await.unwrap();
}

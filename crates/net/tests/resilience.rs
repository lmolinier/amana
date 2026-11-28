//! Le réseau dans de mauvaises conditions: perte, latence, débit faible, coupures.
//!
//! Chaque test fait passer de vrais nœuds par un [`Proxy`] qui dégrade le trafic UDP.
//!
//! **Le simulateur ne peut pas être contourné.** iroh découvre en parallèle des chemins directs et
//! s'en sert dès qu'il en connaît un, y compris après une reconnexion. Ici le serveur n'écoute
//! qu'en IPv4 et le client qu'en IPv6: ils ne peuvent se joindre que par la passerelle du
//! simulateur (`Proxy::bridge`). Un garde-fou vérifie en plus, après coup, que les octets du
//! transfert y sont bien passés.

mod common;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use amana_net::{EndpointAddr, NetError, Network, PartialChunk, Timeouts};
use amana_netsim::{Conditions, Proxy};
use amana_storage::{ChunkId, ChunkStore};
use common::{blob, FakeNode};

/// Une passerelle devant `server`, et l'adresse à donner au client pour passer par elle.
async fn via_proxy(server: &Network, conditions: Conditions, seed: u64) -> (Proxy, EndpointAddr) {
    let real = server.addr();
    let target = *real
        .ip_addrs()
        .find(|a| a.ip().is_loopback())
        .expect("adresse locale");
    let proxy = Proxy::bridge(target, conditions, seed).await.unwrap();
    let addr = EndpointAddr::new(real.id).with_ip_addr(proxy.addr());
    (proxy, addr)
}

fn assert_through_proxy_since(proxy: &Proxy, before: u64, useful: usize) {
    let seen = (proxy.stats().bytes - before) as usize;
    assert!(
        seen >= useful,
        "banc invalide: {seen} octets passés par le simulateur depuis la reconnexion (attendu ≥ {useful})"
    );
    // Et pas beaucoup plus: une reprise ne retransfère pas le début.
    assert!(
        seen < useful + useful / 2 + 512 * 1024,
        "{seen} octets échangés pour {useful} utiles: la reprise a retransféré ce qu'elle avait déjà"
    );
}

fn assert_through_proxy(proxy: &Proxy, at_least: usize) {
    let seen = proxy.stats().bytes as usize;
    assert!(
        seen >= at_least,
        "banc invalide: {seen} octets seulement sont passés par le simulateur (attendu ≥ {at_least}); le trafic l'a contourné"
    );
}

/// Délais courts: une connexion coupée est déclarée morte en 4 s au lieu de 30.
fn quick_death() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(8),
        handshake: Duration::from_secs(8),
        stall: Duration::from_secs(10),
        idle: Duration::from_secs(4),
        keep_alive: Duration::from_secs(1),
    }
}

struct Pair {
    alice: Arc<FakeNode>,
    net_a: Network,
    net_b: Network,
}

async fn pair_with(timeouts: Timeouts) -> Pair {
    let alice = FakeNode::with_quota(256 * 1024 * 1024);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    // Alice (serveur) en IPv4, Bob (client) en IPv6: seule la passerelle les relie.
    let (net_a, net_b) = (
        alice.start_with(timeouts).await,
        bob.start_v6(timeouts).await,
    );
    Pair {
        alice,
        net_a,
        net_b,
    }
}

impl Pair {
    async fn shutdown(self) {
        self.net_a.shutdown().await;
        self.net_b.shutdown().await;
    }
}

/// Télécharge puis dépose `size` octets à travers `conditions`. Renvoie les durées.
async fn round_trip_under(conditions: Conditions, size: usize, seed: u64) -> (Duration, Duration) {
    let p = pair_with(Timeouts::default()).await;
    let (proxy, addr) = via_proxy(&p.net_a, conditions, seed).await;
    let peer = p.net_b.connect(addr).await.expect("connexion");

    let down = blob(size, seed);
    let down_id = p.alice.chunks.put_bytes(&down).unwrap();
    let t = Instant::now();
    let got = peer.get_chunk(&down_id).await.expect("téléchargement");
    let down_time = t.elapsed();
    assert_eq!(got.as_deref(), Some(down.as_slice()));

    let up = blob(size, seed + 1);
    let up_id = ChunkId::of(&up);
    let t = Instant::now();
    peer.put_chunk(up_id, &up).await.expect("dépôt");
    let up_time = t.elapsed();
    assert_eq!(p.alice.chunks.get(&up_id).unwrap(), up);
    assert_through_proxy(&proxy, 2 * size);
    p.shutdown().await;
    (down_time, up_time)
}

// ----- Dégradations continues ---------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn survives_packet_loss() {
    for loss in [0.05, 0.20, 0.30] {
        let (down, up) = round_trip_under(Conditions::perfect().loss(loss), 512 * 1024, 7).await;
        eprintln!(
            "perte {:>2.0} % dans chaque sens, 512 Kio: descente {down:?}, montée {up:?}",
            loss * 100.0
        );
        assert!(down < Duration::from_secs(90) && up < Duration::from_secs(90));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_high_latency_and_jitter() {
    let conditions = Conditions::perfect()
        .latency(Duration::from_millis(250))
        .jitter(Duration::from_millis(100));
    let (down, up) = round_trip_under(conditions, 1024 * 1024, 11).await;
    eprintln!("latence 250 ms + gigue 100 ms, 1 Mio: descente {down:?}, montée {up:?}");
    assert!(down < Duration::from_secs(60) && up < Duration::from_secs(60));
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_a_slow_link() {
    // 256 Kio/s par sens, soit environ 2 Mbit/s.
    let conditions = Conditions::perfect()
        .bandwidth(256 * 1024)
        .queue_limit(Duration::from_secs(1))
        .latency(Duration::from_millis(40));
    let (down, up) = round_trip_under(conditions, 1024 * 1024, 13).await;
    eprintln!("débit 256 Kio/s, 1 Mio: descente {down:?}, montée {up:?}");
    // Le minimum théorique est de 4 s: on ne doit pas être loin.
    assert!(down < Duration::from_secs(20) && up < Duration::from_secs(20));
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_everything_at_once() {
    let conditions = Conditions::perfect()
        .loss(0.10)
        .latency(Duration::from_millis(80))
        .jitter(Duration::from_millis(60))
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1))
        .duplicate(0.05)
        .corrupt(0.02);
    let (down, up) = round_trip_under(conditions, 256 * 1024, 17).await;
    eprintln!("tout à la fois (10 % de perte, 320 ms d'A/R, 512 Kio/s, doublons, corruption), 256 Kio: descente {down:?}, montée {up:?}");
    assert!(down < Duration::from_secs(90) && up < Duration::from_secs(90));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_very_slow_but_steady_link_does_not_time_out() {
    // 48 Kio/s avec des délais de stagnation de 4 s: 1 Mio dure plus de 20 s, bien au-delà de
    // n'importe quel délai global de 4 s, mais des octets arrivent en continu.
    let timeouts = Timeouts {
        stall: Duration::from_secs(4),
        ..Timeouts::default()
    };
    let p = pair_with(timeouts).await;
    let conditions = Conditions::perfect()
        .bandwidth(48 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr) = via_proxy(&p.net_a, conditions, 23).await;
    let peer = p.net_b.connect(addr).await.unwrap();
    let data = blob(1024 * 1024, 23);
    let id = p.alice.chunks.put_bytes(&data).unwrap();
    let started = Instant::now();
    let got = peer
        .get_chunk(&id)
        .await
        .expect("un lien lent mais vivant ne doit pas échouer");
    let took = started.elapsed();
    eprintln!("1 Mio à 48 Kio/s avec une tolérance de 4 s: {took:?}");
    assert!(
        took > Duration::from_secs(15),
        "le banc doit avoir ralenti le transfert"
    );
    assert_eq!(got.unwrap(), data);
    assert_through_proxy(&proxy, data.len());
    p.shutdown().await;
}

// ----- Coupures -----------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_short_partition_during_a_transfer_is_ridden_out() {
    let p = pair_with(Timeouts::default()).await;
    // 512 Kio/s: 4 Mio prennent environ 8 s; une coupure de 4 s tombe en plein transfert.
    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr) = via_proxy(&p.net_a, conditions, 19).await;
    let peer = p.net_b.connect(addr).await.unwrap();
    let data = blob(4 * 1024 * 1024, 19);
    let id = p.alice.chunks.put_bytes(&data).unwrap();

    let proxy = Arc::new(proxy);
    let cutter = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2000)).await;
            proxy.blackhole(true);
            tokio::time::sleep(Duration::from_secs(4)).await;
            proxy.blackhole(false);
        })
    };
    let started = Instant::now();
    let got = peer
        .get_chunk(&id)
        .await
        .expect("le transfert doit survivre à la coupure");
    eprintln!(
        "coupure de 4 s en plein transfert de 4 Mio: terminé en {:?}",
        started.elapsed()
    );
    assert_eq!(got.unwrap(), data);
    cutter.await.unwrap();
    assert_through_proxy(&proxy, data.len());
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_link_fails_fast_and_a_new_connection_works_once_it_is_back() {
    let p = pair_with(quick_death()).await;
    let (proxy, addr) = via_proxy(&p.net_a, Conditions::perfect(), 29).await;
    let peer = p.net_b.connect(addr.clone()).await.unwrap();
    let data = blob(256 * 1024, 29);
    let id = p.alice.chunks.put_bytes(&data).unwrap();
    assert!(peer.get_chunk(&id).await.unwrap().is_some());

    // Coupure franche: la requête échoue en quelques secondes, elle ne pend pas.
    proxy.blackhole(true);
    let started = Instant::now();
    let err = peer.get_chunk(&id).await.unwrap_err();
    eprintln!("lien mort: échec en {:?} ({err})", started.elapsed());
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );

    // La connexion est déclarée morte; une fois le lien revenu, une nouvelle connexion marche.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !peer.is_open(),
        "la connexion coupée doit être déclarée morte"
    );
    proxy.blackhole(false);
    let again = p.net_b.connect(addr).await.expect("reconnexion");
    assert_eq!(again.get_chunk(&id).await.unwrap().unwrap(), data);
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_resumes_where_it_stopped_after_the_connection_died() {
    let p = pair_with(quick_death()).await;
    // 512 Kio/s: 4 Mio prennent environ 8 s.
    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr) = via_proxy(&p.net_a, conditions, 31).await;
    let proxy = Arc::new(proxy);
    let peer = p.net_b.connect(addr.clone()).await.unwrap();
    let data = blob(4 * 1024 * 1024, 31);
    let id = p.alice.chunks.put_bytes(&data).unwrap();

    // Coupure de 8 s (plus que le délai d'inactivité de 4 s) après 3 s de transfert.
    let cutter = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            proxy.blackhole(true);
            tokio::time::sleep(Duration::from_secs(8)).await;
            proxy.blackhole(false);
        })
    };
    let mut partial = PartialChunk::new(id);
    let err = peer
        .resume_chunk(&mut partial)
        .await
        .expect_err("la connexion doit mourir en plein transfert");
    let kept = partial.received();
    eprintln!(
        "coupure: {err}; {kept} octets déjà reçus sur {}",
        data.len()
    );
    assert!(kept > 0 && (kept as usize) < data.len(), "{kept}");

    // Le lien revient: nouvelle connexion, et on reprend sans tout retélécharger.
    cutter.await.unwrap();
    let mark = p.alice.range_log.lock().unwrap().len();
    let bytes_before = proxy.stats().bytes;
    let fresh = p.net_b.connect(addr).await.expect("reconnexion");
    assert!(fresh.resume_chunk(&mut partial).await.unwrap());
    assert_eq!(partial.into_bytes().unwrap(), data);
    // Le transfert repris est bien passé par le simulateur (aucun chemin direct possible).
    assert_through_proxy_since(&proxy, bytes_before, data.len() - kept as usize);

    // Preuve (indépendante du réseau): le serveur n'a été interrogé qu'à partir de l'octet
    // où l'on s'était arrêté, et a servi exactement ce qui manquait.
    let asked: Vec<(u64, usize)> = p.alice.range_log.lock().unwrap()[mark..].to_vec();
    let served: usize = asked.iter().map(|(_, len)| *len).sum();
    eprintln!(
        "reprise: première demande {:?}, soit {served} octets demandés pour les {} restants",
        asked.first(),
        data.len() as u64 - kept
    );
    assert_eq!(asked.first().map(|(o, _)| *o), Some(kept), "{asked:?}");
    assert!(asked.iter().all(|(o, _)| *o >= kept), "{asked:?}");
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_resumes_where_the_host_stopped() {
    let p = pair_with(quick_death()).await;
    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr) = via_proxy(&p.net_a, conditions, 37).await;
    let proxy = Arc::new(proxy);
    let peer = p.net_b.connect(addr.clone()).await.unwrap();
    let data = blob(4 * 1024 * 1024, 37);
    let id = ChunkId::of(&data);

    let cutter = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            proxy.blackhole(true);
            tokio::time::sleep(Duration::from_secs(8)).await;
            proxy.blackhole(false);
        })
    };
    let err = peer
        .put_chunk(id, &data)
        .await
        .expect_err("la connexion doit mourir en plein dépôt");
    let kept = p
        .alice
        .partials
        .lock()
        .unwrap()
        .values()
        .map(|v| v.len())
        .max()
        .unwrap_or(0);
    eprintln!(
        "coupure: {err}; l'hébergeur a déjà {kept} octets sur {}",
        data.len()
    );
    assert!(kept > 0 && kept < data.len(), "{kept}");
    assert!(
        p.alice.chunks.get(&id).is_err(),
        "un chunk incomplet ne doit jamais être servi comme hébergé"
    );

    cutter.await.unwrap();
    let mark = p.alice.put_log.lock().unwrap().len();
    let bytes_before = proxy.stats().bytes;
    let fresh = p.net_b.connect(addr).await.expect("reconnexion");
    assert!(
        fresh.put_chunk(id, &data).await.unwrap(),
        "le dépôt doit se terminer"
    );
    assert_eq!(p.alice.chunks.get(&id).unwrap(), data);
    assert_through_proxy_since(&proxy, bytes_before, data.len() - kept);

    // Preuve (indépendante du réseau): on sonde d'abord où en est l'hébergeur, puis on n'envoie
    // que la suite. Rien de ce qu'il avait déjà n'est renvoyé.
    let sent: Vec<(u64, usize)> = p.alice.put_log.lock().unwrap()[mark..].to_vec();
    let payload: usize = sent.iter().map(|(_, len)| *len).sum();
    eprintln!(
        "reprise: premières parts {:?}, soit {payload} octets pour les {} restants",
        &sent[..sent.len().min(2)],
        data.len() - kept
    );
    assert_eq!(sent.first(), Some(&(0, 0)), "sonde attendue: {sent:?}");
    assert!(
        sent[1..].iter().all(|(o, _)| *o as usize >= kept),
        "{sent:?}"
    );
    assert_eq!(payload, data.len() - kept);
    p.shutdown().await;
}

// ----- Pairs défaillants ou menteurs --------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_never_answers_times_out_instead_of_hanging() {
    let timeouts = Timeouts {
        stall: Duration::from_secs(2),
        ..Timeouts::default()
    };
    let p = pair_with(timeouts).await;
    let (_proxy, addr) = via_proxy(&p.net_a, Conditions::perfect(), 41).await;
    let peer = p.net_b.connect(addr).await.unwrap();
    let id = p.alice.chunks.put_bytes(&blob(64 * 1024, 41)).unwrap();

    // Le serveur est bloqué (disque en panne, par exemple): 8 s de traînée par morceau.
    p.alice
        .stall_ms
        .store(8_000, std::sync::atomic::Ordering::SeqCst);
    let started = Instant::now();
    let err = peer.get_chunk(&id).await.unwrap_err();
    assert!(matches!(err, NetError::Timeout), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );

    // La connexion reste saine: sans blocage, la même requête passe.
    p.alice
        .stall_ms
        .store(0, std::sync::atomic::Ordering::SeqCst);
    assert!(peer.get_chunk(&id).await.unwrap().is_some());
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_lies_about_the_bytes_is_caught_and_its_progress_discarded() {
    let p = pair_with(Timeouts::default()).await;
    let (_proxy, addr) = via_proxy(&p.net_a, Conditions::perfect(), 43).await;
    let peer = p.net_b.connect(addr).await.unwrap();
    let data = blob(1024 * 1024, 43);
    let id = p.alice.chunks.put_bytes(&data).unwrap();

    p.alice
        .corrupt_chunks
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut partial = PartialChunk::new(id);
    let err = peer.resume_chunk(&mut partial).await.unwrap_err();
    assert!(matches!(err, NetError::HashMismatch), "{err}");
    assert_eq!(
        partial.received(),
        0,
        "les octets douteux doivent être jetés"
    );
    assert!(partial.clone().into_bytes().is_none());

    // Un pair honnête prend le relais avec le même état de reprise.
    p.alice
        .corrupt_chunks
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(peer.resume_chunk(&mut partial).await.unwrap());
    assert_eq!(partial.into_bytes().unwrap(), data);
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_continues_with_another_peer_from_the_same_offset() {
    let (alice, bob, dave) = (FakeNode::new(), FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob, &dave]);
    let timeouts = quick_death();
    let (net_a, net_b, net_d) = (
        alice.start_with(timeouts).await,
        bob.start_v6(timeouts).await,
        dave.start_with(timeouts).await,
    );
    // Alice est joignable par un lien lent qui finit par être coupé; Dave par un lien normal.
    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr_a) = via_proxy(&net_a, conditions, 53).await;
    let proxy = Arc::new(proxy);
    // Dave est aussi en IPv4: Bob le joint par une passerelle, mais sans dégradation.
    let (_dave_bridge, addr_d) = via_proxy(&net_d, Conditions::perfect(), 54).await;
    let from_alice = net_b.connect(addr_a).await.unwrap();
    let from_dave = net_b.connect(addr_d).await.unwrap();

    let data = blob(4 * 1024 * 1024, 53);
    let id = alice.chunks.put_bytes(&data).unwrap();
    dave.chunks.put(id, &data).unwrap();

    let cutter = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            proxy.blackhole(true);
        })
    };
    let mut partial = PartialChunk::new(id);
    from_alice
        .resume_chunk(&mut partial)
        .await
        .expect_err("le lien d'Alice est coupé en plein transfert");
    cutter.await.unwrap();
    let kept = partial.received();
    eprintln!("Alice coupée après {kept} octets sur {}", data.len());
    assert!(kept > 0 && (kept as usize) < data.len());

    // Dave prend le relais, exactement là où Alice s'est arrêtée.
    assert!(from_dave.resume_chunk(&mut partial).await.unwrap());
    assert_eq!(partial.into_bytes().unwrap(), data);
    let asked: Vec<u64> = dave
        .range_log
        .lock()
        .unwrap()
        .iter()
        .map(|(o, _)| *o)
        .collect();
    assert_eq!(asked.first(), Some(&kept), "{asked:?}");
    assert!(
        asked.iter().all(|o| *o >= kept),
        "Dave n'a pas à resservir le début: {asked:?}"
    );
    net_a.shutdown().await;
    net_b.shutdown().await;
    net_d.shutdown().await;
}

/// Mesure comparative CUBIC / BBR (lente: à lancer à la main avec `--ignored --nocapture`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "mesure comparative, lente"]
async fn compare_congestion_controllers() {
    let scenarios: Vec<(&str, Conditions)> = vec![
        ("réseau local propre", Conditions::perfect()),
        (
            "ADSL propre: 1 Mio/s, 40 ms d'A/R",
            Conditions::perfect()
                .bandwidth(1024 * 1024)
                .latency(Duration::from_millis(20))
                .queue_limit(Duration::from_millis(300)),
        ),
        (
            "perte 2 %, 100 ms d'A/R",
            Conditions::perfect()
                .loss(0.02)
                .latency(Duration::from_millis(50)),
        ),
        (
            "perte 5 %, 100 ms d'A/R",
            Conditions::perfect()
                .loss(0.05)
                .latency(Duration::from_millis(50)),
        ),
        (
            "perte 10 %, 100 ms d'A/R",
            Conditions::perfect()
                .loss(0.10)
                .latency(Duration::from_millis(50)),
        ),
        (
            "mobile: 10 % de perte, 1 Mio/s, 100 ms d'A/R, gigue",
            Conditions::perfect()
                .loss(0.10)
                .bandwidth(1024 * 1024)
                .latency(Duration::from_millis(50))
                .jitter(Duration::from_millis(40))
                .queue_limit(Duration::from_millis(500)),
        ),
    ];
    for controller in ["cubic", "bbr"] {
        std::env::set_var("AMANA_TEST_CONGESTION", controller); // "cubic" force CUBIC, tout autre valeur: BBR
        eprintln!("== {controller}");
        for (name, conditions) in &scenarios {
            let mut times = Vec::new();
            for run in 0..3u64 {
                let (down, _) = round_trip_under(conditions.clone(), 1024 * 1024, 100 + run).await;
                times.push(down.as_secs_f64());
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            eprintln!(
                "   {name:<56} médiane {:>6.2} s  (min {:.2}, max {:.2})",
                times[1], times[0], times[2]
            );
        }
    }
}

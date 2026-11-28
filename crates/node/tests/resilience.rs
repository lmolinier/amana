//! Des nœuds complets sur un réseau dégradé: perte, latence, débit faible, coupures.
//!
//! Chaque nœud n'écoute que dans une famille d'adresses (IPv4 ou IPv6) et la passerelle du
//! simulateur les relie: aucun chemin direct n'existe, même après une reconnexion, donc le
//! trafic passe forcément par les conditions simulées. Un garde-fou vérifie quand même, après
//! coup, que les octets utiles y sont bien passés.

use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use amana_netsim::{Conditions, Proxy};
use amana_node::{KdfParams, NetOptions, Node, NodeError, Timeouts};
use tempfile::TempDir;
use tokio::runtime::Runtime;

const PASS: &str = "correct horse battery";

struct Member {
    node: Arc<Node>,
    _dir: TempDir,
}

/// Délais courts: une connexion coupée est déclarée morte en 4 s au lieu de 30.
fn quick() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(8),
        handshake: Duration::from_secs(8),
        stall: Duration::from_secs(10),
        idle: Duration::from_secs(4),
        keep_alive: Duration::from_secs(1),
    }
}

impl Member {
    fn new(rt: &Runtime, v6: bool, timeouts: Timeouts) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        let node = Arc::new(node);
        let listen: SocketAddr = if v6 { "[::1]:0" } else { "127.0.0.1:0" }.parse().unwrap();
        node.start_network(
            rt.handle().clone(),
            NetOptions {
                listen: vec![listen],
                auto_sync: false,
                timeouts,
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

    fn real_addr(&self) -> SocketAddr {
        // L'adresse locale, pas une adresse publique obtenue par redirection de port.
        self.node
            .net_info()
            .unwrap()
            .addresses
            .iter()
            .filter_map(|a| a.parse::<SocketAddr>().ok())
            .find(|a| a.ip().is_loopback())
            .expect("adresse de boucle locale")
    }

    fn fingerprint(&self) -> String {
        self.node.identity_info().unwrap().fingerprint
    }

    fn read(&self, space: &str, path: &str) -> Result<Vec<u8>, NodeError> {
        let mut out = Vec::new();
        self.node.read_file(space, path, &mut out)?;
        Ok(out)
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        self.node.stop_network();
    }
}

/// `from` joint `to` à travers une passerelle qui applique `conditions`.
fn link(rt: &Runtime, from: &Member, to: &Member, conditions: Conditions, seed: u64) -> Arc<Proxy> {
    let proxy = Arc::new(
        rt.block_on(Proxy::bridge(to.real_addr(), conditions, seed))
            .unwrap(),
    );
    from.node
        .peer_add_via(&to.ticket(), &[proxy.addr()])
        .expect("connexion à travers la passerelle");
    proxy
}

fn join_family(alice: &Member, bob: &Member) {
    alice.node.found_community("Famille").unwrap();
    let invite = alice.node.community_invite("Famille", 3600).unwrap();
    let started = bob.node.community_join(&invite.token).unwrap();
    let welcome = alice
        .node
        .community_admit("Famille", &started.token, &bob.fingerprint())
        .unwrap();
    bob.node.community_accept(&welcome.token).unwrap();
}

fn share(alice: &Member, bob: &Member, space: &str) {
    let grant = alice
        .node
        .share_space(
            space,
            &bob.node.identity_info().unwrap().member_token,
            false,
        )
        .unwrap();
    bob.node.accept_grant(&grant.token, Some(space)).unwrap();
}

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

/// Alice (IPv4) possède l'espace « docs » avec `file`, partagé avec Bob (IPv6).
fn world(rt: &Runtime, timeouts: Timeouts, file: &[u8]) -> (Member, Member) {
    let alice = Member::new(rt, false, timeouts);
    let bob = Member::new(rt, true, timeouts);
    join_family(&alice, &bob);
    alice.node.create_space("docs").unwrap();
    alice.node.add_file("docs", "gros.bin", file).unwrap();
    share(&alice, &bob, "docs");
    (alice, bob)
}

fn assert_through(proxy: &Proxy, at_least: usize) {
    let seen = proxy.stats().bytes as usize;
    assert!(
        seen >= at_least,
        "banc invalide: {seen} octets seulement sont passés par le simulateur (attendu ≥ {at_least})"
    );
}

#[test]
fn reading_a_shared_space_works_on_a_degraded_network() {
    let rt = Runtime::new().unwrap();
    // Plusieurs chunks. Ce cumul (10 % de perte, gigue, plafond de débit) plafonne le débit à
    // environ 30 s par Mio, quel que soit l'algorithme de congestion: on vérifie que la lecture
    // aboutit, correctement, et dans un délai raisonnable pour cette taille.
    let file = data(3 * 1024 * 1024 / 2, 5);
    let (_alice, bob) = world(&rt, Timeouts::default(), &file);
    let conditions = Conditions::perfect()
        .loss(0.10)
        .latency(Duration::from_millis(60))
        .jitter(Duration::from_millis(40))
        .bandwidth(1024 * 1024)
        .queue_limit(Duration::from_secs(1))
        .duplicate(0.02);
    let proxy = link(&rt, &bob, &_alice, conditions, 3);

    let started = Instant::now();
    assert_eq!(bob.read("docs", "gros.bin").unwrap(), file);
    eprintln!(
        "lecture de 1,5 Mio (10 % de perte, 120 ms d'A/R, 1 Mio/s): {:?}",
        started.elapsed()
    );
    assert!(started.elapsed() < Duration::from_secs(150));
    assert_through(&proxy, file.len());
}

#[test]
fn a_cut_in_the_middle_of_a_read_is_recovered_by_the_node() {
    let rt = Runtime::new().unwrap();
    let file = data(6 * 1024 * 1024, 7);
    let (alice, bob) = world(&rt, quick(), &file);
    // 512 Kio/s: 6 Mio prennent environ 12 s; la coupure de 8 s tombe en plein transfert.
    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let proxy = link(&rt, &bob, &alice, conditions, 11);
    let cutter = {
        let proxy = proxy.clone();
        rt.spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            proxy.blackhole(true);
            tokio::time::sleep(Duration::from_secs(8)).await;
            proxy.blackhole(false);
        })
    };

    let started = Instant::now();
    let got = bob
        .read("docs", "gros.bin")
        .expect("le nœud doit se remettre d'une coupure de 8 s en pleine lecture");
    eprintln!(
        "coupure de 8 s en pleine lecture de 6 Mio: terminé en {:?}",
        started.elapsed()
    );
    assert_eq!(got, file);
    rt.block_on(cutter).unwrap();
    assert_through(&proxy, file.len());
    // Pas de retéléchargement intégral: la reprise a conservé ce qui avait été reçu.
    assert!(
        (proxy.stats().bytes as usize) < file.len() * 2,
        "{} octets échangés pour {} utiles",
        proxy.stats().bytes,
        file.len()
    );
}

#[test]
fn a_cut_in_the_middle_of_a_replication_is_recovered_by_the_node() {
    let rt = Runtime::new().unwrap();
    let alice = Member::new(&rt, false, quick());
    let bob = Member::new(&rt, true, quick());
    join_family(&alice, &bob);
    alice.node.create_space("docs").unwrap();
    let file = data(6 * 1024 * 1024, 13);
    alice.node.add_file("docs", "gros.bin", &file[..]).unwrap();

    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let proxy = link(&rt, &alice, &bob, conditions, 17);
    let cutter = {
        let proxy = proxy.clone();
        rt.spawn(async move {
            tokio::time::sleep(Duration::from_secs(4)).await;
            proxy.blackhole(true);
            tokio::time::sleep(Duration::from_secs(8)).await;
            proxy.blackhole(false);
        })
    };

    let started = Instant::now();
    let mut attempts = 0;
    let report = loop {
        attempts += 1;
        let report = alice.node.sync_now().unwrap();
        eprintln!("synchronisation n° {attempts}: {report:?}");
        if report.replications.iter().all(|r| r.error.is_none()) || attempts >= 3 {
            break report;
        }
    };
    eprintln!(
        "coupure de 8 s en pleine réplication de 6 Mio: terminé en {:?} ({attempts} synchronisation(s))",
        started.elapsed()
    );
    rt.block_on(cutter).unwrap();
    assert!(
        report.replications.iter().all(|r| r.error.is_none()),
        "{report:?}"
    );
    let hosting = bob.node.hosting_info();
    assert!(
        hosting.owners.iter().any(|o| o.used >= file.len() as u64),
        "{hosting:?}"
    );
    assert_through(&proxy, file.len());
}

#[test]
fn a_flapping_link_still_converges() {
    let rt = Runtime::new().unwrap();
    let file = data(4 * 1024 * 1024, 19);
    let (alice, bob) = world(&rt, Timeouts::default(), &file);
    let conditions = Conditions::perfect()
        .loss(0.05)
        .bandwidth(768 * 1024)
        .queue_limit(Duration::from_secs(1));
    let proxy = link(&rt, &bob, &alice, conditions, 23);
    // Une coupure d'une seconde toutes les quatre secondes.
    let flapper = {
        let proxy = proxy.clone();
        rt.spawn(async move {
            for _ in 0..6 {
                tokio::time::sleep(Duration::from_secs(3)).await;
                proxy.blackhole(true);
                tokio::time::sleep(Duration::from_secs(1)).await;
                proxy.blackhole(false);
            }
        })
    };
    let started = Instant::now();
    assert_eq!(bob.read("docs", "gros.bin").unwrap(), file);
    eprintln!(
        "lien instable (coupure de 1 s toutes les 4 s, 5 % de perte), 4 Mio: {:?}",
        started.elapsed()
    );
    flapper.abort();
    assert_through(&proxy, file.len());
}

#[test]
fn a_very_slow_handshake_is_not_mistaken_for_an_unreachable_peer() {
    let rt = Runtime::new().unwrap();
    let file = data(200 * 1024, 29);
    let (alice, bob) = world(&rt, Timeouts::default(), &file);
    // 1,2 s dans chaque sens: 2,4 s d'aller-retour, comme un lien satellite.
    let conditions = Conditions::perfect()
        .latency(Duration::from_millis(1200))
        .jitter(Duration::from_millis(200));
    let started = Instant::now();
    let proxy = link(&rt, &bob, &alice, conditions, 31);
    eprintln!("connexion à 2,4 s d'aller-retour: {:?}", started.elapsed());
    let peers = bob.node.net_info().unwrap().peers;
    assert!(peers[0].connected);
    assert_eq!(bob.read("docs", "gros.bin").unwrap(), file);
    eprintln!(
        "lecture de 200 Kio à 2,4 s d'aller-retour: {:?}",
        started.elapsed()
    );
    assert_through(&proxy, file.len());
}

#[test]
fn an_unreachable_host_is_reported_quickly_and_does_not_break_the_others() {
    let rt = Runtime::new().unwrap();
    let alice = Member::new(&rt, false, quick());
    let bob = Member::new(&rt, true, quick());
    let carol = Member::new(&rt, false, quick());
    join_family(&alice, &bob);
    // Carole rejoint aussi la famille d'Alice.
    let invite = alice.node.community_invite("Famille", 3600).unwrap();
    let started = carol.node.community_join(&invite.token).unwrap();
    let welcome = alice
        .node
        .community_admit("Famille", &started.token, &carol.fingerprint())
        .unwrap();
    carol.node.community_accept(&welcome.token).unwrap();

    alice.node.create_space("docs").unwrap();
    alice
        .node
        .add_file("docs", "a.txt", &b"contenu"[..])
        .unwrap();
    let _to_bob = link(&rt, &alice, &bob, Conditions::perfect(), 37);
    alice.node.peer_add(&carol.ticket()).unwrap();
    bob.node.stop_network(); // Bob s'éteint

    let started = Instant::now();
    let report = alice.node.sync_now().unwrap();
    eprintln!(
        "synchronisation avec un hébergeur éteint: {:?}",
        started.elapsed()
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(report.unreachable.len(), 1, "{report:?}");
    // Carole, elle, reçoit bien la copie.
    assert!(
        report
            .replications
            .iter()
            .any(|r| r.error.is_none() && r.chunks_sent > 0),
        "{report:?}"
    );
    assert!(carol.node.hosting_info().owners.iter().any(|o| o.used > 0));
}

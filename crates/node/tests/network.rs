//! Des nœuds complets qui se parlent pour de vrai (QUIC sur la boucle locale): lecture à la
//! demande, hébergement croisé, quotas, révocation, hors-ligne.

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
    // Ordre des champs = ordre de destruction: le nœud s'arrête avant que son dossier disparaisse.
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

    /// Se connecte au pair donné.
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

/// Alice fonde « Famille » et y admet `joiner`.
fn join_family(alice: &Member, joiner: &Member) {
    if alice.node.communities().is_empty() {
        alice.node.found_community("Famille").unwrap();
    }
    let invite = alice.node.community_invite("Famille", 3600).unwrap();
    let started = joiner.node.community_join(&invite.token).unwrap();
    let welcome = alice
        .node
        .community_admit("Famille", &started.token, &joiner.fingerprint())
        .unwrap();
    joiner.node.community_accept(&welcome.token).unwrap();
}

/// Alice partage son espace `space` avec `reader` (qui l'enregistre sous `as_name`).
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

/// Données pseudo-aléatoires reproductibles.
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

// ----- Pairs ----------------------------------------------------------------------------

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

    // Carole n'est dans aucune communauté d'Alice: refusée.
    let err = carol.node.peer_add(&alice.ticket()).unwrap_err();
    assert!(matches!(err, NodeError::Network(_)), "{err}");
    assert!(carol.node.net_info().unwrap().peers.is_empty());

    // Entrées invalides.
    assert!(matches!(
        bob.node.peer_add(&bob.ticket()),
        Err(NodeError::Invalid(_))
    ));
    assert!(bob.node.peer_add("n'importe quoi").is_err());
    let wrong_kind = alice.node.community_invite("Famille", 3600).unwrap().token;
    let err = bob.node.peer_add(&wrong_kind).unwrap_err();
    assert!(err.to_string().contains("une invitation"), "{err}");

    // Retrait d'un pair.
    bob.node.peer_remove(&peer.device[..8]).unwrap();
    assert!(bob.node.net_info().unwrap().peers.is_empty());
    assert!(bob.node.peer_remove("zz").is_err());
}

// ----- Lecture à la demande -----------------------------------------------------------------

#[test]
fn a_shared_space_is_read_over_the_network_without_copying_anything() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    alice.node.create_space("photos").unwrap();
    let big = data(3 * 1024 * 1024, 5); // plusieurs chunks
    add(&alice.node, "photos", "2026/ete/gros.bin", &big);
    add(&alice.node, "photos", "2026/note.txt", b"bonjour");
    share(&alice, "photos", &bob, "photos-alice");
    bob.meets(&alice);

    // Bob n'a rien: ni versions, ni chunks. La lecture va les chercher.
    assert_eq!(bob.read("photos-alice", "2026/ete/gros.bin").unwrap(), big);
    assert_eq!(
        bob.read("photos-alice", "2026/note.txt").unwrap(),
        b"bonjour"
    );
    assert_eq!(bob.node.list("photos-alice", "2026").unwrap().len(), 2);
    assert_eq!(bob.node.history("photos-alice").unwrap().len(), 2);

    // Une nouvelle version d'Alice arrive à la lecture suivante.
    add(
        &alice.node,
        "photos",
        "2026/note.txt",
        b"bonjour, version 2",
    );
    assert_eq!(
        bob.read("photos-alice", "2026/note.txt").unwrap(),
        b"bonjour, version 2"
    );
    assert_eq!(bob.node.history("photos-alice").unwrap().len(), 3);

    // Lecture seule, même en réseau.
    assert!(matches!(
        bob.node.add_file("photos-alice", "intrus.txt", &b"x"[..]),
        Err(NodeError::Library(_))
    ));
}

#[test]
fn what_was_read_stays_available_when_the_owner_goes_offline() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    alice.node.create_space("photos").unwrap();
    add(&alice.node, "photos", "lu.txt", b"deja lu");
    share(&alice, "photos", &bob, "photos");
    bob.meets(&alice);
    assert_eq!(bob.read("photos", "lu.txt").unwrap(), b"deja lu");

    add(&alice.node, "photos", "nouveau.txt", b"jamais lu");
    alice.node.stop_network();

    // Ce que Bob a déjà récupéré reste lisible, sans réseau, et sa version ne recule pas.
    assert_eq!(bob.read("photos", "lu.txt").unwrap(), b"deja lu");
    assert_eq!(bob.node.history("photos").unwrap().len(), 1);
    // Ce qu'il n'a jamais vu est introuvable tant qu'aucun pair ne l'a.
    assert!(bob.read("photos", "nouveau.txt").is_err());
}

#[test]
fn a_reader_outside_the_community_reads_directly_from_the_owner_and_is_never_a_host() {
    let rt = Runtime::new().unwrap();
    let (alice, dave) = (Member::new(&rt), Member::new(&rt));
    alice.node.found_community("Famille").unwrap();
    alice.node.create_space("photos").unwrap();
    add(&alice.node, "photos", "a.txt", b"pour un ami");
    share(&alice, "photos", &dave, "chez-alice");

    // Dave n'est pas de la famille: il lit pourtant l'espace qu'on lui a partagé.
    dave.meets(&alice);
    assert_eq!(dave.read("chez-alice", "a.txt").unwrap(), b"pour un ami");

    // Alice peut le connaître, mais il n'est pas un hébergeur: rien ne lui est envoyé.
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
    add(&alice.node, "docs", "a/gros.bin", &big);
    add(&alice.node, "docs", "b/petit.txt", b"petit");
    share(&alice, "docs", &bob, "docs");
    bob.meets(&alice);

    let report = bob.node.pull_space("docs").unwrap();
    assert!(report.chunks_fetched >= 3, "{report:?}");
    // Deuxième fois: tout est déjà là.
    let again = bob.node.pull_space("docs").unwrap();
    assert_eq!(again.chunks_fetched, 0);

    alice.node.stop_network();
    assert_eq!(bob.read("docs", "a/gros.bin").unwrap(), big);
    assert_eq!(bob.read("docs", "b/petit.txt").unwrap(), b"petit");
}

// ----- Hébergement croisé -------------------------------------------------------------------

#[test]
fn a_host_serves_the_space_when_the_owner_is_offline_without_being_able_to_read_it() {
    let rt = Runtime::new().unwrap();
    let (alice, bob, carol) = (Member::new(&rt), Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    join_family(&alice, &carol);
    let marker = "MARQUEUR-CONFIDENTIEL-9876543210";
    alice.node.create_space("photos").unwrap();
    add(&alice.node, "photos", "prive/secret.txt", marker.as_bytes());
    add(
        &alice.node,
        "photos",
        "prive/gros.bin",
        &data(2 * 1024 * 1024, 3),
    );
    share(&alice, "photos", &carol, "photos-alice");

    // Alice connaît Bob et Carole: la synchronisation répartit ses données chez eux.
    alice.meets(&bob);
    alice.meets(&carol);
    let report = alice.node.sync_now().unwrap();
    assert_eq!(replicated_ok(&report), 2, "{report:?}");
    assert!(report
        .replications
        .iter()
        .all(|r| r.chunks_sent > 0 && r.heads_sent == 2));

    // Bob héberge pour Alice.
    let hosting = bob.node.hosting_info();
    assert_eq!(hosting.owners.len(), 1);
    assert_eq!(hosting.owners[0].member, alice.id());
    assert!(hosting.owners[0].used > 2 * 1024 * 1024);

    // Mais Bob ne peut rien lire: aucun espace, et aucun octet en clair sur son disque.
    assert!(bob.node.spaces().is_empty());
    for path in files_in(bob.data_dir()) {
        let bytes = fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(marker), "{}", path.display());
        assert!(!text.contains("secret.txt"), "{}", path.display());
        assert!(!text.contains("prive"), "{}", path.display());
    }

    // Alice s'éteint. Carole, qui ne connaît plus que Bob, lit depuis la copie de Bob.
    alice.node.stop_network();
    carol.meets(&bob);
    assert_eq!(
        carol.read("photos-alice", "prive/secret.txt").unwrap(),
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

    // Bob lit: il garde les chunks en cache, mais n'héberge encore rien pour Alice.
    assert_eq!(bob.read("docs", "a.bin").unwrap().len(), 600 * 1024);
    assert!(bob.node.hosting_info().owners.is_empty());

    // La réplication d'Alice envoie quand même tout: l'hébergement est un engagement, compté
    // dans le quota de Bob, pas un simple cache.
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

    // Rien n'a changé: rien à envoyer.
    let second = alice.node.sync_now().unwrap();
    assert!(second.replications.iter().all(|r| r.skipped), "{second:?}");

    // Un petit fichier de plus: seuls les nouveaux objets partent, pas le gros fichier.
    add(&alice.node, "docs", "petit.txt", b"petit");
    let third = alice.node.sync_now().unwrap();
    let sent = &third.replications[0];
    assert!(sent.error.is_none() && !sent.skipped, "{third:?}");
    assert!(sent.bytes_sent < 10_000, "{} octets", sent.bytes_sent);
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
    add(&alice.node, "docs", "a.txt", b"contenu");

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
    add(&alice.node, "docs", "gros.bin", &data(512 * 1024, 4));

    bob.node.set_hosting_quota(10_000); // trop petit pour 512 Kio
    let report = alice.node.sync_now().unwrap();
    let refused: Vec<_> = report
        .replications
        .iter()
        .filter(|r| r.error.as_deref().is_some_and(|e| e.contains("quota")))
        .collect();
    assert_eq!(refused.len(), 1, "{report:?}");
    // L'autre hébergeur a bien reçu les données.
    assert_eq!(replicated_ok(&report), 1, "{report:?}");
    assert!(bob
        .node
        .hosting_info()
        .owners
        .iter()
        .all(|o| o.used <= 10_000));
    assert_eq!(bob.node.hosting_info().quota, 10_000);
}

// ----- Révocation ---------------------------------------------------------------------------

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
    add(&alice.node, "docs", "a.txt", b"contenu");
    alice.node.sync_now().unwrap();
    assert!(!bob.node.hosting_info().owners.is_empty());

    // Alice retire Bob. Carole l'apprend en se synchronisant avec Alice.
    std::thread::sleep(Duration::from_millis(1100)); // la révocation doit être postérieure à l'admission
    alice
        .node
        .community_remove("Famille", &bob.id()[..8])
        .unwrap();
    let learned = carol.node.sync_now().unwrap();
    assert!(learned.rosters_applied >= 1, "{learned:?}");
    let members = carol.node.community_members("Famille").unwrap();
    assert!(
        members.iter().all(|m| m.member_id != bob.id()),
        "{members:?}"
    );

    // Bob est désormais refusé par Alice et par Carole.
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

// ----- Robustesse ---------------------------------------------------------------------------

#[test]
fn unreachable_peers_do_not_block_reads_or_sync() {
    let rt = Runtime::new().unwrap();
    let (alice, bob, carol) = (Member::new(&rt), Member::new(&rt), Member::new(&rt));
    join_family(&alice, &bob);
    join_family(&alice, &carol);
    alice.node.create_space("docs").unwrap();
    add(&alice.node, "docs", "a.txt", b"contenu");
    share(&alice, "docs", &bob, "docs");
    bob.meets(&carol);
    bob.meets(&alice);
    carol.node.stop_network(); // un pair connu, mais éteint

    // La première lecture n'attend le pair éteint qu'une fois, brièvement.
    let started = Instant::now();
    assert_eq!(bob.read("docs", "a.txt").unwrap(), b"contenu");
    assert!(
        started.elapsed() < Duration::from_secs(9),
        "lecture: {:?}",
        started.elapsed()
    );
    // Les suivantes l'ignorent d'emblée: il est mis de côté un moment.
    let started = Instant::now();
    assert_eq!(bob.read("docs", "a.txt").unwrap(), b"contenu");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "relecture: {:?}",
        started.elapsed()
    );
    // La synchronisation explicite, elle, retente et le signale.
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
            format!("fichier {i}").as_bytes(),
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
                assert_eq!(bytes, format!("fichier {i}").as_bytes());
            }
            tx.send("lectures bob").unwrap();
        });
        let tx = done.clone();
        scope.spawn(move || {
            for i in 5..10 {
                add(&alice.node, "docs", &format!("f{i}.txt"), b"nouveau");
            }
            tx.send("écritures alice").unwrap();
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
                .expect("interblocage: une tâche n'a pas terminé");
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
    add(&alice.node, "docs", "a.txt", b"sauvegarde automatique");

    // Sans aucune commande: l'écriture déclenche la réplication chez Bob.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if bob.node.hosting_info().owners.iter().any(|o| o.used > 0) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "la sauvegarde automatique n'a pas eu lieu"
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
    // Le « téléphone »: même identité (24 mots), autre appareil.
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

    // Aucune communauté en commun, mais c'est le même membre: confiance immédiate.
    let peer = phone.peer_add(&nas.ticket()).unwrap();
    assert!(peer.can_host);
    assert_eq!(peer.member.as_deref(), Some(nas.id().as_str()));
    // Les deux appareils ont des identités réseau distinctes.
    assert_ne!(
        phone.net_info().unwrap().device,
        nas.node.net_info().unwrap().device
    );
    phone.stop_network();
}

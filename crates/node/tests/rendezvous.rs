//! Retrouver un membre par le service de rendez-vous, sans échanger de billet.

mod support;

use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use amana_node::NodeError;
use amana_rendezvous::{serve, Config, Service, SqliteStore};
use amana_shared_kernel::SystemClock;
use support::*;
use tokio::runtime::Runtime;

struct Rendezvous {
    url: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Rendezvous {
    fn start(config: Config) -> Self {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            let rt = Runtime::new().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                addr_tx.send(listener.local_addr().unwrap()).unwrap();
                let service = Arc::new(Service::new(
                    Box::new(SqliteStore::in_memory().unwrap()),
                    Arc::new(SystemClock),
                    config,
                ));
                serve(listener, service, false, async {
                    let _ = rx.await;
                })
                .await
                .unwrap();
            });
        });
        Self {
            url: format!("http://{}", addr_rx.recv().unwrap()),
            stop: Some(tx),
            thread: Some(thread),
        }
    }
}

impl Drop for Rendezvous {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn member(rt: &Runtime, url: &str) -> Member {
    let url = url.to_string();
    Member::with_options(rt, move |o| o.rendezvous = Some(url))
}

fn wait_published(m: &Member) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while m
        .node
        .rendezvous_status()
        .and_then(|s| s.last_published)
        .is_none()
    {
        assert!(Instant::now() < deadline, "aucune publication en 10 s");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_member_is_found_by_identity_and_files_flow_without_any_ticket() {
    let rt = Runtime::new().unwrap();
    let server = Rendezvous::start(Config::default());
    let (alice, bob) = (member(&rt, &server.url), member(&rt, &server.url));
    alice.node.found_community("Famille").unwrap();
    admit(&alice, &bob);
    wait_published(&alice);
    wait_published(&bob);
    let status = alice.node.net_info().unwrap().rendezvous.unwrap();
    assert_eq!(status.url, server.url);
    assert!(status.last_error.is_none());

    alice.node.create_space("docs").unwrap();
    alice
        .node
        .add_file("docs", "a.txt", random(50_000, 2).as_slice())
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

    // Bob ne connaît d'Alice que son identité (la clé publique de son membre).
    let alice_id = alice.node.identity_info().unwrap().member_id;
    let peer = bob.node.peer_add_member(&alice_id).unwrap();
    assert!(peer.connected);
    assert_eq!(peer.member.as_deref(), Some(alice_id.as_str()));
    assert_eq!(read(&bob.node, "docs", "a.txt").unwrap(), random(50_000, 2));

    // Le jeton `amana-member:…` marche aussi.
    let token = alice.node.identity_info().unwrap().member_token;
    bob.node.peer_add_member(&token).unwrap();
}

#[test]
fn the_directory_gives_addresses_but_trust_still_comes_from_the_community() {
    let rt = Runtime::new().unwrap();
    let server = Rendezvous::start(Config::default());
    let (alice, stranger) = (member(&rt, &server.url), member(&rt, &server.url));
    alice.node.found_community("Famille").unwrap();
    wait_published(&alice);
    wait_published(&stranger);
    // L'étranger est dans l'annuaire, mais pas dans la communauté d'Alice: sa route est trouvée,
    // la connexion est refusée comme avec un billet.
    let id = stranger.node.identity_info().unwrap().member_id;
    let err = alice.node.peer_add_member(&id).unwrap_err();
    assert!(matches!(err, NodeError::Network(_)), "{err}");
    assert!(
        alice.node.net_info().unwrap().peers.is_empty(),
        "rien n'est enregistré"
    );
}

#[test]
fn clear_errors_for_unknown_members_bad_input_and_missing_service() {
    let rt = Runtime::new().unwrap();
    let server = Rendezvous::start(Config::default());
    let alice = member(&rt, &server.url);
    wait_published(&alice);
    // Membre jamais vu.
    let ghost = amana_identity::MemberSeed::generate().identity().id();
    let err = alice
        .node
        .peer_add_member(&ghost.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("aucune route récente"), "{err}");
    // Entrée illisible.
    let err = alice
        .node
        .peer_add_member("pas un membre")
        .unwrap_err()
        .to_string();
    assert!(err.contains("illisible"), "{err}");
    // Soi-même.
    let me = alice.node.identity_info().unwrap().member_id;
    assert!(alice.node.peer_add_member(&me).is_err());

    // Sans service configuré.
    let lonely = Member::new(&rt);
    let err = lonely.node.peer_add_member(&me).unwrap_err().to_string();
    assert!(err.contains("--rendezvous"), "{err}");
    assert!(lonely.node.net_info().unwrap().rendezvous.is_none());
    assert!(lonely.node.rendezvous_publish().is_err());
}

#[test]
fn an_unreachable_service_is_reported_and_never_breaks_the_node() {
    let rt = Runtime::new().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let (alice, bob) = (member(&rt, &url), member(&rt, &url));
    alice.node.found_community("Famille").unwrap();
    admit(&alice, &bob);
    // Le thread de publication essaie, échoue, et le dit.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = alice.node.net_info().unwrap().rendezvous.unwrap();
        if s.last_error.is_some() {
            assert!(s.last_published.is_none());
            break;
        }
        assert!(Instant::now() < deadline, "l'échec n'est pas signalé");
        thread::sleep(Duration::from_millis(50));
    }
    // Le reste fonctionne: les billets marchent comme avant.
    let peer = bob
        .node
        .peer_add(&alice.node.net_info().unwrap().ticket)
        .unwrap();
    assert!(peer.connected);
}

#[test]
fn a_private_directory_refuses_outsiders_and_the_node_says_why() {
    let rt = Runtime::new().unwrap();
    // Liste d'admission vide... sauf Alice: on ne connaît sa clé qu'après création du nœud, donc
    // on démarre le serveur avec une liste qui ne contient pas le nœud de test.
    let other = amana_identity::MemberSeed::generate().identity().id();
    let server = Rendezvous::start(Config {
        allow: Some(std::collections::HashSet::from([other])),
        ..Config::default()
    });
    let alice = member(&rt, &server.url);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = alice.node.net_info().unwrap().rendezvous.unwrap();
        if let Some(e) = s.last_error {
            assert!(e.contains("Forbidden") || e.contains("non admis"), "{e}");
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(50));
    }
}

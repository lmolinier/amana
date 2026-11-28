//! Client et serveur réels, par HTTP, sur la boucle locale.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use amana_identity::{DeviceIdentity, MemberIdentity, MemberSeed};
use amana_rendezvous::{serve, Config, Service, SqliteStore};
use amana_rendezvous_client::{Client, ClientError};
use amana_rendezvous_proto::{
    member_to_hex, seal, ErrorCode, LookupRequest, LookupResponse, Op, PublishRequest, Route,
};
use amana_shared_kernel::{Clock, SystemClock, Timestamp};

struct Server {
    addr: SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Server {
    fn start(config: Config, trust_proxy: bool) -> Self {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                addr_tx.send(listener.local_addr().unwrap()).unwrap();
                let service = Arc::new(Service::new(
                    Box::new(SqliteStore::in_memory().unwrap()),
                    Arc::new(SystemClock),
                    config,
                ));
                serve(listener, service, trust_proxy, async {
                    let _ = rx.await;
                })
                .await
                .unwrap();
            });
        });
        Self {
            addr: addr_rx.recv().unwrap(),
            stop: Some(tx),
            thread: Some(thread),
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn now() -> Timestamp {
    SystemClock.now()
}

fn person() -> MemberIdentity {
    MemberSeed::generate().identity()
}

fn route(member: &MemberIdentity, addr: &str) -> Route {
    let device = DeviceIdentity::generate();
    Route {
        cert: member
            .certify_device(device.id(), "nas", now(), None)
            .unwrap(),
        relay: Some("https://relay.example.org".into()),
        addrs: vec![addr.into()],
        published_at: now().as_secs(),
    }
}

/// POST brut, pour tester ce que le client n'enverrait jamais. `Err` si le serveur a coupé la
/// connexion avant la fin de l'envoi (il a le droit de refuser un corps démesuré sans le lire).
fn try_post(
    base: &str,
    path: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> Result<(u16, String), ureq::Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let mut req = agent
        .post(&format!("{base}{path}"))
        .header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut resp = req.send(body.as_bytes())?;
    let status = resp.status().as_u16();
    Ok((status, resp.body_mut().read_to_string().unwrap_or_default()))
}

fn post(base: &str, path: &str, body: &str, headers: &[(&str, &str)]) -> (u16, String) {
    try_post(base, path, body, headers).unwrap()
}

#[test]
fn publish_then_lookup_over_http() {
    let server = Server::start(Config::default(), false);
    let client = Client::new(&server.url());
    let (alice, bob) = (person(), person());
    let routes = vec![
        route(&alice, "203.0.113.7:7653"),
        route(&alice, "[2001:db8::7]:7653"),
    ];
    let r = client.publish(&alice, routes.clone(), now()).unwrap();
    assert_eq!((r.accepted, r.ttl_secs), (2, 900));
    client
        .publish(&bob, vec![route(&bob, "198.51.100.2:7653")], now())
        .unwrap();
    let mut found = client.lookup(&bob, &alice.id(), now()).unwrap();
    let mut expected = routes;
    found.sort_by_key(|r| r.cert.body.device);
    expected.sort_by_key(|r| r.cert.body.device);
    assert_eq!(found, expected);
    assert!(client
        .lookup(&bob, &person().id(), now())
        .unwrap()
        .is_empty());
}

#[test]
fn the_server_answers_errors_with_clear_codes() {
    let server = Server::start(Config::default(), false);
    let client = Client::new(&server.url());
    let (alice, stranger) = (person(), person());
    client
        .publish(&alice, vec![route(&alice, "1.1.1.1:1")], now())
        .unwrap();

    // Recherche par un inconnu.
    let err = client.lookup(&stranger, &alice.id(), now()).unwrap_err();
    assert!(
        matches!(&err, ClientError::Api(a) if a.code == ErrorCode::Forbidden),
        "{err}"
    );
    // Horloge fausse côté client.
    let skewed = Timestamp::from_secs(now().as_secs() - 3600);
    let err = client
        .publish(&alice, vec![route(&alice, "1.1.1.1:1")], skewed)
        .unwrap_err();
    assert!(
        matches!(&err, ClientError::Api(a) if a.code == ErrorCode::Unauthorized),
        "{err}"
    );
    // Route d'un autre membre.
    let err = client
        .publish(&stranger, vec![route(&alice, "1.1.1.1:1")], now())
        .unwrap_err();
    assert!(
        matches!(&err, ClientError::Api(a) if a.code == ErrorCode::Invalid),
        "{err}"
    );
}

#[test]
fn replays_malformed_and_oversized_requests_are_refused_over_http() {
    let server = Server::start(Config::default(), false);
    let alice = person();
    let env = seal(
        &alice,
        Op::Publish,
        &PublishRequest {
            routes: vec![route(&alice, "1.1.1.1:1")],
        },
        now(),
        [9; 16],
    );
    let json = serde_json::to_string(&env).unwrap();
    assert_eq!(post(&server.url(), "/v1/routes/publish", &json, &[]).0, 200);
    let (status, body) = post(&server.url(), "/v1/routes/publish", &json, &[]);
    assert_eq!(status, 401, "rejeu: {body}");
    assert!(body.contains("unauthorized"), "{body}");

    // JSON invalide, champ manquant, route inconnue, méthode inconnue.
    assert!(post(&server.url(), "/v1/routes/publish", "pas du json", &[]).0 >= 400);
    assert!(post(&server.url(), "/v1/routes/publish", "{}", &[]).0 >= 400);
    assert_eq!(post(&server.url(), "/v1/inconnue", "{}", &[]).0, 404);
    // Corps démesuré: refusé avant d'être lu en entier.
    let big = format!("{{\"member\":\"{}\"}}", "a".repeat(200_000));
    match try_post(&server.url(), "/v1/routes/lookup", &big, &[]) {
        Ok((status, _)) => assert_eq!(status, 413),
        // Le serveur a refusé sans tout lire et fermé la connexion: tout aussi correct.
        Err(e) => assert!(matches!(e, ureq::Error::Io(_)), "erreur inattendue: {e}"),
    }
    // L'état de santé répond.
    let mut resp = ureq::get(&format!("{}/healthz", server.url()))
        .call()
        .unwrap();
    assert_eq!(resp.body_mut().read_to_string().unwrap(), "ok");
}

#[test]
fn rate_limits_are_enforced_over_http_and_proxy_headers_are_ignored_unless_trusted() {
    let cfg = || Config {
        ip_rate_per_minute: 4,
        ..Config::default()
    };
    // Sans confiance dans le proxy: X-Forwarded-For est ignoré, l'adresse vue est 127.0.0.1.
    let server = Server::start(cfg(), false);
    let mut limited = false;
    for i in 0..8 {
        let ip = format!("10.0.0.{i}");
        if post(
            &server.url(),
            "/v1/routes/lookup",
            "{}",
            &[("x-forwarded-for", &ip)],
        )
        .0 == 429
        {
            limited = true;
        }
    }
    assert!(
        limited,
        "usurper une adresse ne doit pas contourner la limite"
    );
    drop(server);

    // Avec confiance: chaque client derrière le proxy a sa propre limite.
    let server = Server::start(cfg(), true);
    for i in 0..8 {
        let ip = format!("10.0.0.{i}");
        let (status, _) = post(
            &server.url(),
            "/v1/routes/lookup",
            "{}",
            &[("x-forwarded-for", &ip)],
        );
        assert_ne!(status, 429, "client {i} limité à tort");
    }
    let mut limited = false;
    for _ in 0..8 {
        if post(
            &server.url(),
            "/v1/routes/lookup",
            "{}",
            &[("x-forwarded-for", "10.9.9.9")],
        )
        .0 == 429
        {
            limited = true;
        }
    }
    assert!(limited);
}

#[test]
fn an_unreachable_server_is_a_clear_prompt_error() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let client = Client::new(&format!("http://127.0.0.1:{port}"));
    let alice = person();
    let t = Instant::now();
    let err = client
        .publish(&alice, vec![route(&alice, "1.1.1.1:1")], now())
        .unwrap_err();
    assert!(matches!(err, ClientError::Network(_)), "{err}");
    assert!(t.elapsed() < Duration::from_secs(5));
}

/// Un faux serveur qui renvoie ce qu'on lui dit, une seule fois.
fn fake_server(json: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 8192];
            let _ = s.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                json.len(),
                json
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });
    format!("http://{addr}")
}

#[test]
fn a_lying_server_cannot_make_the_client_accept_someone_elses_device() {
    let (alice, mallory, bob) = (person(), person(), person());
    let good = route(&alice, "1.1.1.1:1");
    let others = route(&mallory, "6.6.6.6:6"); // certificat d'un autre membre
    let mut forged = route(&alice, "2.2.2.2:2");
    forged.cert.body.name = "pirate".into(); // certificat altéré
    let expired = {
        let mut r = route(&alice, "3.3.3.3:3");
        let d = DeviceIdentity::generate();
        r.cert = alice
            .certify_device(d.id(), "vieux", Timestamp::from_secs(1), Some(10))
            .unwrap();
        r
    };
    let response = LookupResponse {
        routes: vec![others, forged, expired, good.clone()],
    };
    let url = fake_server(serde_json::to_string(&response).unwrap());
    let found = Client::new(&url).lookup(&bob, &alice.id(), now()).unwrap();
    assert_eq!(found, vec![good], "seule la route authentique survit");
}

#[test]
fn garbage_from_the_server_is_a_protocol_error_not_a_crash() {
    let bob = person();
    for body in ["pas du json", "{\"routes\": 5}", ""] {
        let url = fake_server(body.to_string());
        let err = Client::new(&url)
            .lookup(&bob, &person().id(), now())
            .unwrap_err();
        assert!(matches!(err, ClientError::Protocol(_)), "{body}: {err}");
    }
    let _ = (
        member_to_hex(&bob.id()),
        LookupRequest {
            member: String::new(),
        },
    );
}

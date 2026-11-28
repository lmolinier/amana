//! La politique du service, sans réseau: authentification, rejeu, admission, quotas, expiration.

use std::{collections::HashSet, net::IpAddr, sync::Arc, time::Duration};

use amana_identity::{DeviceIdentity, MemberIdentity, MemberSeed};
use amana_rendezvous::{Config, Service, SqliteStore};
use amana_rendezvous_proto::{
    member_to_hex, seal, Envelope, ErrorCode, LookupRequest, LookupResponse, Op, PublishRequest,
    Route, MAX_DEVICES, ROUTE_TTL_SECS,
};
use amana_shared_kernel::{Clock, FixedClock, Timestamp};

const T0: u64 = 2_000_000;

struct Rig {
    service: Service,
    clock: Arc<FixedClock>,
    next_nonce: std::cell::Cell<u64>,
}

fn rig(config: Config) -> Rig {
    let clock = Arc::new(FixedClock::new(Timestamp::from_secs(T0)));
    Rig {
        service: Service::new(
            Box::new(SqliteStore::in_memory().unwrap()),
            clock.clone(),
            config,
        ),
        clock,
        next_nonce: std::cell::Cell::new(1),
    }
}

impl Rig {
    fn nonce(&self) -> [u8; 16] {
        let n = self.next_nonce.get();
        self.next_nonce.set(n + 1);
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&n.to_le_bytes());
        out
    }

    fn now(&self) -> Timestamp {
        self.clock.now()
    }

    fn route(&self, member: &MemberIdentity, addr: &str) -> Route {
        let device = DeviceIdentity::generate();
        Route {
            cert: member
                .certify_device(device.id(), "nas", self.now(), None)
                .unwrap(),
            relay: Some("https://relay.example.org".into()),
            addrs: vec![addr.into()],
            published_at: self.now().as_secs(),
        }
    }

    fn publish_env(&self, member: &MemberIdentity, routes: Vec<Route>) -> Envelope {
        seal(
            member,
            Op::Publish,
            &PublishRequest { routes },
            self.now(),
            self.nonce(),
        )
    }

    fn lookup_env(&self, caller: &MemberIdentity, target: &MemberIdentity) -> Envelope {
        seal(
            caller,
            Op::Lookup,
            &LookupRequest {
                member: member_to_hex(&target.id()),
            },
            self.now(),
            self.nonce(),
        )
    }

    fn publish(&self, member: &MemberIdentity, addrs: &[&str]) -> Vec<Route> {
        let routes: Vec<Route> = addrs.iter().map(|a| self.route(member, a)).collect();
        self.service
            .publish(&self.publish_env(member, routes.clone()), None)
            .unwrap();
        routes
    }

    fn lookup(&self, caller: &MemberIdentity, target: &MemberIdentity) -> LookupResponse {
        self.service
            .lookup(&self.lookup_env(caller, target), None)
            .unwrap()
    }
}

fn person() -> MemberIdentity {
    MemberSeed::generate().identity()
}

fn code<T: std::fmt::Debug>(r: Result<T, amana_rendezvous_proto::ApiError>) -> ErrorCode {
    r.expect_err("devait échouer").code
}

#[test]
fn published_routes_can_be_found_by_another_known_member() {
    let rig = rig(Config::default());
    let (alice, bob) = (person(), person());
    let routes = rig.publish(&alice, &["203.0.113.7:7653"]);
    rig.publish(&bob, &["198.51.100.2:7653"]);
    let found = rig.lookup(&bob, &alice).routes;
    assert_eq!(found, routes);
    // Un membre inconnu de l'annuaire ne trouve rien (mais ne provoque pas d'erreur).
    assert!(rig.lookup(&alice, &person()).routes.is_empty());
}

#[test]
fn republishing_a_device_updates_it_and_the_members_other_devices_stay() {
    let rig = rig(Config::default());
    let (alice, bob) = (person(), person());
    rig.publish(&bob, &["198.51.100.2:1"]);
    // Le NAS et l'ordinateur d'Alice publient chacun la route de leur appareil.
    let nas = rig.route(&alice, "1.1.1.1:1");
    let laptop = rig.route(&alice, "2.2.2.2:2");
    for r in [&nas, &laptop] {
        rig.service
            .publish(&rig.publish_env(&alice, vec![r.clone()]), None)
            .unwrap();
    }
    assert_eq!(
        rig.lookup(&bob, &alice).routes.len(),
        2,
        "aucun n'écrase l'autre"
    );
    // Le NAS change d'adresse et republie: sa route est mise à jour, pas dupliquée.
    let mut moved = nas.clone();
    moved.addrs = vec!["9.9.9.9:9".into()];
    rig.service
        .publish(&rig.publish_env(&alice, vec![moved.clone()]), None)
        .unwrap();
    let found = rig.lookup(&bob, &alice).routes;
    assert_eq!(found.len(), 2);
    assert!(found.contains(&moved) && found.contains(&laptop) && !found.contains(&nas));
    // Un appareil qui ne republie plus disparaît à l'expiration, les autres restent.
    rig.clock.advance(ROUTE_TTL_SECS - 10);
    rig.service
        .publish(&rig.publish_env(&alice, vec![moved.clone()]), None)
        .unwrap();
    rig.publish(&bob, &["198.51.100.2:1"]);
    rig.clock.advance(20);
    assert_eq!(rig.lookup(&bob, &alice).routes, vec![moved]);
}

#[test]
fn a_member_cannot_advertise_more_devices_than_the_limit() {
    let rig = rig(Config::default());
    let alice = person();
    for i in 0..MAX_DEVICES {
        let r = rig.route(&alice, &format!("1.1.1.{i}:1"));
        rig.service
            .publish(&rig.publish_env(&alice, vec![r]), None)
            .unwrap();
    }
    let extra = rig.route(&alice, "7.7.7.7:7");
    let env = rig.publish_env(&alice, vec![extra]);
    assert_eq!(
        code(rig.service.publish(&env, None)),
        ErrorCode::QuotaExceeded
    );
    // Quand un appareil expire, la place revient.
    rig.clock.advance(ROUTE_TTL_SECS + 1);
    let extra = rig.route(&alice, "7.7.7.7:7");
    assert!(rig
        .service
        .publish(&rig.publish_env(&alice, vec![extra]), None)
        .is_ok());
}

#[test]
fn routes_expire_and_the_directory_forgets_silent_members() {
    let rig = rig(Config {
        forget_after: Duration::from_secs(1000),
        ..Config::default()
    });
    let (alice, bob) = (person(), person());
    rig.publish(&alice, &["1.1.1.1:1"]);
    rig.publish(&bob, &["2.2.2.2:2"]);
    assert_eq!(rig.service.stats(), (2, 2));
    rig.clock.advance(ROUTE_TTL_SECS + 1);
    // Expirée: plus servie, même avant le ménage.
    assert!(rig.lookup(&bob, &alice).routes.is_empty());
    // Bob republie, Alice se tait.
    rig.publish(&bob, &["2.2.2.2:2"]);
    rig.clock.advance(2000);
    rig.publish(&bob, &["2.2.2.2:2"]);
    let removed = rig.service.purge();
    assert!(removed >= 2, "{removed}");
    let (members, routes) = rig.service.stats();
    assert_eq!((members, routes), (1, 1), "Alice est oubliée, Bob reste");
}

#[test]
fn only_known_members_may_search_the_directory() {
    let rig = rig(Config::default());
    let (alice, stranger) = (person(), person());
    rig.publish(&alice, &["1.1.1.1:1"]);
    // Un inconnu qui n'a rien publié ne peut pas aspirer l'annuaire.
    let r = rig.service.lookup(&rig.lookup_env(&stranger, &alice), None);
    assert_eq!(code(r), ErrorCode::Forbidden);
    // Après avoir publié ses propres routes, oui.
    rig.publish(&stranger, &["9.9.9.9:9"]);
    assert_eq!(rig.lookup(&stranger, &alice).routes.len(), 1);
}

#[test]
fn a_private_server_admits_only_its_allowlist() {
    let (alice, bob, mallory) = (person(), person(), person());
    let rig = rig(Config {
        allow: Some(HashSet::from([alice.id(), bob.id()])),
        ..Config::default()
    });
    rig.publish(&alice, &["1.1.1.1:1"]);
    rig.publish(&bob, &["2.2.2.2:2"]);
    let env = rig.publish_env(&mallory, vec![rig.route(&mallory, "6.6.6.6:6")]);
    assert_eq!(code(rig.service.publish(&env, None)), ErrorCode::Forbidden);
    assert_eq!(
        code(rig.service.lookup(&rig.lookup_env(&mallory, &alice), None)),
        ErrorCode::Forbidden
    );
    assert_eq!(rig.lookup(&bob, &alice).routes.len(), 1);
}

#[test]
fn a_replayed_request_is_refused_but_a_fresh_one_is_fine() {
    let rig = rig(Config::default());
    let alice = person();
    let env = rig.publish_env(&alice, vec![rig.route(&alice, "1.1.1.1:1")]);
    assert!(rig.service.publish(&env, None).is_ok());
    assert_eq!(
        code(rig.service.publish(&env, None)),
        ErrorCode::Unauthorized,
        "rejeu"
    );
    assert!(rig
        .service
        .publish(
            &rig.publish_env(&alice, vec![rig.route(&alice, "1.1.1.1:1")]),
            None
        )
        .is_ok());
}

#[test]
fn forged_stale_and_cross_member_requests_are_refused() {
    let rig = rig(Config::default());
    let (alice, mallory) = (person(), person());
    // Signature d'un autre membre sous l'identité d'Alice.
    let mut env = rig.publish_env(&mallory, vec![rig.route(&mallory, "6.6.6.6:6")]);
    env.member = member_to_hex(&alice.id());
    assert_eq!(
        code(rig.service.publish(&env, None)),
        ErrorCode::Unauthorized
    );
    // Horloge trop décalée.
    let old = seal(
        &alice,
        Op::Publish,
        &PublishRequest {
            routes: vec![rig.route(&alice, "1.1.1.1:1")],
        },
        Timestamp::from_secs(T0 - 1000),
        rig.nonce(),
    );
    assert_eq!(
        code(rig.service.publish(&old, None)),
        ErrorCode::Unauthorized
    );
    // Une publication ne peut pas servir de recherche (et inversement).
    let publish = rig.publish_env(&alice, vec![rig.route(&alice, "1.1.1.1:1")]);
    assert_eq!(
        code(rig.service.lookup(&publish, None)),
        ErrorCode::Unauthorized
    );
    // Mallory publie une route avec le certificat d'Alice: refusé (elle ne l'a pas signé).
    let stolen = rig.route(&alice, "1.1.1.1:1");
    let env = rig.publish_env(&mallory, vec![stolen]);
    assert_eq!(code(rig.service.publish(&env, None)), ErrorCode::Invalid);
    assert_eq!(rig.service.stats(), (0, 0), "rien n'a été enregistré");
}

#[test]
fn route_sets_are_bounded_and_devices_are_unique() {
    let rig = rig(Config::default());
    let alice = person();
    let empty = rig.publish_env(&alice, vec![]);
    assert_eq!(code(rig.service.publish(&empty, None)), ErrorCode::Invalid);
    let many: Vec<Route> = (0..=MAX_DEVICES)
        .map(|i| rig.route(&alice, &format!("1.1.1.{i}:1")))
        .collect();
    let env = rig.publish_env(&alice, many);
    assert_eq!(code(rig.service.publish(&env, None)), ErrorCode::Invalid);
    let one = rig.route(&alice, "1.1.1.1:1");
    let env = rig.publish_env(&alice, vec![one.clone(), one]);
    assert_eq!(
        code(rig.service.publish(&env, None)),
        ErrorCode::Invalid,
        "appareil en double"
    );
    // Au maximum autorisé: accepté.
    let ok: Vec<Route> = (0..MAX_DEVICES)
        .map(|i| rig.route(&alice, &format!("1.1.1.{i}:1")))
        .collect();
    assert!(rig
        .service
        .publish(&rig.publish_env(&alice, ok), None)
        .is_ok());
}

#[test]
fn the_server_refuses_new_members_when_full_but_keeps_serving_known_ones() {
    let rig = rig(Config {
        max_members: 2,
        ..Config::default()
    });
    let (a, b, c) = (person(), person(), person());
    rig.publish(&a, &["1.1.1.1:1"]);
    rig.publish(&b, &["2.2.2.2:2"]);
    let env = rig.publish_env(&c, vec![rig.route(&c, "3.3.3.3:3")]);
    assert_eq!(
        code(rig.service.publish(&env, None)),
        ErrorCode::QuotaExceeded
    );
    rig.publish(&a, &["4.4.4.4:4"]); // un membre connu peut republier
    assert_eq!(rig.service.stats().0, 2);
}

#[test]
fn rate_limits_apply_per_member_and_per_address() {
    let rig = rig(Config {
        member_rate_per_minute: 3,
        ip_rate_per_minute: 5,
        ..Config::default()
    });
    let (alice, bob) = (person(), person());
    rig.publish(&bob, &["2.2.2.2:2"]); // 1re requête de Bob dans la minute
    rig.publish(&alice, &["1.1.1.1:1"]);
    // Bob: la 2e et la 3e passent, la 4e est refusée; Alice n'est pas touchée.
    assert!(rig
        .service
        .lookup(&rig.lookup_env(&bob, &alice), None)
        .is_ok());
    assert!(rig
        .service
        .lookup(&rig.lookup_env(&bob, &alice), None)
        .is_ok());
    let env = rig.lookup_env(&bob, &alice);
    assert_eq!(code(rig.service.lookup(&env, None)), ErrorCode::RateLimited);
    assert!(rig
        .service
        .lookup(&rig.lookup_env(&alice, &bob), None)
        .is_ok());
    // La minute suivante, c'est de nouveau permis.
    rig.clock.advance(61);
    assert!(rig
        .service
        .lookup(&rig.lookup_env(&bob, &alice), None)
        .is_ok());

    // Par adresse IP, avant même de regarder la signature (donc même avec des requêtes bidon).
    let ip: IpAddr = "203.0.113.50".parse().unwrap();
    let junk = Envelope {
        member: "zz".into(),
        ts: 0,
        nonce: "00".into(),
        body: String::new(),
        sig: String::new(),
    };
    let mut seen_limit = false;
    for _ in 0..10 {
        if code(rig.service.lookup(&junk, Some(ip))) == ErrorCode::RateLimited {
            seen_limit = true;
        }
    }
    assert!(seen_limit, "l'adresse doit être limitée");
    let other: IpAddr = "203.0.113.51".parse().unwrap();
    assert_eq!(
        code(rig.service.lookup(&junk, Some(other))),
        ErrorCode::Invalid
    );
}

#[test]
fn the_directory_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rdv.sqlite");
    let clock = Arc::new(FixedClock::new(Timestamp::from_secs(T0)));
    let (alice, bob) = (person(), person());
    let route = |m: &MemberIdentity| {
        let d = DeviceIdentity::generate();
        Route {
            cert: m.certify_device(d.id(), "nas", clock.now(), None).unwrap(),
            relay: None,
            addrs: vec!["1.1.1.1:1".into()],
            published_at: clock.now().as_secs(),
        }
    };
    let expected = route(&alice);
    {
        let svc = Service::new(
            Box::new(SqliteStore::open(&path).unwrap()),
            clock.clone(),
            Config::default(),
        );
        let env = seal(
            &alice,
            Op::Publish,
            &PublishRequest {
                routes: vec![expected.clone()],
            },
            clock.now(),
            [1; 16],
        );
        svc.publish(&env, None).unwrap();
        let env = seal(
            &bob,
            Op::Publish,
            &PublishRequest {
                routes: vec![route(&bob)],
            },
            clock.now(),
            [2; 16],
        );
        svc.publish(&env, None).unwrap();
    }
    let svc = Service::new(
        Box::new(SqliteStore::open(&path).unwrap()),
        clock.clone(),
        Config::default(),
    );
    assert_eq!(svc.stats(), (2, 2));
    let env = seal(
        &bob,
        Op::Lookup,
        &LookupRequest {
            member: member_to_hex(&alice.id()),
        },
        clock.now(),
        [3; 16],
    );
    assert_eq!(svc.lookup(&env, None).unwrap().routes, vec![expected]);
}

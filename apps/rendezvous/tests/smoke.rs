//! Le vrai binaire `rendezvous`.

use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
};

use amana_identity::{DeviceIdentity, MemberSeed};
use amana_rendezvous_client::Client;
use amana_rendezvous_proto::Route;
use amana_shared_kernel::{Clock, SystemClock};

struct Running {
    child: Child,
    url: String,
}

impl Running {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rendezvous"))
            .args(args)
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let mut url = None;
        for line in lines.by_ref().take(5) {
            let line = line.unwrap();
            if let Some(u) = line.strip_prefix("Rendez-vous à l'écoute sur ") {
                url = Some(u.trim().to_string());
                break;
            }
        }
        // On laisse le tuyau de stderr ouvert (sinon le serveur recevrait SIGPIPE en journalisant).
        std::mem::forget(lines);
        Self {
            child,
            url: url.expect("le serveur n'a pas annoncé son adresse"),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn db(dir: &Path) -> String {
    dir.join("rdv.sqlite").to_str().unwrap().to_string()
}

#[test]
fn the_binary_serves_and_answers_its_health_check() {
    let dir = tempfile::tempdir().unwrap();
    let server = Running::start(&["--listen", "127.0.0.1:0", "--db", &db(dir.path())]);
    let mut resp = ureq::get(&format!("{}/healthz", server.url))
        .call()
        .unwrap();
    assert_eq!(resp.body_mut().read_to_string().unwrap(), "ok");
}

#[test]
fn the_directory_survives_a_restart_of_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    let (alice, bob) = (
        MemberSeed::generate().identity(),
        MemberSeed::generate().identity(),
    );
    let now = SystemClock.now();
    let route = |m: &amana_identity::MemberIdentity| {
        let d = DeviceIdentity::generate();
        Route {
            cert: m.certify_device(d.id(), "nas", now, None).unwrap(),
            relay: None,
            addrs: vec!["203.0.113.9:7653".into()],
            published_at: now.as_secs(),
        }
    };
    let expected = route(&alice);
    {
        let server = Running::start(&["--listen", "127.0.0.1:0", "--db", &db(dir.path())]);
        let client = Client::new(&server.url);
        client.publish(&alice, vec![expected.clone()], now).unwrap();
        client.publish(&bob, vec![route(&bob)], now).unwrap();
    }
    let server = Running::start(&["--listen", "127.0.0.1:0", "--db", &db(dir.path())]);
    let found = Client::new(&server.url)
        .lookup(&bob, &alice.id(), SystemClock.now())
        .unwrap();
    assert_eq!(found, vec![expected]);
}

#[test]
fn a_private_server_reads_its_allowlist_and_rejects_a_broken_one() {
    let dir = tempfile::tempdir().unwrap();
    let alice = MemberSeed::generate().identity();
    let allow = dir.path().join("allow.txt");
    std::fs::write(
        &allow,
        format!("# famille\n{}  # Alice\n\n", hex_of(&alice)),
    )
    .unwrap();
    let server = Running::start(&[
        "--listen",
        "127.0.0.1:0",
        "--db",
        &db(dir.path()),
        "--allow-file",
        allow.to_str().unwrap(),
    ]);
    // Alice est admise, un inconnu non.
    let now = SystemClock.now();
    let route = |m: &amana_identity::MemberIdentity| {
        let d = DeviceIdentity::generate();
        Route {
            cert: m.certify_device(d.id(), "nas", now, None).unwrap(),
            relay: None,
            addrs: vec![],
            published_at: now.as_secs(),
        }
    };
    let client = Client::new(&server.url);
    assert!(client.publish(&alice, vec![route(&alice)], now).is_ok());
    let outsider = MemberSeed::generate().identity();
    assert!(client
        .publish(&outsider, vec![route(&outsider)], now)
        .is_err());

    // Un fichier illisible fait échouer le démarrage avec un message clair.
    let broken = dir.path().join("broken.txt");
    std::fs::write(&broken, "ceci n'est pas une clé\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rendezvous"))
        .args([
            "--listen",
            "127.0.0.1:0",
            "--db",
            &db(dir.path()),
            "--allow-file",
        ])
        .arg(&broken)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("broken.txt:1") && err.contains("illisible"),
        "{err}"
    );

    // Une adresse d'écoute impossible aussi.
    let out = Command::new(env!("CARGO_BIN_EXE_rendezvous"))
        .args(["--listen", "256.0.0.1:1"])
        .output()
        .unwrap();
    assert!(!out.status.success());
}

fn hex_of(m: &amana_identity::MemberIdentity) -> String {
    amana_rendezvous_proto::member_to_hex(&m.id())
}

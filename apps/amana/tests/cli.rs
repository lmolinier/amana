//! Tests avec les vrais binaires: `amana init`, `amanad run`, puis la CLI.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

const PASS: &str = "correct horse battery";

struct Env {
    // Dans /tmp: les chemins de sockets Unix sont limités à environ 100 octets.
    root: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("amana-cli")
            .tempdir_in("/tmp")
            .unwrap();
        fs::write(root.path().join("pass"), format!("{PASS}\n")).unwrap();
        Self { root }
    }

    fn data(&self) -> PathBuf {
        self.root.path().join("data")
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn amana(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_amana"))
            .arg("--data-dir")
            .arg(self.data())
            .args(args)
            .output()
            .unwrap()
    }

    /// Lance la CLI, exige un succès et renvoie la sortie JSON.
    fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.amana(&all);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: JSON invalide ({e}): {}", stdout(&out)))
    }

    fn init(&self) -> String {
        let out = self.amana(&[
            "--json",
            "init",
            "--passphrase-file",
            self.file("pass").to_str().unwrap(),
            "--insecure-fast-kdf",
        ]);
        assert!(out.status.success(), "init: {}", stderr(&out));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        v["mnemonic"].as_str().unwrap().to_string()
    }

    /// Daemon sans réseau (les tests ne se disputent pas le port d'écoute par défaut).
    fn start_daemon(&self, passphrase_file: &Path) -> Daemon {
        self.start_daemon_with(passphrase_file, &["--no-network"])
    }

    /// Daemon en réseau, sur la boucle locale, sans synchronisation automatique.
    fn start_daemon_net(&self, passphrase_file: &Path) -> Daemon {
        self.start_daemon_with(
            passphrase_file,
            &[
                "--listen",
                "127.0.0.1:0",
                "--sync-interval",
                "0",
                "--no-portmap",
            ],
        )
    }

    fn start_daemon_with(&self, passphrase_file: &Path, extra: &[&str]) -> Daemon {
        let mut child = Command::new(env!("CARGO_BIN_EXE_amanad"))
            .arg("--data-dir")
            .arg(self.data())
            .arg("run")
            .arg("--passphrase-file")
            .arg(passphrase_file)
            .args(extra)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait().unwrap() {
                let _ = child.wait();
                panic!("amanad s'est arrêté trop tôt: {status}");
            }
            if self.amana(&["status"]).status.success() {
                return Daemon(Some(child), self.data());
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("amanad ne répond pas");
    }
}

/// Le processus du daemon et le répertoire de données où lui parler.
struct Daemon(Option<Child>, PathBuf);

impl Daemon {
    /// Attend l'arrêt demandé par `amana stop`.
    fn wait_exit(&mut self) -> bool {
        let mut child = self.0.take().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait().unwrap() {
                return status.success();
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        false
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            // Arrêt demandé proprement (comme un utilisateur): le daemon termine ses tâches et
            // vide ses profils de couverture. S'il ne répond pas, on le tue.
            let _ = Command::new(env!("CARGO_BIN_EXE_amana"))
                .arg("--data-dir")
                .arg(&self.1)
                .arg("stop")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(30));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn complete_workflow_with_real_binaries() {
    let env = Env::new();
    let mnemonic = env.init();
    assert_eq!(mnemonic.split_whitespace().count(), 24);

    // Sans daemon: code de sortie 3 et message explicite.
    let out = env.amana(&["status"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(stderr(&out).contains("amanad run"), "{}", stderr(&out));

    let mut daemon = env.start_daemon(&env.file("pass"));

    // Espaces et fichiers.
    env.json(&["space", "create", "docs"]);
    let local = env.file("note.txt");
    fs::write(&local, "bonjour le monde").unwrap();
    let added = env.json(&[
        "files",
        "add",
        "docs",
        local.to_str().unwrap(),
        "--as",
        "lettres/a.txt",
    ]);
    assert_eq!(added["size"], 16);

    // Sans --as: le nom du fichier est utilisé.
    env.json(&["files", "add", "docs", local.to_str().unwrap()]);
    let root = env.json(&["files", "ls", "docs"]);
    let names: Vec<_> = root["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["lettres", "note.txt"]);

    // Lecture, avec chemin relatif résolu par la CLI (le daemon a un autre répertoire courant).
    let out = Command::new(env!("CARGO_BIN_EXE_amana"))
        .current_dir(env.root.path())
        .arg("--data-dir")
        .arg(env.data())
        .args(["files", "get", "docs", "lettres/a.txt", "copie.txt"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(env.file("copie.txt")).unwrap(),
        "bonjour le monde"
    );

    // Ne remplace pas sans --force.
    let copy = env.file("copie.txt");
    let out = env.amana(&[
        "files",
        "get",
        "docs",
        "lettres/a.txt",
        copy.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("--force"), "{}", stderr(&out));
    assert!(env
        .amana(&[
            "files",
            "get",
            "docs",
            "lettres/a.txt",
            copy.to_str().unwrap(),
            "--force"
        ])
        .status
        .success());

    // Historique, suppression, communauté.
    assert_eq!(
        env.json(&["files", "history", "docs"])["versions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    env.json(&["files", "rm", "docs", "note.txt"]);
    assert_eq!(
        env.json(&["files", "history", "docs"])["versions"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    env.json(&["community", "create", "Famille"]);
    assert_eq!(
        env.json(&["community", "list"])["communities"][0]["my_role"],
        "admin"
    );

    // Erreurs lisibles, code 1.
    let out = env.amana(&["files", "ls", "absent"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("espace inconnu"), "{}", stderr(&out));

    // Un nœud déjà utilisé refuse init/recover.
    let out = env.amana(&[
        "init",
        "--passphrase-file",
        env.file("pass").to_str().unwrap(),
        "--insecure-fast-kdf",
    ]);
    assert!(!out.status.success());

    // Sortie humaine.
    let out = env.amana(&["files", "ls", "docs", "lettres"]);
    assert!(stdout(&out).contains("a.txt"), "{}", stdout(&out));
    let out = env.amana(&["space", "list"]);
    assert!(stdout(&out).contains("propriétaire"), "{}", stdout(&out));

    // Arrêt propre.
    assert!(env.amana(&["stop"]).status.success());
    assert!(daemon.wait_exit(), "le daemon doit s'arrêter proprement");
    assert!(
        !env.data().join("run/amanad.sock").exists(),
        "socket nettoyé"
    );

    // Redémarrage: tout est encore là.
    let _daemon = env.start_daemon(&env.file("pass"));
    assert_eq!(
        env.json(&["files", "history", "docs"])["versions"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(env.json(&["space", "list"])["spaces"][0]["name"], "docs");
}

#[test]
fn the_daemon_refuses_a_wrong_passphrase() {
    let env = Env::new();
    env.init();
    fs::write(env.file("mauvaise"), "pas la bonne phrase\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_amanad"))
        .arg("--data-dir")
        .arg(env.data())
        .args(["run", "--no-network", "--passphrase-file"])
        .arg(env.file("mauvaise"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("phrase secrète incorrecte"),
        "{}",
        stderr(&out)
    );
    assert!(!env.data().join("run/amanad.sock").exists());
}

#[test]
fn two_daemons_cannot_share_a_node() {
    let env = Env::new();
    env.init();
    let _first = env.start_daemon(&env.file("pass"));
    let out = Command::new(env!("CARGO_BIN_EXE_amanad"))
        .arg("--data-dir")
        .arg(env.data())
        .args(["run", "--no-network", "--passphrase-file"])
        .arg(env.file("pass"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("déjà utilisé"), "{}", stderr(&out));
    // Le premier daemon n'est pas perturbé.
    assert!(env.amana(&["status"]).status.success());
}

#[test]
fn a_node_is_recovered_from_its_24_words_with_the_cli() {
    let env = Env::new();
    let mnemonic = env.init();
    let original_id;
    {
        let _daemon = env.start_daemon(&env.file("pass"));
        original_id = env.json(&["status"])["member_id"]
            .as_str()
            .unwrap()
            .to_string();
        env.json(&["space", "create", "photos"]);
        let photo = env.file("ete.jpg");
        fs::write(&photo, "soleil").unwrap();
        env.json(&[
            "files",
            "add",
            "photos",
            photo.to_str().unwrap(),
            "--as",
            "2026/ete.jpg",
        ]);
        assert!(env.amana(&["stop"]).status.success());
    }
    thread::sleep(Duration::from_millis(300));

    // Perte du coffre et de l'état local.
    fs::remove_file(env.data().join("identity.vault")).unwrap();
    fs::remove_dir_all(env.data().join("state")).unwrap();
    fs::write(env.file("mots"), format!("{mnemonic}\n")).unwrap();
    fs::write(env.file("pass2"), "une toute nouvelle phrase\n").unwrap();

    let out = env.amana(&[
        "--json",
        "recover",
        "--mnemonic-file",
        env.file("mots").to_str().unwrap(),
        "--passphrase-file",
        env.file("pass2").to_str().unwrap(),
        "--insecure-fast-kdf",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["member_id"], original_id.as_str());
    assert_eq!(v["recovered_spaces"].as_array().unwrap().len(), 1);

    let _daemon = env.start_daemon(&env.file("pass2"));
    let spaces = env.json(&["space", "list"]);
    let name = spaces["spaces"][0]["name"].as_str().unwrap().to_string();
    assert!(name.starts_with("recovered-"));
    let dest = env.file("retrouve.jpg");
    let out = env.amana(&[
        "files",
        "get",
        &name,
        "2026/ete.jpg",
        dest.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(dest).unwrap(), "soleil");
}

#[test]
fn usage_errors_are_reported_by_clap() {
    let env = Env::new();
    let out = env.amana(&["files", "add"]);
    assert_eq!(out.status.code(), Some(2));
    let out = env.amana(&["inconnue"]);
    assert_eq!(out.status.code(), Some(2));
    let out = env.amana(&["--help"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("files"), "{}", stdout(&out));
}

// ----- Deux nœuds: invitation, adhésion, partage -------------------------------------------

fn copy_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(".tmp") || name == "tmp" {
            continue;
        }
        let target = dst.join(&name);
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else if !target.exists() {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Simule la réplication entre deux nœuds (le réseau n'existe pas encore).
fn replicate(from: &Env, to: &Env) {
    for sub in ["chunks", "heads"] {
        copy_tree(&from.data().join(sub), &to.data().join(sub));
    }
}

fn token(v: &Value) -> String {
    v["token"].as_str().unwrap().to_string()
}

fn with_stdin(env: &Env, args: &[&str], input: &str) -> Output {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_amana"))
        .arg("--data-dir")
        .arg(env.data())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn two_nodes_invite_each_other_and_share_a_space() {
    let (alice, bob) = (Env::new(), Env::new());
    alice.init();
    bob.init();
    let _alice_daemon = alice.start_daemon(&alice.file("pass"));
    let _bob_daemon = bob.start_daemon(&bob.file("pass"));

    // --- Invitation: en mode texte, le jeton sort seul sur la sortie standard.
    alice.json(&["community", "create", "Famille"]);
    let out = alice.amana(&["community", "invite", "Famille", "--minutes", "30"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let invitation = stdout(&out).trim().to_string();
    assert!(invitation.starts_with("amana-invite:"), "{invitation}");
    assert!(!invitation.contains('\n'));
    assert!(stderr(&out).contains("canal sûr"), "{}", stderr(&out));

    // --- Adhésion: Bob répond; Alice doit confirmer son empreinte.
    let started = bob.json(&["community", "join", &invitation]);
    let request = token(&started);
    let bob_fingerprint = started["fingerprint"].as_str().unwrap().to_string();

    let out = alice.amana(&["community", "admit", "Famille", &request]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("--fingerprint"), "{}", stderr(&out));
    assert_eq!(
        alice.json(&["community", "members", "Famille"])["members"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let wrong = "0000 0000 0000 0000 0000 0000 0000 0000";
    let out = alice.amana(&[
        "community",
        "admit",
        "Famille",
        &request,
        "--fingerprint",
        wrong,
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("empreinte"), "{}", stderr(&out));

    let welcome = alice.json(&[
        "community",
        "admit",
        "Famille",
        &request,
        "--fingerprint",
        &bob_fingerprint,
    ]);
    let joined = bob.json(&["community", "accept", &token(&welcome)]);
    assert_eq!(
        (joined["name"].as_str(), joined["members"].as_u64()),
        (Some("Famille"), Some(2))
    );
    for node in [&alice, &bob] {
        let members = node.json(&["community", "members", "Famille"]);
        assert_eq!(members["members"].as_array().unwrap().len(), 2);
    }

    // --- Annuaire par l'entrée standard: déjà connu, donc rien de nouveau.
    let export = alice.json(&["community", "export", "Famille"]);
    let out = with_stdin(
        &bob,
        &["--json", "community", "import", "Famille", "-"],
        &token(&export),
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (report["applied"].as_u64(), report["rejected"].as_u64()),
        (Some(0), Some(0))
    );

    // --- Partage d'un espace.
    alice.json(&["space", "create", "photos"]);
    let local = alice.file("ete.txt");
    fs::write(&local, "soleil").unwrap();
    alice.json(&[
        "files",
        "add",
        "photos",
        local.to_str().unwrap(),
        "--as",
        "2026/ete.txt",
    ]);

    let who = bob.json(&["whoami"]);
    let bob_id = who["member_id"].as_str().unwrap().to_string();
    let share = alice.json(&[
        "space",
        "share",
        "photos",
        who["member_token"].as_str().unwrap(),
    ]);
    assert_eq!(share["recipient_fingerprint"], bob_fingerprint.as_str());
    let accepted = bob.json(&["space", "accept", &token(&share), "--name", "photos-alice"]);
    assert_eq!(accepted["owned"], false);
    assert_eq!(
        alice.json(&["space", "readers", "photos"])["readers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    replicate(&alice, &bob);
    let dest = bob.file("recu.txt");
    let out = bob.amana(&[
        "files",
        "get",
        "photos-alice",
        "2026/ete.txt",
        dest.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(&dest).unwrap(), "soleil");

    // Lecture seule.
    let out = bob.amana(&["files", "add", "photos-alice", local.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("propriétaire"), "{}", stderr(&out));

    // --- Retrait du lecteur: il ne lit plus ce qui suit.
    let revoked = alice.json(&["space", "revoke", "photos", &bob_id[..8]]);
    assert!(revoked["regrants"].as_array().unwrap().is_empty());
    let later = alice.file("hiver.txt");
    fs::write(&later, "neige").unwrap();
    alice.json(&[
        "files",
        "add",
        "photos",
        later.to_str().unwrap(),
        "--as",
        "2026/hiver.txt",
    ]);
    replicate(&alice, &bob);
    let out = bob.amana(&[
        "files",
        "get",
        "photos-alice",
        "2026/hiver.txt",
        bob.file("hiver.txt").to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("pas accessibles"), "{}", stderr(&out));
    assert_eq!(
        alice.json(&["space", "readers", "photos"])["readers"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // --- Retrait de la communauté, propagé par jeton.
    let removal = alice.json(&["community", "remove", "Famille", &bob_id[..8]]);
    let applied = bob.json(&["community", "import", "Famille", &token(&removal)]);
    assert_eq!(applied["applied"], 1);
    assert_eq!(
        bob.json(&["community", "list"])["communities"][0]["my_role"],
        "revoked"
    );
}

#[test]
fn sharing_and_invitation_errors_are_readable() {
    let (alice, bob) = (Env::new(), Env::new());
    alice.init();
    bob.init();
    let _a = alice.start_daemon(&alice.file("pass"));
    let _b = bob.start_daemon(&bob.file("pass"));

    for args in [
        &["community", "join", "n'importe quoi"][..],
        &["community", "accept", "amana-invite:AAAA"],
        &["space", "accept", "amana-grant:"],
        &["space", "share", "absent", "amana-member:AAAA"],
        &["community", "invite", "absente"],
        &["community", "remove", "absente", "abcdef01"],
    ] {
        let out = alice.amana(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(!stderr(&out).is_empty(), "{args:?}");
    }
    // Le type du jeton est vérifié.
    alice.json(&["community", "create", "Famille"]);
    let invite = alice.json(&["community", "invite", "Famille"]);
    let out = bob.amana(&["space", "accept", &token(&invite)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("une invitation"), "{}", stderr(&out));
    // Durée d'invitation hors bornes.
    let out = alice.amana(&["community", "invite", "Famille", "--minutes", "0"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("durée"), "{}", stderr(&out));
}

// ----- Réseau: deux daemons qui se parlent ---------------------------------------------------

/// Alice invite Bob dans « Famille » (jetons échangés à la main, empreinte confirmée).
fn join_family(alice: &Env, bob: &Env) -> String {
    alice.json(&["community", "create", "Famille"]);
    let invite = alice.json(&["community", "invite", "Famille"]);
    let started = bob.json(&["community", "join", &token(&invite)]);
    let fingerprint = started["fingerprint"].as_str().unwrap().to_string();
    let welcome = alice.json(&[
        "community",
        "admit",
        "Famille",
        &token(&started),
        "--fingerprint",
        &fingerprint,
    ]);
    bob.json(&["community", "accept", &token(&welcome)]);
    fingerprint
}

#[test]
fn two_daemons_share_a_space_over_the_network_without_copying_anything() {
    let (alice, bob) = (Env::new(), Env::new());
    alice.init();
    bob.init();
    let _alice_daemon = alice.start_daemon_net(&alice.file("pass"));
    let _bob_daemon = bob.start_daemon_net(&bob.file("pass"));
    join_family(&alice, &bob);

    // Sans réseau démarré, les commandes réseau le disent clairement (voir aussi plus bas).
    let alice_net = alice.json(&["net", "info"]);
    let ticket = alice_net["ticket"].as_str().unwrap().to_string();
    assert!(ticket.starts_with("amana-peer:"), "{ticket}");
    assert!(!alice_net["addresses"].as_array().unwrap().is_empty());

    // Bob se connecte à Alice avec son billet.
    let peer = bob.json(&["net", "add", &ticket]);
    assert_eq!(peer["connected"], true);
    assert_eq!(peer["can_host"], true);

    // Alice crée un espace, le partage; Bob le lit directement, sans rien copier.
    alice.json(&["space", "create", "photos"]);
    let local = alice.file("ete.txt");
    fs::write(&local, "soleil du sud").unwrap();
    alice.json(&[
        "files",
        "add",
        "photos",
        local.to_str().unwrap(),
        "--as",
        "2026/ete.txt",
    ]);
    let who = bob.json(&["whoami"]);
    let share = alice.json(&[
        "space",
        "share",
        "photos",
        who["member_token"].as_str().unwrap(),
    ]);
    bob.json(&["space", "accept", &token(&share), "--name", "photos-alice"]);

    let dest = bob.file("recu.txt");
    let out = bob.amana(&[
        "files",
        "get",
        "photos-alice",
        "2026/ete.txt",
        dest.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(&dest).unwrap(), "soleil du sud");
    assert_eq!(
        bob.json(&["files", "history", "photos-alice"])["versions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Sauvegarde croisée: Alice connaît Bob et réplique chez lui.
    let bob_net = bob.json(&["net", "info"]);
    alice.json(&["net", "add", bob_net["ticket"].as_str().unwrap()]);
    let sync = alice.json(&["net", "sync"]);
    assert_eq!(sync["peers_reached"], 1);
    let replication = &sync["replications"][0];
    assert!(replication["error"].is_null(), "{replication}");
    assert!(replication["chunks_sent"].as_u64().unwrap() > 0);
    let hosting = bob.json(&["hosting"]);
    assert_eq!(hosting["owners"].as_array().unwrap().len(), 1);
    assert!(hosting["owners"][0]["used"].as_u64().unwrap() > 0);

    // Deuxième synchronisation: rien de neuf à envoyer.
    let again = alice.json(&["net", "sync"]);
    assert_eq!(again["replications"][0]["skipped"], true);

    // Bob peut aussi garder une copie locale complète.
    let pulled = bob.json(&["space", "pull", "photos-alice"]);
    assert_eq!(pulled["heads_fetched"], 0);

    // Sortie humaine lisible.
    let out = bob.amana(&["net", "info"]);
    assert!(stdout(&out).contains("connecté"), "{}", stdout(&out));
    let out = alice.amana(&["net", "sync"]);
    assert!(stdout(&out).contains("à jour"), "{}", stdout(&out));
    let out = bob.amana(&["hosting"]);
    assert!(stdout(&out).contains("membre"), "{}", stdout(&out));
}

#[test]
fn network_commands_explain_themselves_when_the_network_is_off() {
    let env = Env::new();
    env.init();
    let _daemon = env.start_daemon(&env.file("pass")); // --no-network
    for args in [
        &["net", "info"][..],
        &["net", "sync"],
        &["net", "add", "amana-peer:AAAA"],
    ] {
        let out = env.amana(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            stderr(&out).contains("réseau"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
    // `hosting` fonctionne sans réseau: on n'héberge simplement rien.
    assert_eq!(
        env.json(&["hosting"])["owners"].as_array().unwrap().len(),
        0
    );
}

#[test]
fn a_busy_port_is_explained() {
    let env = Env::new();
    env.init();
    let holder = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = holder.local_addr().unwrap().port().to_string();
    let out = Command::new(env!("CARGO_BIN_EXE_amanad"))
        .arg("--data-dir")
        .arg(env.data())
        .args(["run", "--passphrase-file"])
        .arg(env.file("pass"))
        .args(["--listen", &format!("127.0.0.1:{port}")])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(
        err.contains("--listen") && err.contains("--no-network"),
        "{err}"
    );
}

#[test]
fn limits_commands_build_a_schedule_and_survive_a_daemon_restart() {
    let env = Env::new();
    env.init();
    let mut daemon = env.start_daemon_net(&env.file("pass"));

    // Au départ: rien de limité.
    let v = env.json(&["limits", "show"]);
    assert_eq!(v["effective"]["up"]["mode"], "unlimited");
    assert!(v["policy"]["rules"].as_array().unwrap().is_empty());

    // Limites par défaut, puis une plage de bureau et une pause de nuit.
    env.json(&["limits", "set", "--up", "500K", "--down", "2M"]);
    env.json(&[
        "limits", "add", "bureau", "--days", "lun-ven", "--from", "08:00", "--to", "18:00", "--up",
        "100K",
    ]);
    env.json(&[
        "limits", "add", "nuit", "--from", "23:00", "--to", "06:00", "--pause",
    ]);
    let v = env.json(&["limits", "show"]);
    assert_eq!(v["policy"]["default"]["up"]["bytes_per_sec"], 500 * 1024);
    assert_eq!(
        v["policy"]["default"]["down"]["bytes_per_sec"],
        2 * 1024 * 1024
    );
    let rules = v["policy"]["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0]["name"], "bureau");
    assert_eq!(rules[0]["from"], 480);
    assert_eq!(rules[1]["limits"]["up"]["mode"], "paused");

    // Lisible par un humain.
    let out = env.amana(&["limits", "show"]);
    let text = stdout(&out);
    assert!(
        text.contains("bureau") && text.contains("08:00–18:00"),
        "{text}"
    );
    assert!(text.contains("en pause"), "{text}");

    // Erreurs claires, sans rien modifier.
    for bad in [
        vec!["limits", "set"],
        vec!["limits", "set", "--up", "vite"],
        vec!["limits", "add", "x", "--from", "25:00", "--to", "26:00"],
        vec![
            "limits", "add", "bureau", "--from", "01:00", "--to", "02:00",
        ],
        vec!["limits", "add", "y", "--from", "09:00", "--to", "09:00"],
        vec!["limits", "remove", "inconnue"],
    ] {
        let out = env.amana(&bad);
        assert!(!out.status.success(), "{bad:?} aurait dû échouer");
        assert!(stderr(&out).contains("erreur"), "{bad:?}: {}", stderr(&out));
    }
    assert_eq!(
        env.json(&["limits", "show"])["policy"]["rules"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Retirer une plage, redémarrer: le reste persiste.
    env.json(&["limits", "remove", "NUIT"]);
    assert!(env.amana(&["stop"]).status.success());
    assert!(daemon.wait_exit());
    let _daemon = env.start_daemon_net(&env.file("pass"));
    let v = env.json(&["limits", "show"]);
    assert_eq!(v["policy"]["rules"].as_array().unwrap().len(), 1);
    assert_eq!(v["policy"]["default"]["up"]["bytes_per_sec"], 500 * 1024);

    // Remettre une limite à « illimité » la retire; `clear` efface tout.
    env.json(&["limits", "set", "--up", "unlimited", "--down", "unlimited"]);
    assert!(env.json(&["limits", "show"])["policy"]["default"].is_null());
    env.json(&["limits", "clear"]);
    assert!(env.json(&["limits", "show"])["policy"]["rules"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn audit_command_reports_when_there_is_nobody_to_audit() {
    let env = Env::new();
    env.init();
    let _daemon = env.start_daemon_net(&env.file("pass"));
    env.json(&["space", "create", "docs"]);
    let v = env.json(&["audit", "--sample", "4"]);
    assert!(v["hosts"].as_array().unwrap().is_empty(), "{v}");
    let out = env.amana(&["audit"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("Aucun hébergeur à auditer"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn verify_gc_and_disk_budget_commands_work_end_to_end() {
    let env = Env::new();
    env.init();
    let _daemon = env.start_daemon_net(&env.file("pass"));
    env.json(&["space", "create", "docs"]);
    let local = env.file("a.bin");
    fs::write(&local, vec![7u8; 200_000]).unwrap();
    env.json(&["files", "add", "docs", local.to_str().unwrap()]);

    // État initial, puis une passe complète.
    let v = env.json(&["verify"]);
    // (La première passe automatique a déjà eu lieu au démarrage du daemon, sur un stockage vide.)
    assert!(v["scrub"]["in_progress"].is_boolean(), "{v}");
    assert_eq!(v["disk_rate"]["bytes_per_sec"], 20 * 1024 * 1024);
    let v = env.json(&["verify", "--now"]);
    assert!(v["scrub"]["checked"].as_u64().unwrap() >= 2, "{v}");
    assert!(v["scrub"]["last_completed"].is_u64());
    assert_eq!(v["scrub"]["corrupt"], 0);
    assert!(v["scrub"]["unrepaired"].as_array().unwrap().is_empty());
    let out = env.amana(&["verify"]);
    assert!(
        stdout(&out).contains("Dernière passe complète:"),
        "{}",
        stdout(&out)
    );
    assert!(stdout(&out).contains("Budget disque:"), "{}", stdout(&out));

    // Budget disque réglable, affiché, refusé s'il est absurde.
    env.json(&["limits", "set", "--disk", "5M"]);
    let l = env.json(&["limits", "show"]);
    assert_eq!(l["disk"]["bytes_per_sec"], 5 * 1024 * 1024);
    assert!(!env
        .amana(&["limits", "set", "--disk", "vite"])
        .status
        .success());
    assert!(stdout(&env.amana(&["limits", "show"])).contains("Disque:"));
    env.json(&["limits", "set", "--disk", "pause"]);
    let out = env.amana(&["verify", "--now"]);
    assert!(!out.status.success(), "vérification en pause");
    assert!(stderr(&out).contains("pause"), "{}", stderr(&out));
    env.json(&["limits", "set", "--disk", "20M"]);

    // Nettoyage: simulation puis réel, sans orphelin ici.
    let g = env.json(&["gc", "--dry-run", "--grace-hours", "0"]);
    assert_eq!(g["dry_run"], true);
    assert_eq!(g["local_orphans"], 0, "{g}");
    assert!(g["referenced"].as_u64().unwrap() >= 2);
    let out = env.amana(&["gc", "--grace-hours", "0"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("référencé(s)"), "{}", stdout(&out));
}

#[test]
fn retention_commands_set_show_and_free_old_versions() {
    let env = Env::new();
    env.init();
    let _daemon = env.start_daemon_net(&env.file("pass"));
    env.json(&["space", "create", "docs"]);
    let file = env.file("doc.bin");
    for v in 0..5u8 {
        fs::write(&file, vec![v + 1; 150_000 + v as usize]).unwrap();
        env.json(&["files", "add", "docs", file.to_str().unwrap()]);
    }

    let r = env.json(&["retention", "show"]);
    assert!(r["policy"]["keep_versions"].is_null());
    assert_eq!(r["spaces"][0]["versions"], 5);
    assert_eq!(r["spaces"][0]["retained"], 5);

    let r = env.json(&["retention", "set", "--versions", "2", "--cache-max", "10G"]);
    assert_eq!(r["policy"]["keep_versions"], 2);
    assert_eq!(r["policy"]["cache_max_bytes"], 10u64 << 30);
    assert_eq!(r["spaces"][0]["retained"], 2);
    // Modifier un seul réglage garde les autres.
    let r = env.json(&["retention", "set", "--days", "30"]);
    assert_eq!(r["policy"]["keep_versions"], 2);
    assert_eq!(r["policy"]["keep_days"], 30);
    let text = stdout(&env.amana(&["retention", "show"]));
    assert!(
        text.contains("les 2 dernières, ou celles de moins de 30 jours"),
        "{text}"
    );
    assert!(text.contains("doc") || text.contains("docs"), "{text}");

    // Les versions de moins de 30 jours sont toutes gardées (union): on retire ce critère.
    let g = env.json(&["gc", "--grace-hours", "0", "--dry-run"]);
    assert_eq!(g["local_orphans"], 0, "{g}");
    env.json(&["retention", "set", "--days", "all"]);
    // Sans délai de grâce, le nettoyage libère les 3 versions oubliées.
    let g = env.json(&["gc", "--grace-hours", "0"]);
    assert!(g["local_orphans"].as_u64().unwrap() >= 3, "{g}");
    let out = env.amana(&[
        "files",
        "get",
        "docs",
        "doc.bin",
        env.file("back.bin").to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read(env.file("back.bin")).unwrap().len(), 150_004);

    // Entrées absurdes: refusées, rien ne change.
    for bad in [
        vec!["retention", "set"],
        vec!["retention", "set", "--versions", "0"],
        vec!["retention", "set", "--versions", "beaucoup"],
        vec!["retention", "set", "--cache-max", "grand"],
    ] {
        let out = env.amana(&bad);
        assert!(!out.status.success(), "{bad:?}");
    }
    assert_eq!(
        env.json(&["retention", "show"])["policy"]["keep_versions"],
        2
    );
    env.json(&[
        "retention",
        "set",
        "--versions",
        "all",
        "--days",
        "all",
        "--cache-max",
        "all",
    ]);
    let r = env.json(&["retention", "show"]);
    assert!(r["policy"]["keep_versions"].is_null() && r["policy"]["cache_max_bytes"].is_null());
    env.json(&["retention", "clear"]);
}

#[test]
fn pack_command_reports_the_storage_layout() {
    let env = Env::new();
    env.init();
    let _daemon = env.start_daemon_net(&env.file("pass"));
    env.json(&["space", "create", "docs"]);
    let file = env.file("petit.txt");
    for i in 0..5u8 {
        fs::write(&file, vec![i + 1; 2_000]).unwrap();
        env.json(&[
            "files",
            "add",
            "docs",
            file.to_str().unwrap(),
            "--as",
            &format!("p{i}.txt"),
        ]);
    }
    let p = env.json(&["pack", "--stats"]);
    assert_eq!(p["stats_only"], true);
    assert!(p["local"]["loose_chunks"].as_u64().unwrap() >= 5, "{p}");
    assert_eq!(p["local"]["packed_chunks"], 0);
    // Tout est récent: rien à regrouper (âge minimal d'une heure), et sans erreur.
    let p = env.json(&["pack"]);
    assert_eq!(p["done"]["chunks_packed"], 0, "{p}");
    let out = env.amana(&["pack"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("Stockage local:"), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("Stockage hébergé:"),
        "{}",
        stdout(&out)
    );
}

/// Un service de rendez-vous en processus (le vrai serveur, sur la boucle locale).
struct Directory {
    url: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Directory {
    fn start() -> Self {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                addr_tx.send(listener.local_addr().unwrap()).unwrap();
                let service = std::sync::Arc::new(amana_rendezvous::Service::new(
                    Box::new(amana_rendezvous::SqliteStore::in_memory().unwrap()),
                    std::sync::Arc::new(amana_shared_kernel::SystemClock),
                    amana_rendezvous::Config::default(),
                ));
                amana_rendezvous::serve(listener, service, false, async {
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

impl Drop for Directory {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[test]
fn two_daemons_find_each_other_through_the_rendezvous_service_without_a_ticket() {
    let directory = Directory::start();
    let (alice, bob) = (Env::new(), Env::new());
    alice.init();
    bob.init();
    let args = |_: &Env| {
        vec![
            "--listen",
            "127.0.0.1:0",
            "--sync-interval",
            "0",
            "--no-portmap",
            "--rendezvous",
            directory.url.as_str(),
        ]
    };
    let _alice_daemon = alice.start_daemon_with(&alice.file("pass"), &args(&alice));
    let _bob_daemon = bob.start_daemon_with(&bob.file("pass"), &args(&bob));
    join_family(&alice, &bob);

    // Le service apparaît dans `net info`, d'abord « pas encore publiée » ou déjà publiée.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let info = alice.json(&["net", "info"]);
        if info["rendezvous"]["last_published"].is_u64() {
            assert_eq!(info["rendezvous"]["url"], directory.url.as_str());
            break;
        }
        assert!(Instant::now() < deadline, "pas de publication: {info}");
        thread::sleep(Duration::from_millis(100));
    }
    let text = stdout(&alice.amana(&["net", "info"]));
    assert!(
        text.contains("Rendez-vous:") && text.contains("route publiée"),
        "{text}"
    );

    // Bob retrouve Alice par son identité, sans billet.
    let alice_id = alice.json(&["whoami"])["member_id"]
        .as_str()
        .unwrap()
        .to_string();
    let peer = bob.json(&["net", "add", "--member", &alice_id]);
    assert_eq!(peer["connected"], true, "{peer}");
    assert_eq!(peer["member"], alice_id.as_str());
    let text = stdout(&bob.amana(&["net", "info"]));
    assert!(text.contains("connecté"), "{text}");

    // Erreurs de saisie: un billet ET --member, ni l'un ni l'autre, un membre inconnu.
    assert!(!bob
        .amana(&["net", "add", "amana-peer:x", "--member", &alice_id])
        .status
        .success());
    assert!(!bob.amana(&["net", "add"]).status.success());
    let out = bob.amana(&["net", "add", "--member", &"ab".repeat(32)]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("aucune route récente"),
        "{}",
        stderr(&out)
    );
}

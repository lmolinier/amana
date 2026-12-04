//! Tests with the real binaries: `amana init`, `amanad run`, then the CLI.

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
    // In /tmp: Unix socket paths are limited to about 100 bytes.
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

    /// Runs the CLI, requires success and returns the JSON output.
    fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.amana(&all);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: invalid JSON ({e}): {}", stdout(&out)))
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

    /// Daemon without network (the tests do not fight over the default listening port).
    fn start_daemon(&self, passphrase_file: &Path) -> Daemon {
        self.start_daemon_with(passphrase_file, &["--no-network"])
    }

    /// Daemon with networking, on the loopback interface, without automatic synchronization.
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
                panic!("amanad exited too early: {status}");
            }
            if self.amana(&["status"]).status.success() {
                return Daemon(Some(child), self.data());
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("amanad is not responding");
    }
}

/// The daemon process and the data directory to talk to it.
struct Daemon(Option<Child>, PathBuf);

impl Daemon {
    /// Waits for the shutdown requested by `amana stop`.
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
            // Clean shutdown request (like a user would): the daemon finishes its tasks and flushes
            // its coverage profiles. If it does not respond, it is killed.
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

    // Without a daemon: exit code 3 and an explicit message.
    let out = env.amana(&["status"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(stderr(&out).contains("amanad run"), "{}", stderr(&out));

    let mut daemon = env.start_daemon(&env.file("pass"));

    // Spaces and files.
    env.json(&["space", "create", "docs"]);
    let local = env.file("note.txt");
    fs::write(&local, "hello the world!").unwrap();
    let added = env.json(&[
        "files",
        "add",
        "docs",
        local.to_str().unwrap(),
        "--as",
        "letters/a.txt",
    ]);
    assert_eq!(added["size"], 16);

    // Without --as: the file name is used.
    env.json(&["files", "add", "docs", local.to_str().unwrap()]);
    let root = env.json(&["files", "ls", "docs"]);
    let names: Vec<_> = root["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["letters", "note.txt"]);

    // Reading, with a relative path resolved by the CLI (the daemon has another working directory).
    let out = Command::new(env!("CARGO_BIN_EXE_amana"))
        .current_dir(env.root.path())
        .arg("--data-dir")
        .arg(env.data())
        .args(["files", "get", "docs", "letters/a.txt", "copy.txt"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(env.file("copy.txt")).unwrap(),
        "hello the world!"
    );

    // Does not overwrite without --force.
    let copy = env.file("copy.txt");
    let out = env.amana(&[
        "files",
        "get",
        "docs",
        "letters/a.txt",
        copy.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("--force"), "{}", stderr(&out));
    assert!(env
        .amana(&[
            "files",
            "get",
            "docs",
            "letters/a.txt",
            copy.to_str().unwrap(),
            "--force"
        ])
        .status
        .success());

    // History, deletion, community.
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
    env.json(&["community", "create", "Family"]);
    assert_eq!(
        env.json(&["community", "list"])["communities"][0]["my_role"],
        "admin"
    );

    // Readable errors, code 1.
    let out = env.amana(&["files", "ls", "missing"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("unknown space"), "{}", stderr(&out));

    // A node already in use refuses init/recover.
    let out = env.amana(&[
        "init",
        "--passphrase-file",
        env.file("pass").to_str().unwrap(),
        "--insecure-fast-kdf",
    ]);
    assert!(!out.status.success());

    // Human output.
    let out = env.amana(&["files", "ls", "docs", "letters"]);
    assert!(stdout(&out).contains("a.txt"), "{}", stdout(&out));
    let out = env.amana(&["space", "list"]);
    assert!(stdout(&out).contains("owner"), "{}", stdout(&out));

    // Clean shutdown.
    assert!(env.amana(&["stop"]).status.success());
    assert!(daemon.wait_exit(), "the daemon must shut down cleanly");
    assert!(
        !env.data().join("run/amanad.sock").exists(),
        "socket cleaned up"
    );

    // Restart: everything is still there.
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
    fs::write(env.file("wrong"), "not the right passphrase\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_amanad"))
        .arg("--data-dir")
        .arg(env.data())
        .args(["run", "--no-network", "--passphrase-file"])
        .arg(env.file("wrong"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("wrong passphrase"),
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
    assert!(stderr(&out).contains("already in use"), "{}", stderr(&out));
    // The first daemon is not disturbed.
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
        let photo = env.file("summer.jpg");
        fs::write(&photo, "sun").unwrap();
        env.json(&[
            "files",
            "add",
            "photos",
            photo.to_str().unwrap(),
            "--as",
            "2026/summer.jpg",
        ]);
        assert!(env.amana(&["stop"]).status.success());
    }
    thread::sleep(Duration::from_millis(300));

    // Loss of the vault and of the local state.
    fs::remove_file(env.data().join("identity.vault")).unwrap();
    fs::remove_dir_all(env.data().join("state")).unwrap();
    fs::write(env.file("words"), format!("{mnemonic}\n")).unwrap();
    fs::write(env.file("pass2"), "a brand new passphrase\n").unwrap();

    let out = env.amana(&[
        "--json",
        "recover",
        "--mnemonic-file",
        env.file("words").to_str().unwrap(),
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
    let dest = env.file("recovered.jpg");
    let out = env.amana(&[
        "files",
        "get",
        &name,
        "2026/summer.jpg",
        dest.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(dest).unwrap(), "sun");
}

#[test]
fn usage_errors_are_reported_by_clap() {
    let env = Env::new();
    let out = env.amana(&["files", "add"]);
    assert_eq!(out.status.code(), Some(2));
    let out = env.amana(&["unknown"]);
    assert_eq!(out.status.code(), Some(2));
    let out = env.amana(&["--help"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("files"), "{}", stdout(&out));
}

// ----- Two nodes: invitation, membership, sharing ------------------------------------------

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

/// Simulates replication between two nodes (the network does not exist yet).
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

    // --- Invitation: in text mode, the token goes alone on standard output.
    alice.json(&["community", "create", "Family"]);
    let out = alice.amana(&["community", "invite", "Family", "--minutes", "30"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let invitation = stdout(&out).trim().to_string();
    assert!(invitation.starts_with("amana-invite:"), "{invitation}");
    assert!(!invitation.contains('\n'));
    assert!(stderr(&out).contains("safe channel"), "{}", stderr(&out));

    // --- Membership: Bob answers; Alice must confirm his fingerprint.
    let started = bob.json(&["community", "join", &invitation]);
    let request = token(&started);
    let bob_fingerprint = started["fingerprint"].as_str().unwrap().to_string();

    let out = alice.amana(&["community", "admit", "Family", &request]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("--fingerprint"), "{}", stderr(&out));
    assert_eq!(
        alice.json(&["community", "members", "Family"])["members"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let wrong = "0000 0000 0000 0000 0000 0000 0000 0000";
    let out = alice.amana(&[
        "community",
        "admit",
        "Family",
        &request,
        "--fingerprint",
        wrong,
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("fingerprint"), "{}", stderr(&out));

    let welcome = alice.json(&[
        "community",
        "admit",
        "Family",
        &request,
        "--fingerprint",
        &bob_fingerprint,
    ]);
    let joined = bob.json(&["community", "accept", &token(&welcome)]);
    assert_eq!(
        (joined["name"].as_str(), joined["members"].as_u64()),
        (Some("Family"), Some(2))
    );
    for node in [&alice, &bob] {
        let members = node.json(&["community", "members", "Family"]);
        assert_eq!(members["members"].as_array().unwrap().len(), 2);
    }

    // --- Roster via standard input: already known, so nothing new.
    let export = alice.json(&["community", "export", "Family"]);
    let out = with_stdin(
        &bob,
        &["--json", "community", "import", "Family", "-"],
        &token(&export),
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (report["applied"].as_u64(), report["rejected"].as_u64()),
        (Some(0), Some(0))
    );

    // --- Sharing a space.
    alice.json(&["space", "create", "photos"]);
    let local = alice.file("summer.txt");
    fs::write(&local, "sun").unwrap();
    alice.json(&[
        "files",
        "add",
        "photos",
        local.to_str().unwrap(),
        "--as",
        "2026/summer.txt",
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
    let dest = bob.file("received.txt");
    let out = bob.amana(&[
        "files",
        "get",
        "photos-alice",
        "2026/summer.txt",
        dest.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(&dest).unwrap(), "sun");

    // Read-only.
    let out = bob.amana(&["files", "add", "photos-alice", local.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("owner"), "{}", stderr(&out));

    // --- Reader removal: it no longer reads what follows.
    let revoked = alice.json(&["space", "revoke", "photos", &bob_id[..8]]);
    assert!(revoked["regrants"].as_array().unwrap().is_empty());
    let later = alice.file("winter.txt");
    fs::write(&later, "snow").unwrap();
    alice.json(&[
        "files",
        "add",
        "photos",
        later.to_str().unwrap(),
        "--as",
        "2026/winter.txt",
    ]);
    replicate(&alice, &bob);
    let out = bob.amana(&[
        "files",
        "get",
        "photos-alice",
        "2026/winter.txt",
        bob.file("winter.txt").to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("not accessible"), "{}", stderr(&out));
    assert_eq!(
        alice.json(&["space", "readers", "photos"])["readers"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // --- Removal from the community, propagated by token.
    let removal = alice.json(&["community", "remove", "Family", &bob_id[..8]]);
    let applied = bob.json(&["community", "import", "Family", &token(&removal)]);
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
        &["community", "join", "anything at all"][..],
        &["community", "accept", "amana-invite:AAAA"],
        &["space", "accept", "amana-grant:"],
        &["space", "share", "missing", "amana-member:AAAA"],
        &["community", "invite", "missing"],
        &["community", "remove", "missing", "abcdef01"],
    ] {
        let out = alice.amana(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(!stderr(&out).is_empty(), "{args:?}");
    }
    // The token type is checked.
    alice.json(&["community", "create", "Family"]);
    let invite = alice.json(&["community", "invite", "Family"]);
    let out = bob.amana(&["space", "accept", &token(&invite)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("an invitation"), "{}", stderr(&out));
    // Invitation duration out of bounds.
    let out = alice.amana(&["community", "invite", "Family", "--minutes", "0"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("duration"), "{}", stderr(&out));
}

// ----- Network: two daemons talking to each other --------------------------------------------

/// Alice invites Bob into "Family" (tokens exchanged by hand, fingerprint confirmed).
fn join_family(alice: &Env, bob: &Env) -> String {
    alice.json(&["community", "create", "Family"]);
    let invite = alice.json(&["community", "invite", "Family"]);
    let started = bob.json(&["community", "join", &token(&invite)]);
    let fingerprint = started["fingerprint"].as_str().unwrap().to_string();
    let welcome = alice.json(&[
        "community",
        "admit",
        "Family",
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

    // Without a started network, the network commands say so clearly (see also below).
    let alice_net = alice.json(&["net", "info"]);
    let ticket = alice_net["ticket"].as_str().unwrap().to_string();
    assert!(ticket.starts_with("amana-peer:"), "{ticket}");
    assert!(!alice_net["addresses"].as_array().unwrap().is_empty());

    // Bob connects to Alice with her ticket.
    let peer = bob.json(&["net", "add", &ticket]);
    assert_eq!(peer["connected"], true);
    assert_eq!(peer["can_host"], true);

    // Alice creates a space and shares it; Bob reads it directly, without copying anything.
    alice.json(&["space", "create", "photos"]);
    let local = alice.file("summer.txt");
    fs::write(&local, "sun of the south").unwrap();
    alice.json(&[
        "files",
        "add",
        "photos",
        local.to_str().unwrap(),
        "--as",
        "2026/summer.txt",
    ]);
    let who = bob.json(&["whoami"]);
    let share = alice.json(&[
        "space",
        "share",
        "photos",
        who["member_token"].as_str().unwrap(),
    ]);
    bob.json(&["space", "accept", &token(&share), "--name", "photos-alice"]);

    let dest = bob.file("received.txt");
    let out = bob.amana(&[
        "files",
        "get",
        "photos-alice",
        "2026/summer.txt",
        dest.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(&dest).unwrap(), "sun of the south");
    assert_eq!(
        bob.json(&["files", "history", "photos-alice"])["versions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Cross backup: Alice knows Bob and replicates to him.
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

    // Second synchronization: nothing new to send.
    let again = alice.json(&["net", "sync"]);
    assert_eq!(again["replications"][0]["skipped"], true);

    // Bob can also keep a full local copy.
    let pulled = bob.json(&["space", "pull", "photos-alice"]);
    assert_eq!(pulled["heads_fetched"], 0);

    // Readable human output.
    let out = bob.amana(&["net", "info"]);
    assert!(stdout(&out).contains("connected"), "{}", stdout(&out));
    let out = alice.amana(&["net", "sync"]);
    assert!(stdout(&out).contains("up to date"), "{}", stdout(&out));
    let out = bob.amana(&["hosting"]);
    assert!(stdout(&out).contains("member"), "{}", stdout(&out));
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
            stderr(&out).contains("network"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
    // `hosting` works without a network: it simply hosts nothing.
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

    // At the start: nothing is limited.
    let v = env.json(&["limits", "show"]);
    assert_eq!(v["effective"]["up"]["mode"], "unlimited");
    assert!(v["policy"]["rules"].as_array().unwrap().is_empty());

    // Default limits, then an office window and a night pause.
    env.json(&["limits", "set", "--up", "500K", "--down", "2M"]);
    env.json(&[
        "limits", "add", "office", "--days", "mon-fri", "--from", "08:00", "--to", "18:00", "--up",
        "100K",
    ]);
    env.json(&[
        "limits", "add", "night", "--from", "23:00", "--to", "06:00", "--pause",
    ]);
    let v = env.json(&["limits", "show"]);
    assert_eq!(v["policy"]["default"]["up"]["bytes_per_sec"], 500 * 1024);
    assert_eq!(
        v["policy"]["default"]["down"]["bytes_per_sec"],
        2 * 1024 * 1024
    );
    let rules = v["policy"]["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0]["name"], "office");
    assert_eq!(rules[0]["from"], 480);
    assert_eq!(rules[1]["limits"]["up"]["mode"], "paused");

    // Human-readable.
    let out = env.amana(&["limits", "show"]);
    let text = stdout(&out);
    assert!(
        text.contains("office") && text.contains("08:00–18:00"),
        "{text}"
    );
    assert!(text.contains("paused"), "{text}");

    // Clear errors, without changing anything.
    for bad in [
        vec!["limits", "set"],
        vec!["limits", "set", "--up", "fast"],
        vec!["limits", "add", "x", "--from", "25:00", "--to", "26:00"],
        vec![
            "limits", "add", "office", "--from", "01:00", "--to", "02:00",
        ],
        vec!["limits", "add", "y", "--from", "09:00", "--to", "09:00"],
        vec!["limits", "remove", "unknown"],
    ] {
        let out = env.amana(&bad);
        assert!(!out.status.success(), "{bad:?} should have failed");
        assert!(stderr(&out).contains("error"), "{bad:?}: {}", stderr(&out));
    }
    assert_eq!(
        env.json(&["limits", "show"])["policy"]["rules"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Remove a window, restart: the rest persists.
    env.json(&["limits", "remove", "NIGHT"]);
    assert!(env.amana(&["stop"]).status.success());
    assert!(daemon.wait_exit());
    let _daemon = env.start_daemon_net(&env.file("pass"));
    let v = env.json(&["limits", "show"]);
    assert_eq!(v["policy"]["rules"].as_array().unwrap().len(), 1);
    assert_eq!(v["policy"]["default"]["up"]["bytes_per_sec"], 500 * 1024);

    // Setting a limit back to "unlimited" removes it; `clear` erases everything.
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
        stdout(&out).contains("No host to audit"),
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

    // Initial state, then a full pass.
    let v = env.json(&["verify"]);
    // (The first automatic pass already ran at daemon startup, on empty storage.)
    assert!(v["scrub"]["in_progress"].is_boolean(), "{v}");
    assert_eq!(v["disk_rate"]["bytes_per_sec"], 20 * 1024 * 1024);
    let v = env.json(&["verify", "--now"]);
    assert!(v["scrub"]["checked"].as_u64().unwrap() >= 2, "{v}");
    assert!(v["scrub"]["last_completed"].is_u64());
    assert_eq!(v["scrub"]["corrupt"], 0);
    assert!(v["scrub"]["unrepaired"].as_array().unwrap().is_empty());
    let out = env.amana(&["verify"]);
    assert!(stdout(&out).contains("Last full pass:"), "{}", stdout(&out));
    assert!(stdout(&out).contains("Disk budget:"), "{}", stdout(&out));

    // Disk budget is adjustable, displayed, and refused if absurd.
    env.json(&["limits", "set", "--disk", "5M"]);
    let l = env.json(&["limits", "show"]);
    assert_eq!(l["disk"]["bytes_per_sec"], 5 * 1024 * 1024);
    assert!(!env
        .amana(&["limits", "set", "--disk", "fast"])
        .status
        .success());
    assert!(stdout(&env.amana(&["limits", "show"])).contains("Disk:"));
    env.json(&["limits", "set", "--disk", "pause"]);
    let out = env.amana(&["verify", "--now"]);
    assert!(!out.status.success(), "integrity check paused");
    assert!(stderr(&out).contains("pause"), "{}", stderr(&out));
    env.json(&["limits", "set", "--disk", "20M"]);

    // Garbage collection: dry run then real, with no orphans here.
    let g = env.json(&["gc", "--dry-run", "--grace-hours", "0"]);
    assert_eq!(g["dry_run"], true);
    assert_eq!(g["local_orphans"], 0, "{g}");
    assert!(g["referenced"].as_u64().unwrap() >= 2);
    let out = env.amana(&["gc", "--grace-hours", "0"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("referenced by your spaces"),
        "{}",
        stdout(&out)
    );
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
    // Changing a single setting keeps the others.
    let r = env.json(&["retention", "set", "--days", "30"]);
    assert_eq!(r["policy"]["keep_versions"], 2);
    assert_eq!(r["policy"]["keep_days"], 30);
    let text = stdout(&env.amana(&["retention", "show"]));
    assert!(
        text.contains("the last 2, or those newer than 30 days"),
        "{text}"
    );
    assert!(text.contains("doc") || text.contains("docs"), "{text}");

    // Versions newer than 30 days are all kept (union): remove that criterion.
    let g = env.json(&["gc", "--grace-hours", "0", "--dry-run"]);
    assert_eq!(g["local_orphans"], 0, "{g}");
    env.json(&["retention", "set", "--days", "all"]);
    // Without a grace period, garbage collection frees the 3 forgotten versions.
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

    // Absurd inputs: refused, nothing changes.
    for bad in [
        vec!["retention", "set"],
        vec!["retention", "set", "--versions", "0"],
        vec!["retention", "set", "--versions", "many"],
        vec!["retention", "set", "--cache-max", "big"],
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
    let file = env.file("small.txt");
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
    // Everything is recent: nothing to group (minimum age of one hour), and no error.
    let p = env.json(&["pack"]);
    assert_eq!(p["done"]["chunks_packed"], 0, "{p}");
    let out = env.amana(&["pack"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("Local storage:"), "{}", stdout(&out));
    assert!(stdout(&out).contains("Hosted storage:"), "{}", stdout(&out));
}

#[test]
fn quota_and_usage_commands_enforce_and_report_limits() {
    let env = Env::new();
    env.init();
    let _daemon = env.start_daemon(&env.file("pass"));
    env.json(&["space", "create", "docs"]);

    // Nothing is limited by default.
    let q = env.json(&["quota", "show"]);
    assert!(q["storage"].is_null() && q["hosting_total"].is_null());

    // A storage quota refuses what does not fit, with the stable error code.
    let q = env.json(&["quota", "set", "--storage", "100K", "--min-free", "1M"]);
    assert_eq!(q["storage"], 100 * 1024);
    assert_eq!(q["min_free"], 1 << 20);
    let small = env.file("small.bin");
    fs::write(&small, vec![1u8; 20_000]).unwrap();
    env.json(&["files", "add", "docs", small.to_str().unwrap()]);
    let big = env.file("big.bin");
    fs::write(&big, vec![2u8; 400_000]).unwrap();
    let out = env.amana(&["files", "add", "docs", big.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("quota exceeded"), "{}", stderr(&out));

    // The usage shows the quota, the refusal and the disk.
    let u = env.json(&["usage"]);
    assert_eq!(u["storage"]["quota"], 100 * 1024);
    assert_eq!(u["storage"]["refused"], 1);
    assert!(u["storage"]["used"].as_u64().unwrap() >= 20_000);
    assert!(u["disk"]["total"].as_u64().unwrap() > 0);
    assert_eq!(u["hosting"]["min_free"], 1 << 20);
    let text = env.amana(&["usage"]);
    assert!(stdout(&text).contains("Stored:"), "{}", stdout(&text));
    assert!(stdout(&text).contains("refused"), "{}", stdout(&text));

    // A limit is removed with `none`; the others stay.
    let q = env.json(&["quota", "set", "--storage", "none"]);
    assert!(q["storage"].is_null());
    assert_eq!(q["min_free"], 1 << 20);
    env.json(&["files", "add", "docs", big.to_str().unwrap()]);

    // A quota for one member needs a real identifier; a prefix needs a member hosted here.
    let member = "ab".repeat(32);
    let q = env.json(&["quota", "member", &member, "2G"]);
    assert_eq!(q["hosting_members"][&member], 2u64 << 30);
    let q = env.json(&["quota", "member", &member, "default"]);
    assert!(q["hosting_members"].as_object().unwrap().is_empty());
    let out = env.amana(&["quota", "member", "abcd1234", "2G"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("no member hosted here"),
        "{}",
        stderr(&out)
    );
    let out = env.amana(&["quota", "set", "--storage", "lots"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("unreadable size"), "{}", stderr(&out));
}

/// A person's machine, enrolled (or not) on the family daemon.
struct Person<'a> {
    pc: &'a Env,
    ticket: String,
}

impl Person<'_> {
    fn key(&self) -> String {
        self.pc.file("client.key").to_str().unwrap().to_string()
    }

    fn run(&self, args: &[&str]) -> Output {
        let key = self.key();
        let mut all = vec!["--remote", &self.ticket, "--client-key", &key];
        all.extend_from_slice(args);
        self.pc.amana(&all)
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.run(&all);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

/// Enrolls the machine `pc` with the token and returns the person handle and the recovery phrase.
fn enroll<'a>(pc: &'a Env, token: &str, passphrase: &str) -> (Person<'a>, String) {
    let pass_file = pc.file("account-pass");
    fs::write(&pass_file, format!("{passphrase}\n")).unwrap();
    let key = pc.file("client.key");
    let out = pc.amana(&[
        "--json",
        "--client-key",
        key.to_str().unwrap(),
        "remote",
        "enroll",
        token,
        "--passphrase-file",
        pass_file.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "enroll: {}", stderr(&out));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    (
        Person {
            pc,
            ticket: v["remote"].as_str().unwrap().to_string(),
        },
        v["recovery_phrase"].as_str().unwrap().to_string(),
    )
}

#[test]
fn a_family_shares_one_daemon_with_separate_accounts() {
    let (nas, alice_pc, bob_pc) = (Env::new(), Env::new(), Env::new());
    nas.init();
    let _daemon = nas.start_daemon_with(
        &nas.file("pass"),
        &[
            "--listen",
            "127.0.0.1:0",
            "--sync-interval",
            "0",
            "--no-portmap",
            "--insecure-fast-kdf",
        ],
    );

    // The administrator reserves accounts; nothing exists yet, nobody has a key.
    let created = nas.json(&["account", "create", "alice"]);
    let alice_token = created["token"].as_str().unwrap().to_string();
    assert!(alice_token.starts_with("amana-enroll:"), "{alice_token}");
    assert_eq!(created["community"], "Family");
    let bob_token = nas.json(&["account", "create", "bob"])["token"]
        .as_str()
        .unwrap()
        .to_string();
    // Names are checked.
    for bad in ["admin", "Alice", "a b", "-x", ""] {
        assert!(
            !nas.amana(&["account", "create", bad]).status.success(),
            "{bad:?}"
        );
    }

    // Alice enrolls from her machine: her passphrase, her recovery phrase, her key.
    let (alice, phrase) = enroll(&alice_pc, &alice_token, "alice has a long passphrase");
    assert_eq!(phrase.split_whitespace().count(), 24, "{phrase}");
    // A key that already belongs to an account cannot enroll another one.
    let reuse = alice_pc.amana(&[
        "--client-key",
        alice_pc.file("client.key").to_str().unwrap(),
        "remote",
        "enroll",
        &bob_token,
        "--passphrase-file",
        alice_pc.file("account-pass").to_str().unwrap(),
    ]);
    assert!(!reuse.status.success());
    assert!(
        stderr(&reuse).contains("already belongs to an account"),
        "{}",
        stderr(&reuse)
    );
    // The token works once.
    let again = alice_pc.amana(&[
        "--client-key",
        bob_pc.file("other.key").to_str().unwrap(),
        "remote",
        "enroll",
        &alice_token,
        "--passphrase-file",
        alice_pc.file("account-pass").to_str().unwrap(),
    ]);
    assert!(!again.status.success());
    assert!(
        stderr(&again).contains("unknown or expired"),
        "{}",
        stderr(&again)
    );
    let (bob, _) = enroll(&bob_pc, &bob_token, "bob has a long passphrase too");

    // Each account is a member of its own.
    let (a, b, admin) = (
        alice.json(&["status"]),
        bob.json(&["status"]),
        nas.json(&["status"]),
    );
    assert_ne!(a["member_id"], b["member_id"]);
    assert_ne!(a["member_id"], admin["member_id"]);

    // Alice stores a file and reads it back; the others see nothing of it.
    assert!(alice.run(&["space", "create", "photos"]).status.success());
    let source = alice_pc.file("holiday.txt");
    fs::write(&source, "alice's holiday").unwrap();
    let added = alice.run(&["files", "add", "photos", source.to_str().unwrap()]);
    assert!(added.status.success(), "{}", stderr(&added));
    let copy = alice_pc.file("copy.txt");
    let got = alice.run(&[
        "files",
        "get",
        "photos",
        "holiday.txt",
        copy.to_str().unwrap(),
    ]);
    assert!(got.status.success(), "{}", stderr(&got));
    assert_eq!(fs::read_to_string(&copy).unwrap(), "alice's holiday");
    assert!(bob.json(&["space", "list"])["spaces"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(nas.json(&["space", "list"])["spaces"]
        .as_array()
        .unwrap()
        .is_empty());

    // The administrator sees the accounts and what they use, never their files.
    let list = nas.json(&["account", "list"]);
    let row = |name: &str| -> Value {
        list["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == name)
            .unwrap_or_else(|| panic!("no account {name}: {list}"))
            .clone()
    };
    assert_eq!(row("admin")["state"], "open");
    assert!(
        !list["history"].as_array().unwrap().is_empty(),
        "the daily usage history starts with the daemon"
    );
    assert_eq!(row("alice")["state"], "open");
    assert_eq!(row("alice")["clients"], 1);
    assert_eq!(row("alice")["spaces"], 1);
    assert!(row("alice")["stored"].as_u64().unwrap() > 0);
    assert_eq!(row("bob")["spaces"], 0);
    let events = list["events"].as_array().unwrap();
    assert!(events
        .iter()
        .any(|e| e["account"] == "alice" && e["text"] == "enrolled"));
    let table = nas.amana(&["account", "list"]);
    assert!(stdout(&table).contains("alice"), "{}", stdout(&table));

    // A quota on Alice's account bites for her only.
    let q = nas.json(&["account", "quota", "alice", "--storage", "100K"]);
    assert_eq!(q["storage"], 100 * 1024);
    let big = alice_pc.file("big.bin");
    fs::write(&big, vec![5u8; 400_000]).unwrap();
    let refused = alice.run(&["files", "add", "photos", big.to_str().unwrap()]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("quota exceeded"),
        "{}",
        stderr(&refused)
    );
    let usage = alice.json(&["usage"]);
    assert_eq!(usage["storage"]["quota"], 100 * 1024);
    assert_eq!(usage["storage"]["refused"], 1);
    let big_bob = bob_pc.file("big.bin");
    fs::write(&big_bob, vec![6u8; 400_000]).unwrap();
    assert!(bob.run(&["space", "create", "misc"]).status.success());
    let ok = bob.run(&["files", "add", "misc", big_bob.to_str().unwrap()]);
    assert!(ok.status.success(), "{}", stderr(&ok));
    let q = nas.json(&["account", "quota", "alice"]);
    assert_eq!(q["storage"], 100 * 1024, "reading changes nothing");
    nas.json(&["account", "quota", "alice", "--storage", "none"]);

    // Locking forgets the key: Alice is refused until she unlocks with her passphrase.
    nas.json(&["account", "lock", "alice"]);
    let locked = alice.run(&["status"]);
    assert!(!locked.status.success());
    assert!(stderr(&locked).contains("locked"), "{}", stderr(&locked));
    assert_eq!(
        nas.json(&["account", "list"])["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "alice")
            .unwrap()["state"],
        "locked"
    );
    let wrong_file = alice_pc.file("wrong");
    fs::write(&wrong_file, "not her passphrase\n").unwrap();
    let wrong = alice.run(&[
        "remote",
        "unlock",
        "--passphrase-file",
        wrong_file.to_str().unwrap(),
    ]);
    assert!(!wrong.status.success());
    assert!(
        stderr(&wrong).contains("wrong passphrase"),
        "{}",
        stderr(&wrong)
    );
    let right = alice.run(&[
        "remote",
        "unlock",
        "--passphrase-file",
        alice_pc.file("account-pass").to_str().unwrap(),
    ]);
    assert!(right.status.success(), "{}", stderr(&right));
    assert_eq!(
        alice.json(&["space", "list"])["spaces"][0]["name"],
        "photos"
    );

    // Removing an account deletes it, after a confirmation, and cuts its client off.
    assert!(!nas.amana(&["account", "remove", "alice"]).status.success());
    assert!(!nas
        .amana(&["account", "remove", "alice", "--confirm", "bob"])
        .status
        .success());
    nas.json(&["account", "remove", "alice", "--confirm", "alice"]);
    assert!(!nas.data().join("accounts/alice").exists());
    assert!(!alice.run(&["status"]).status.success());
    assert!(
        bob.run(&["status"]).status.success(),
        "the others are unaffected"
    );
}

/// A daemon with the administrator and these accounts, each enrolled from its own machine.
fn family_of<'a>(nas: &Env, pcs: &[(&str, &'a Env)]) -> (Daemon, Vec<Person<'a>>) {
    nas.init();
    let daemon = nas.start_daemon_with(
        &nas.file("pass"),
        &[
            "--listen",
            "127.0.0.1:0",
            "--sync-interval",
            "0",
            "--no-portmap",
            "--insecure-fast-kdf",
        ],
    );
    let people = pcs
        .iter()
        .map(|(name, pc)| {
            let token = nas.json(&["account", "create", name])["token"]
                .as_str()
                .unwrap()
                .to_string();
            enroll(pc, &token, &format!("{name} has a long passphrase")).0
        })
        .collect();
    (daemon, people)
}

fn account_names(readers: &Value) -> Vec<String> {
    let mut names: Vec<String> = readers["readers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["account"].as_str().map(str::to_string))
        .collect();
    names.sort();
    names
}

/// Reads a file of a shared space through the thin client.
fn read_shared(person: &Person, space: &str, path: &str, name: &str) -> Result<String, String> {
    let dest = person.pc.file(name);
    let _ = fs::remove_file(&dest);
    let out = person.run(&["files", "get", space, path, dest.to_str().unwrap()]);
    if out.status.success() {
        Ok(fs::read_to_string(&dest).unwrap())
    } else {
        Err(stderr(&out))
    }
}

#[test]
fn accounts_share_spaces_and_the_administrator_manages_only_what_is_entrusted() {
    let (nas, a, b, c) = (Env::new(), Env::new(), Env::new(), Env::new());
    let (_daemon, people) = family_of(&nas, &[("alice", &a), ("bob", &b), ("carol", &c)]);
    let (alice, bob, carol) = (&people[0], &people[1], &people[2]);

    // Alice shares one of her spaces with Bob by name: nothing to copy and paste.
    assert!(alice.run(&["space", "create", "photos"]).status.success());
    let first = a.file("first.txt");
    fs::write(&first, "first photo").unwrap();
    assert!(alice
        .run(&[
            "files",
            "add",
            "photos",
            first.to_str().unwrap(),
            "--as",
            "a.txt"
        ])
        .status
        .success());
    let shared = alice.json(&["family", "share", "photos", "--with", "bob"]);
    assert_eq!(shared["shared"][0], "bob");
    let spaces = bob.json(&["space", "list"]);
    assert_eq!(spaces["spaces"][0]["name"], "alice-photos");
    assert_eq!(spaces["spaces"][0]["owned"], false);
    assert_eq!(
        read_shared(bob, "alice-photos", "a.txt", "bob-a.txt").unwrap(),
        "first photo"
    );
    assert!(carol.json(&["space", "list"])["spaces"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        account_names(&alice.json(&["family", "readers", "photos"])),
        ["bob"]
    );

    // Naming an unknown account, or nobody, is an error.
    assert!(!alice
        .run(&["family", "share", "photos", "--with", "mallory"])
        .status
        .success());
    assert!(!alice
        .run(&["family", "share", "nope", "--with", "bob"])
        .status
        .success());

    // The administrator cannot touch a space that was not entrusted to them.
    let refused = nas.amana(&["account", "share", "alice", "photos", "--with", "carol"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("not under administrator management"),
        "{}",
        stderr(&refused)
    );
    assert!(!nas
        .amana(&["account", "readers", "alice", "photos"])
        .status
        .success());
    assert!(nas.json(&["space", "list"])["spaces"]
        .as_array()
        .unwrap()
        .is_empty());

    // Only the owner can entrust a space, and only one they own.
    assert!(!bob
        .run(&["family", "manage", "alice-photos", "on"])
        .status
        .success());
    let local = nas.amana(&["family", "manage", "photos", "on"]);
    assert!(!local.status.success());
    assert!(stderr(&local).contains("--remote"), "{}", stderr(&local));

    // Alice entrusts it: the administrator now holds its keys, visibly, and can read it.
    assert!(alice
        .run(&["family", "manage", "photos", "on"])
        .status
        .success());
    assert_eq!(
        account_names(&alice.json(&["family", "readers", "photos"])),
        ["admin", "bob"]
    );
    let listing = nas.json(&["account", "list"]);
    let alice_row = listing["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "alice")
        .unwrap();
    assert_eq!(alice_row["managed"][0], "photos");
    let dest = nas.file("admin-copy.txt");
    let got = nas.amana(&[
        "files",
        "get",
        "alice-photos",
        "a.txt",
        dest.to_str().unwrap(),
    ]);
    assert!(got.status.success(), "{}", stderr(&got));
    assert_eq!(fs::read_to_string(&dest).unwrap(), "first photo");

    // The administrator shares it with Carol on Alice's behalf.
    let report = nas.json(&["account", "share", "alice", "photos", "--with", "carol"]);
    assert_eq!(report["shared"][0], "carol");
    assert_eq!(
        read_shared(carol, "alice-photos", "a.txt", "carol-a.txt").unwrap(),
        "first photo"
    );

    // …and takes Bob's access away: the key rotates, the others get new grants at once.
    let second = a.file("second.txt");
    fs::write(&second, "second photo").unwrap();
    let removed = nas.json(&["account", "unshare", "alice", "photos", "--from", "bob"]);
    assert!(
        removed["manual"].as_array().unwrap().is_empty(),
        "{removed}"
    );
    assert!(alice
        .run(&[
            "files",
            "add",
            "photos",
            second.to_str().unwrap(),
            "--as",
            "b.txt"
        ])
        .status
        .success());
    assert_eq!(
        account_names(&nas.json(&["account", "readers", "alice", "photos"])),
        ["admin", "carol"]
    );
    assert_eq!(
        read_shared(carol, "alice-photos", "b.txt", "carol-b.txt").unwrap(),
        "second photo",
        "the remaining readers received the new key"
    );
    assert!(
        read_shared(bob, "alice-photos", "b.txt", "bob-b.txt").is_err(),
        "the removed reader cannot read what came after"
    );

    // The administrator cannot drop their own access: that is the owner's to end.
    let refused = nas.amana(&["account", "unshare", "alice", "photos", "--from", "admin"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("only the owner"),
        "{}",
        stderr(&refused)
    );

    // Alice takes it back: the administrator loses their grip on it again.
    assert!(alice
        .run(&["family", "manage", "photos", "off"])
        .status
        .success());
    assert_eq!(
        account_names(&alice.json(&["family", "readers", "photos"])),
        ["carol"]
    );
    assert!(!nas
        .amana(&["account", "share", "alice", "photos", "--with", "bob"])
        .status
        .success());
    assert_eq!(
        read_shared(carol, "alice-photos", "b.txt", "carol-b2.txt").unwrap(),
        "second photo",
        "the other readers were given the new key"
    );

    // The administrator's own spaces are shared the same way (a family space).
    nas.json(&["space", "create", "recipes"]);
    let recipe = nas.file("soup.txt");
    fs::write(&recipe, "leek soup").unwrap();
    nas.json(&["files", "add", "recipes", recipe.to_str().unwrap()]);
    let everyone = nas.json(&["family", "share", "recipes", "--with", "all"]);
    let mut got: Vec<&str> = everyone["shared"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    got.sort();
    assert_eq!(got, ["alice", "bob", "carol"]);
    assert_eq!(
        read_shared(bob, "admin-recipes", "soup.txt", "bob-soup.txt").unwrap(),
        "leek soup"
    );
}

/// An in-process rendezvous service (the real server, on the loopback interface).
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

    // The service shows up in `net info`, first as "not published yet" or already published.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let info = alice.json(&["net", "info"]);
        if info["rendezvous"]["last_published"].is_u64() {
            assert_eq!(info["rendezvous"]["url"], directory.url.as_str());
            break;
        }
        assert!(Instant::now() < deadline, "no publication: {info}");
        thread::sleep(Duration::from_millis(100));
    }
    let text = stdout(&alice.amana(&["net", "info"]));
    assert!(
        text.contains("Rendezvous:") && text.contains("route published"),
        "{text}"
    );

    // Bob finds Alice by her identity, without a ticket.
    let alice_id = alice.json(&["whoami"])["member_id"]
        .as_str()
        .unwrap()
        .to_string();
    let peer = bob.json(&["net", "add", "--member", &alice_id]);
    assert_eq!(peer["connected"], true, "{peer}");
    assert_eq!(peer["member"], alice_id.as_str());
    let text = stdout(&bob.amana(&["net", "info"]));
    assert!(text.contains("connected"), "{text}");

    // Input errors: a ticket AND --member, neither of them, an unknown member.
    assert!(!bob
        .amana(&["net", "add", "amana-peer:x", "--member", &alice_id])
        .status
        .success());
    assert!(!bob.amana(&["net", "add"]).status.success());
    let out = bob.amana(&["net", "add", "--member", &"ab".repeat(32)]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("no recent route"), "{}", stderr(&out));
}

#[test]
fn a_remote_client_reads_and_writes_through_the_control_channel() {
    let (node, laptop) = (Env::new(), Env::new());
    node.init();
    let _daemon = node.start_daemon_net(&node.file("pass"));
    let ticket = node.json(&["net", "info"])["ticket"]
        .as_str()
        .unwrap()
        .to_string();

    // The client creates its key and prints it.
    let key_file = laptop.file("client.key");
    let key_arg = key_file.to_str().unwrap();
    let init = laptop.json(&["--client-key", key_arg, "remote", "init"]);
    let key = init["key"].as_str().unwrap().to_string();
    assert_eq!(key.len(), 64, "{key}");
    // Idempotent: the same key the second time.
    let again = laptop.json(&["--client-key", key_arg, "remote", "init"]);
    assert_eq!(again["key"], init["key"]);

    let remote = |args: &[&str]| -> Output {
        let mut all = vec!["--remote", &ticket, "--client-key", key_arg];
        all.extend_from_slice(args);
        laptop.amana(&all)
    };

    // Not authorized yet: refused, with the way out in the message.
    let refused = remote(&["status"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("remote authorize"),
        "{}",
        stderr(&refused)
    );

    // The node's owner authorizes the key.
    node.json(&["remote", "authorize", &key, "--label", "laptop"]);
    let clients = node.json(&["remote", "list"]);
    assert_eq!(clients["clients"][0]["label"], "laptop");

    let status = remote(&["--json", "status"]);
    assert!(status.status.success(), "{}", stderr(&status));
    let local = node.json(&["status"]);
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["member_id"], local["member_id"]);

    assert!(remote(&["space", "create", "docs"]).status.success());
    let source = laptop.file("report.txt");
    fs::write(&source, "written from afar").unwrap();
    let added = remote(&[
        "files",
        "add",
        "docs",
        source.to_str().unwrap(),
        "--as",
        "a/report.txt",
    ]);
    assert!(added.status.success(), "{}", stderr(&added));

    // Visible on the node itself.
    let listing = node.json(&["files", "ls", "docs", "a"]);
    assert_eq!(listing["entries"][0]["name"], "report.txt");

    // And readable from the client, through the swarm, into a file.
    let dest = laptop.file("copy.txt");
    let got = remote(&[
        "files",
        "get",
        "docs",
        "a/report.txt",
        dest.to_str().unwrap(),
    ]);
    assert!(got.status.success(), "{}", stderr(&got));
    assert_eq!(fs::read_to_string(&dest).unwrap(), "written from afar");
    assert!(!laptop.file("copy.txt.amana-part").exists());
    // It does not overwrite without --force.
    assert!(!remote(&[
        "files",
        "get",
        "docs",
        "a/report.txt",
        dest.to_str().unwrap()
    ])
    .status
    .success());
    // A missing file leaves nothing behind.
    let missing = laptop.file("none.txt");
    assert!(
        !remote(&["files", "get", "docs", "nope", missing.to_str().unwrap()])
            .status
            .success()
    );
    assert!(!missing.exists());
    assert!(!laptop.file("none.txt.amana-part").exists());

    assert!(remote(&["files", "rm", "docs", "a/report.txt"])
        .status
        .success());
    let history = remote(&["--json", "files", "history", "docs"]);
    assert!(history.status.success());

    // Commands that would give a client more than its limited vocabulary are refused.
    let refused = remote(&["whoami"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("not available"),
        "{}",
        stderr(&refused)
    );

    // Revoked: the client is cut off.
    node.json(&["remote", "revoke", &key[..16]]);
    assert!(!remote(&["status"]).status.success());
}

#[test]
fn completion_scripts_are_generated_for_both_binaries_and_every_shell() {
    for (bin, name) in [
        (env!("CARGO_BIN_EXE_amana"), "amana"),
        (env!("CARGO_BIN_EXE_amanad"), "amanad"),
    ] {
        for shell in ["bash", "zsh", "fish", "elvish", "powershell"] {
            let out = Command::new(bin)
                .args(["completions", shell])
                .output()
                .unwrap();
            assert!(out.status.success(), "{name} completions {shell}");
            let script = String::from_utf8(out.stdout).unwrap();
            assert!(script.contains(name), "{name} {shell}: names the command");
            // A real subcommand shows that the script knows the command tree.
            let known = if name == "amana" { "update" } else { "run" };
            assert!(script.contains(known), "{name} {shell}: knows `{known}`");
        }
    }
    let refused = Command::new(env!("CARGO_BIN_EXE_amana"))
        .args(["completions", "tcsh"])
        .output()
        .unwrap();
    assert_eq!(
        refused.status.code(),
        Some(2),
        "an unknown shell is a usage error"
    );
}

#[test]
fn the_daemon_stops_cleanly_on_sigterm_and_sigint() {
    for signal in ["TERM", "INT"] {
        let env = Env::new();
        env.init();
        let mut daemon = env.start_daemon(&env.file("pass"));
        let pid = daemon.0.as_ref().unwrap().id().to_string();
        let sent = Command::new("kill")
            .args([&format!("-{signal}"), &pid])
            .status()
            .unwrap();
        assert!(sent.success());
        assert!(
            daemon.wait_exit(),
            "SIG{signal}: the daemon must exit with success"
        );
        assert!(
            !env.data().join("run/amanad.sock").exists(),
            "SIG{signal}: the socket must be removed"
        );
    }
}

#[test]
fn the_daemon_is_configured_from_the_environment() {
    let env = Env::new();
    env.init();
    // No flag but `run`: the passphrase file and the listening address come from AMANAD_*.
    let child = Command::new(env!("CARGO_BIN_EXE_amanad"))
        .arg("--data-dir")
        .arg(env.data())
        .arg("run")
        .env("AMANAD_PASSPHRASE_FILE", env.file("pass"))
        .env("AMANAD_LISTEN", "127.0.0.1:0")
        .env("AMANAD_NO_PORTMAP", "true")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let daemon = Daemon(Some(child), env.data());
    let deadline = Instant::now() + Duration::from_secs(15);
    while !env.amana(&["status"]).status.success() {
        assert!(
            Instant::now() < deadline,
            "the daemon did not start from its environment"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let net = env.json(&["net", "info"]);
    assert!(
        net.to_string().contains("127.0.0.1"),
        "listening where AMANAD_LISTEN said: {net}"
    );
    drop(daemon);
}

#[test]
fn quota_show_displays_the_default_the_daemon_really_applies() {
    let env = Env::new();
    env.init();
    let _daemon = env.start_daemon_with(
        &env.file("pass"),
        &["--no-network", "--hosting-quota-gib", "7"],
    );
    let shown = stdout(&env.amana(&["quota", "show"]));
    assert!(
        shown.contains("7.0 GiB (default)"),
        "the flag's value must be shown, not a fixed 50 GiB:\n{shown}"
    );
    assert!(env
        .amana(&["quota", "set", "--hosting-member", "2GiB"])
        .status
        .success());
    let shown = stdout(&env.amana(&["quota", "show"]));
    assert!(
        shown.contains("2.0 GiB") && !shown.contains("(default)"),
        "{shown}"
    );
}

/// A directory that looks like an installation of Amana: the binaries the service installer
/// expects beside `amana` (it is pointed to with `AMANA_BINDIR`), and an empty home.
struct ServiceSandbox {
    root: tempfile::TempDir,
}

impl ServiceSandbox {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(root.path().join("home")).unwrap();
        for name in ["amanad", "amanad-service"] {
            fs::write(bin.join(name), "#!/bin/sh\n").unwrap();
        }
        Self { root }
    }

    fn home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    fn bin(&self) -> PathBuf {
        self.root.path().join("bin")
    }

    fn unit(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home()
                .join("Library/LaunchAgents/org.amana.amanad.plist")
        } else {
            self.home().join(".config/systemd/user/amanad.service")
        }
    }

    fn amana(&self, args: &[&str], stdin: Option<&str>) -> Output {
        self.amana_with(args, stdin, &[])
    }

    fn amana_with(&self, args: &[&str], stdin: Option<&str>, env: &[(&str, &Path)]) -> Output {
        use std::io::Write as _;
        let mut child = Command::new(env!("CARGO_BIN_EXE_amana"))
            .args(args)
            .envs(env.iter().copied())
            .env("HOME", self.home())
            .env("AMANA_BINDIR", self.bin())
            .env_remove("AMANA_DATA_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        if let Some(text) = stdin {
            input.write_all(text.as_bytes()).unwrap();
        }
        drop(input);
        child.wait_with_output().unwrap()
    }
}

#[test]
fn the_service_installer_shows_its_plan_and_changes_nothing_on_a_dry_run() {
    let sandbox = ServiceSandbox::new();
    let out = sandbox.amana(
        &[
            "service",
            "install",
            "--user",
            "--yes",
            "--dry-run",
            "--rendezvous-url",
            "https://rdv.example.org",
            "--hosting-quota-gib",
            "20",
        ],
        None,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let shown = stdout(&out);
    assert!(
        shown.contains("This will:") && shown.contains("amanad.toml"),
        "{shown}"
    );
    assert!(shown.contains("nothing was changed"), "{shown}");
    assert!(!sandbox.unit().exists());
    assert!(
        fs::read_dir(sandbox.home()).unwrap().next().is_none(),
        "the home is untouched"
    );
}

#[test]
fn the_service_installer_refuses_to_act_without_a_terminal_or_a_yes() {
    let sandbox = ServiceSandbox::new();
    let out = sandbox.amana(&["service", "install", "--user"], None);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
    assert!(!sandbox.unit().exists());

    let out = sandbox.amana(&["service", "install", "--user", "--system"], None);
    assert_eq!(
        out.status.code(),
        Some(2),
        "the two scopes exclude each other"
    );

    let out = sandbox.amana(
        &[
            "service",
            "install",
            "--user",
            "--yes",
            "--passphrase-file",
            "/nonexistent/p",
        ],
        None,
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("does not exist"), "{}", stderr(&out));
}

#[test]
fn the_service_installer_writes_private_files_and_never_prints_the_passphrase() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = ServiceSandbox::new();
    let data = sandbox.root.path().join("node-data");
    let out = sandbox.amana(
        &[
            "--data-dir",
            data.to_str().unwrap(),
            "service",
            "install",
            "--user",
            "--yes",
            "--files-only",
            "--passphrase-stdin",
            "--rendezvous-url",
            "https://rdv.example.org",
        ],
        Some("s3cret passphrase value\n"),
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stdout(&out).contains("s3cret") && !stderr(&out).contains("s3cret"));

    let config = sandbox.home().join(".config/amana");
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        fs::read_to_string(config.join("passphrase")).unwrap(),
        "s3cret passphrase value"
    );
    assert_eq!(mode(&config.join("passphrase")), 0o600);
    assert_eq!(mode(&config.join("amanad.toml")), 0o600);
    let env = fs::read_to_string(config.join("amanad.toml")).unwrap();
    assert!(
        env.contains("rendezvous = \"https://rdv.example.org\""),
        "{env}"
    );
    assert!(env.contains("passphrase_file = "), "{env}");
    let unit = fs::read_to_string(sandbox.unit()).unwrap();
    assert!(
        unit.contains(&format!("AMANA_DATA_DIR={}", data.display()))
            || unit.contains(&format!("<string>{}</string>", data.display())),
        "{unit}"
    );
    assert!(
        unit.contains(&format!("{}/amanad-service", sandbox.bin().display())),
        "{unit}"
    );
    // The hint about the data directory is given, since it is not the default one.
    assert!(stdout(&out).contains("AMANA_DATA_DIR"), "{}", stdout(&out));

    // Removing the service leaves the data, the settings and the passphrase file.
    let out = sandbox.amana(&["service", "uninstall", "--yes", "--files-only"], None);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!sandbox.unit().exists());
    assert!(config.join("passphrase").exists() && config.join("amanad.toml").exists());
    let out = sandbox.amana(&["service", "uninstall", "--yes", "--files-only"], None);
    assert!(
        stderr(&out).contains("no amanad service is installed"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_system_service_asks_for_root_by_itself_instead_of_asking_for_sudo() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = ServiceSandbox::new();
    // A `sudo` that records what it is asked to run, and fails with a recognizable code.
    let fake = sandbox.root.path().join("fake-path");
    fs::create_dir_all(&fake).unwrap();
    let log = sandbox.root.path().join("sudo.log");
    fs::write(
        fake.join("sudo"),
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 3\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(fake.join("sudo"), fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("/usr/bin/id", fake.join("id")).unwrap();

    let out = sandbox.amana_with(
        &["service", "install", "--system", "--yes"],
        None,
        &[("PATH", &fake)],
    );
    if cfg!(target_os = "linux") {
        // The command is repeated through sudo, same arguments, and its outcome is ours.
        assert_eq!(
            out.status.code(),
            Some(3),
            "{}{}",
            stdout(&out),
            stderr(&out)
        );
        assert!(
            stdout(&out).contains("Running it again through sudo"),
            "{}",
            stdout(&out)
        );
        let asked = fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = asked.lines().collect();
        assert!(lines.contains(&"--preserve-env=AMANA_BINDIR"), "{asked}");
        assert!(lines.contains(&"--"), "{asked}");
        let from = lines
            .iter()
            .position(|l| l.ends_with("/amana"))
            .expect("the program itself");
        assert_eq!(
            &lines[from + 1..],
            ["service", "install", "--system", "--yes"],
            "{asked}"
        );
        // Nothing was written by the unprivileged run.
        assert!(fs::read_dir(sandbox.home()).unwrap().next().is_none());

        // Removing it asks for root the same way.
        fs::remove_file(&log).unwrap();
        let out = sandbox.amana_with(
            &["service", "uninstall", "--system", "--yes"],
            None,
            &[("PATH", &fake)],
        );
        assert_eq!(
            out.status.code(),
            Some(3),
            "{}{}",
            stdout(&out),
            stderr(&out)
        );
        assert!(fs::read_to_string(&log).unwrap().contains("uninstall"));

        // Without sudo or doas, say how to do it by hand rather than fail obscurely.
        fs::remove_file(fake.join("sudo")).unwrap();
        let out = sandbox.amana_with(
            &["service", "install", "--system", "--yes"],
            None,
            &[("PATH", &fake)],
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(
            stderr(&out).contains("neither sudo nor doas") && stderr(&out).contains("--system"),
            "{}",
            stderr(&out)
        );
    } else {
        // macOS has no system service: refused as such, with no attempt to become root.
        assert!(!out.status.success());
        assert!(
            stderr(&out).contains("only available on Linux"),
            "{}",
            stderr(&out)
        );
        assert!(!log.exists());
    }
}

#[test]
fn spaces_and_communities_are_deleted_forgotten_and_left_from_the_cli() {
    let env = Env::new();
    env.init();
    let _daemon = env.start_daemon_net(&env.file("pass"));
    env.json(&["space", "create", "docs"]);
    let file = env.file("note.txt");
    fs::write(&file, b"hello").unwrap();
    env.json(&["files", "add", "docs", file.to_str().unwrap()]);

    // The name must be repeated, and a space of our own is not "forgotten".
    let out = env.amana(&["space", "delete", "docs"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("repeat"), "{}", stderr(&out));
    let out = env.amana(&["space", "forget", "docs"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        env.json(&["space", "list"])["spaces"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let report = env.json(&["space", "delete", "docs", "--confirm", "docs"]);
    assert_eq!(report["space"], "docs");
    assert!(report["local_chunks"].as_u64().unwrap() >= 1, "{report}");
    assert_eq!(
        env.json(&["space", "list"])["spaces"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let out = env.amana(&["space", "delete", "docs", "--confirm", "docs"]);
    assert_eq!(out.status.code(), Some(1), "already gone");

    // The human output names what was done.
    env.json(&["space", "create", "more"]);
    let out = env.amana(&["space", "delete", "more", "--confirm", "more"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("deleted"), "{}", stdout(&out));

    env.json(&["community", "create", "Family"]);
    assert!(env
        .amana(&["community", "leave", "Family"])
        .status
        .success());
    assert_eq!(
        env.json(&["community", "list"])["communities"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        env.amana(&["community", "leave", "Family"]).status.code(),
        Some(1)
    );

    // The daemon runs the thumbnailer: the rescan is accepted.
    let out = env.amana(&["rescan"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn a_pairing_code_is_printed_and_the_socket_can_be_chosen() {
    let env = Env::new();
    env.init();
    let _daemon = env.start_daemon_net(&env.file("pass"));
    let pairing = env.json(&["remote", "pair"]);
    assert!(
        pairing["token"]
            .as_str()
            .unwrap()
            .starts_with("amana-pair:"),
        "{pairing}"
    );
    let human = env.amana(&["remote", "pair"]);
    assert!(human.status.success(), "{}", stderr(&human));
    assert!(stdout(&human).contains("amana-pair:"), "{}", stdout(&human));

    // The socket named explicitly (flag or variable) reaches the same daemon.
    let socket = env.data().join("run").join("amanad.sock");
    let out = Command::new(env!("CARGO_BIN_EXE_amana"))
        .arg("--socket")
        .arg(&socket)
        .arg("status")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let out = Command::new(env!("CARGO_BIN_EXE_amana"))
        .env("AMANAD_SOCKET", &socket)
        .arg("status")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let out = Command::new(env!("CARGO_BIN_EXE_amana"))
        .env("AMANAD_SOCKET", env.file("nowhere.sock"))
        .arg("--data-dir")
        .arg(env.data())
        .arg("status")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "a wrong socket is not guessed");
}

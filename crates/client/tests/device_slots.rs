//! A device logs in to an account with its name and passphrase, gives the node a secret of its
//! own, and the node unlocks the account for it after a restart, until the device is removed.

use std::sync::Arc;

use amana_client::{Client, ClientKey, ClientOptions};
use amana_node::{KdfParams, NetOptions, Node};
use tempfile::TempDir;

const PASS: &str = "correct horse battery";
const ALICE: &str = "alice has a long passphrase";
const SECRET: &str = "0101010101010101010101010101010101010101010101010101010101010101";

fn local_network() -> NetOptions {
    NetOptions {
        listen: vec!["127.0.0.1:0".parse().unwrap()],
        auto_sync: false,
        portmap: false,
        ..NetOptions::default()
    }
}

struct Daemon {
    admin: Arc<Node>,
    rt: tokio::runtime::Runtime,
    _dir: TempDir,
}

impl Daemon {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (node, _) =
            Node::init(&dir.path().join("node"), PASS, KdfParams::INSECURE_FAST).unwrap();
        let admin = Arc::new(node);
        let rt = tokio::runtime::Runtime::new().unwrap();
        admin
            .start_network(rt.handle().clone(), local_network())
            .unwrap();
        let handle = rt.handle().clone();
        admin
            .enable_accounts(
                Arc::new(move |account| {
                    account.start_network(handle.clone(), local_network())?;
                    Ok(())
                }),
                KdfParams::INSECURE_FAST,
            )
            .unwrap();
        admin.found_community("family").unwrap();
        Self {
            admin,
            rt,
            _dir: dir,
        }
    }

    fn ticket(&self) -> String {
        self.admin.net_info().unwrap().ticket
    }

    fn client(&self, keys: &TempDir, name: &str) -> (Client, String) {
        let key = ClientKey::load_or_create(&keys.path().join(name)).unwrap();
        let device = key.device_id().to_string();
        (
            Client::new(&self.ticket(), &key, ClientOptions::default()).unwrap(),
            device,
        )
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.admin.accounts_stop();
        self.admin.stop_network();
        let _ = &self.rt;
    }
}

/// Alice, enrolled from a first device (the one that creates the account).
fn with_alice(daemon: &Daemon, keys: &TempDir) {
    let issued = daemon.admin.account_create("alice", None, None).unwrap();
    let token = amana_client::EnrollToken::parse(&issued.token).expect("an enrollment token");
    let (first, _) = daemon.client(keys, "first");
    first.enroll(&token.code, ALICE).unwrap();
}

#[test]
fn a_device_logs_in_with_the_passphrase_and_the_node_unlocks_the_account_for_it() {
    let daemon = Daemon::start();
    let keys = tempfile::tempdir().unwrap();
    with_alice(&daemon, &keys);

    // A new device: refused until it gives the right name and passphrase.
    let (phone, phone_key) = daemon.client(&keys, "phone");
    assert!(phone.spaces().is_err());
    assert!(phone.login("alice", "not the passphrase", "phone").is_err());
    assert!(phone.login("nobody", ALICE, "phone").is_err());
    assert_eq!(phone.login("alice", ALICE, "phone").unwrap(), "alice");
    assert!(phone.spaces().unwrap().is_empty());
    // Not twice for the same key.
    assert!(phone.login("alice", ALICE, "phone").is_err());

    // It gives the node a secret of its own; a secret that is not 64 hexadecimal characters is
    // refused.
    assert!(phone.set_device_secret("short").is_err());
    phone.set_device_secret(SECRET).unwrap();
    // Unlocked already: nothing to do, and no error.
    phone.unlock_with_secret(SECRET).unwrap();

    // The account is locked (the daemon "restarted"): the phone cannot work, then unlocks it
    // with its secret, without the passphrase.
    daemon.admin.account_lock("alice").unwrap();
    assert!(phone.spaces().is_err());
    let other = "0202020202020202020202020202020202020202020202020202020202020202";
    assert!(phone.unlock_with_secret(other).is_err());
    assert!(phone.spaces().is_err());
    phone.unlock_with_secret(SECRET).unwrap();
    assert!(phone.spaces().unwrap().is_empty());

    // Logging out: the node forgets the device and its unlock secret by itself.
    let (tablet, _) = daemon.client(&keys, "tablet");
    tablet.login("alice", ALICE, "tablet").unwrap();
    tablet.set_device_secret(SECRET).unwrap();
    tablet.logout().unwrap();
    assert!(tablet.spaces().is_err());
    daemon.admin.account_lock("alice").unwrap();
    assert!(tablet.unlock_with_secret(SECRET).is_err());
    phone.unlock_with_secret(SECRET).unwrap();

    // Removing the device from the account takes its way of unlocking with it: even the right
    // secret no longer works, and neither does the device.
    daemon
        .admin
        .account_node("alice")
        .expect("unlocked by the phone")
        .remote_revoke(&phone_key)
        .unwrap();
    daemon.admin.account_lock("alice").unwrap();
    assert!(phone.unlock_with_secret(SECRET).is_err());
    assert!(phone.spaces().is_err());
}

#[test]
fn the_unlock_key_can_be_removed_alone_and_the_node_shows_who_has_one() {
    let daemon = Daemon::start();
    let keys = tempfile::tempdir().unwrap();
    with_alice(&daemon, &keys);
    let (phone, phone_key) = daemon.client(&keys, "phone");
    phone.login("alice", ALICE, "phone").unwrap();

    let alice = daemon.admin.account_node("alice").unwrap();
    let listed = |node: &Node| {
        node.remote_clients()
            .into_iter()
            .find(|c| c.device == phone_key)
            .expect("the phone is listed")
    };
    assert_eq!(listed(&alice).unlock_key, None);
    phone.set_device_secret(SECRET).unwrap();
    assert!(listed(&alice).unlock_key.is_some());

    // A wrong login is on the account's record; the phone's own key is not.
    let (stranger, _) = daemon.client(&keys, "stranger");
    assert!(stranger.login("alice", "not the passphrase", "x").is_err());
    let events = daemon.admin.accounts_info().unwrap().events;
    assert!(
        events
            .iter()
            .any(|e| e.account == "alice" && e.text.contains("login refused")),
        "{events:?}"
    );

    // Only the unlock key goes: the phone still works and stays listed.
    alice.remote_unlock_key_revoke(&phone_key[..16]).unwrap();
    assert_eq!(listed(&alice).unlock_key, None);
    assert!(phone.spaces().is_ok());
    // Nothing left to remove.
    assert!(alice.remote_unlock_key_revoke(&phone_key[..16]).is_err());
    // After a restart it needs the passphrase again (the node must be let go for that: it holds
    // the account's directory).
    drop(alice);
    daemon.admin.account_lock("alice").unwrap();
    assert!(phone.unlock_with_secret(SECRET).is_err());
    phone.unlock(ALICE).unwrap();
    assert!(phone.spaces().is_ok());
}

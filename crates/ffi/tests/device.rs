//! What the apps call, against a real node on the loopback interface: pairing a device with a
//! code, then the everyday file operations.

use amana_ffi::{
    device_public_key, diagnose, generate_device_key, invitation_token, login, pair,
    unlock_account, AmanaClient, AmanaError,
};
use amana_node::{KdfParams, NetOptions, Node};

const PASS: &str = "correct horse battery";

fn path(dir: &tempfile::TempDir, name: &str) -> String {
    dir.path().join(name).to_string_lossy().into_owned()
}

#[test]
fn a_phone_pairs_with_a_code_then_works_on_its_files() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let node_dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(node_dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = std::sync::Arc::new(node);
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
    let phone = tempfile::tempdir().unwrap();
    let key = generate_device_key();

    // The same 32 bytes are the same device; anything else is not a key.
    assert_eq!(key.len(), 32);
    let id = device_public_key(key.clone()).unwrap();
    assert_eq!(device_public_key(key.clone()).unwrap(), id);
    assert_ne!(device_public_key(generate_device_key()).unwrap(), id);
    assert!(device_public_key(vec![1, 2, 3]).is_err());

    // Not a pairing code, not an invitation.
    assert!(pair("nonsense".into(), key.clone(), "phone".into()).is_err());
    assert!(invitation_token("https://example.org/#nothing".into()).is_none());

    // Not paired: the node refuses the device.
    let ticket = node.net_info().unwrap().ticket;
    assert!(AmanaClient::connect(ticket.clone(), key.clone(), None)
        .and_then(|c| c.spaces())
        .is_err());

    let issued = node.pair_create("admin", None).unwrap();
    let paired = pair(issued.token, key.clone(), "phone".into()).unwrap();
    assert_eq!(paired.account, "admin");
    assert_eq!(paired.ticket, ticket);

    let app = AmanaClient::connect(paired.ticket, key, None).unwrap();
    assert!(app.spaces().unwrap().is_empty());
    assert!(app.create_space("docs".into()).unwrap().owned);
    assert!(matches!(
        app.create_space("docs".into()),
        Err(AmanaError::AlreadyExists(_))
    ));
    assert_eq!(app.latest_seq("docs".into()).unwrap(), None);

    let local = path(&phone, "hello.txt");
    std::fs::write(&local, b"hello").unwrap();
    let up = app
        .upload("docs".into(), "notes/hello.txt".into(), local.clone())
        .unwrap();
    assert_eq!(up.size, 5);
    // The hash of a local file is the one the node gives its copy: how the phone finds its own file.
    assert_eq!(amana_ffi::hash_file(local).unwrap(), up.content_hash);
    app.make_dir("docs".into(), "empty".into()).unwrap();
    let names: Vec<_> = app
        .list("docs".into(), String::new())
        .unwrap()
        .into_iter()
        .map(|e| (e.name, e.is_dir))
        .collect();
    assert!(names.contains(&("notes".to_string(), true)), "{names:?}");
    let tree = app.tree("docs".into()).unwrap();
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].content_hash, up.content_hash);
    assert!(app.latest_seq("docs".into()).unwrap().is_some());
    assert!(!app.history("docs".into()).unwrap().is_empty());

    app.rename(
        "docs".into(),
        "notes/hello.txt".into(),
        "notes/hi.txt".into(),
    )
    .unwrap();
    let copy = path(&phone, "copy.txt");
    let down = app
        .download("docs".into(), "notes/hi.txt".into(), copy.clone())
        .unwrap();
    assert_eq!(down.content_hash, up.content_hash);
    assert_eq!(std::fs::read(&copy).unwrap(), b"hello");

    // A failed download leaves no half file behind.
    let missing = path(&phone, "missing.txt");
    assert!(matches!(
        app.download("docs".into(), "nope.txt".into(), missing.clone()),
        Err(AmanaError::NotFound(_))
    ));
    assert!(!std::path::Path::new(&missing).exists());

    app.delete("docs".into(), "notes/hi.txt".into()).unwrap();
    assert!(app.tree("docs".into()).unwrap().is_empty());
    // The persons: none without a face index, and what is said about them is kept as one small
    // file for each correction (two devices correcting at once do not overwrite each other).
    assert!(app.people("docs".into(), 3, 50).unwrap().is_empty());
    app.people_name("docs".into(), "ab12@40,40".into(), "Léa".into())
        .unwrap();
    app.people_move("docs".into(), "ab12@40,40".into(), None)
        .unwrap();
    app.people_merge("docs".into(), "ab12@40,40".into(), "cd34@50,50".into())
        .unwrap();
    let fixes = app
        .list("docs".into(), ".index/_user/faces".into())
        .unwrap();
    assert_eq!(fixes.len(), 3);
    assert!(fixes.iter().all(|f| f.name.ends_with(".json")));
    assert!(app.people("docs".into(), 3, 50).unwrap().is_empty());
    // The account is unlocked: unlocking it again with the right passphrase is harmless.
    let _ = app.unlock(PASS.into());
    node.stop_network();
}

#[test]
fn a_paired_device_learns_the_relay_of_its_node_and_can_use_it() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let node_dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(node_dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = std::sync::Arc::new(node);
    let mut relay = amana_node::RelaySettings::new("https://relay.invalid");
    relay.auth_token = Some("secret".into());
    relay.quic_port = Some(7842);
    relay.online_wait = std::time::Duration::ZERO;
    node.start_network(
        rt.handle().clone(),
        NetOptions {
            listen: vec!["127.0.0.1:0".parse().unwrap()],
            auto_sync: false,
            portmap: false,
            relay: Some(relay),
            ..NetOptions::default()
        },
    )
    .unwrap();
    let key = generate_device_key();
    let issued = node.pair_create("admin", None).unwrap();
    let paired = pair(issued.token, key.clone(), "phone".into()).unwrap();

    let app = AmanaClient::connect(paired.ticket.clone(), key.clone(), None).unwrap();
    let learned = app.relay_info().unwrap().expect("the node has a relay");
    assert_eq!(learned.url, "https://relay.invalid");
    assert_eq!(learned.auth_token.as_deref(), Some("secret"));
    assert_eq!(learned.quic_port, Some(7842));

    // Handed back at the next connection, the device still works.
    let again = AmanaClient::connect(paired.ticket, key, Some(learned)).unwrap();
    assert!(again.spaces().unwrap().is_empty());
}

#[test]
fn the_diagnosis_says_how_the_node_was_reached_and_the_node_remembers_who_connected() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let node_dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(node_dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = std::sync::Arc::new(node);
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
    let key = generate_device_key();
    let ticket = node.net_info().unwrap().ticket;

    // Not authorized yet: the attempt is explained, and the node records the refusal.
    let before = diagnose(ticket.clone(), key.clone(), None);
    assert!(!before.reached);
    assert!(before.error.is_some());
    assert!(!before.node_addresses.is_empty());
    // Any key may knock, so the stranger is recorded as a connection; what it asked was refused.
    let seen = node.net_info().unwrap().clients;
    assert!(!seen.is_empty(), "{seen:?}");

    let issued = node.pair_create("admin", None).unwrap();
    pair(issued.token, key.clone(), "phone".into()).unwrap();
    let after = diagnose(ticket, key, None);
    assert!(after.reached, "{:?}", after.error);
    let used = after.paths.iter().find(|p| p.selected).expect("a path");
    assert_eq!(used.kind, "direct");
    assert!(used.addr.starts_with("127.0.0.1:"), "{}", used.addr);

    // The node, on its side, knows the path too: that is what stays right behind a proxy.
    let clients = node.net_info().unwrap().clients;
    let ok = clients
        .iter()
        .find(|c| c.authorized)
        .expect("an accepted client");
    assert!(ok.requests >= 1);
    assert!(
        ok.paths.iter().any(|p| p.selected && p.kind == "direct"),
        "{ok:?}"
    );
}

#[test]
fn a_phone_logs_in_with_the_passphrase_and_keeps_a_secret_of_its_own() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let node_dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(node_dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = std::sync::Arc::new(node);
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
    let key = generate_device_key();
    let ticket = format!("  {}\n", node.net_info().unwrap().ticket);

    // The wrong passphrase, the wrong account: refused.
    assert!(login(
        ticket.clone(),
        key.clone(),
        "admin".into(),
        "wrong passphrase".into(),
        "phone".into()
    )
    .is_err());
    assert!(login(
        ticket.clone(),
        key.clone(),
        "nobody".into(),
        PASS.into(),
        "phone".into()
    )
    .is_err());

    // The right ones: the device is authorized, and the ticket comes back cleaned up.
    let paired = login(
        ticket,
        key.clone(),
        "admin".into(),
        PASS.into(),
        "phone".into(),
    )
    .unwrap();
    assert_eq!(paired.account, "admin");
    assert!(
        paired.ticket.starts_with("amana-peer:") && !paired.ticket.contains(char::is_whitespace)
    );

    // A secret of its own; a connection that unlocks with it first, then works.
    let secret = "ab".repeat(32);
    let app = AmanaClient::connect(paired.ticket.clone(), key.clone(), None).unwrap();
    assert!(app.set_device_secret("short".into()).is_err());
    app.set_device_secret(secret.clone()).unwrap();
    let again =
        AmanaClient::connect_unlocking(paired.ticket.clone(), key.clone(), None, Some(secret))
            .unwrap();
    assert!(again.spaces().unwrap().is_empty());
    // A secret the node does not accept does not stop a node that is not locked.
    let other = "cd".repeat(32);
    assert!(
        AmanaClient::connect_unlocking(paired.ticket.clone(), key.clone(), None, Some(other))
            .is_ok()
    );
    assert!(AmanaClient::connect_unlocking(paired.ticket.clone(), key.clone(), None, None).is_ok());
    // The passphrase unlocks too (nothing to do here: the node is not locked).
    let _ = unlock_account(paired.ticket, key, None, PASS.into());
    node.stop_network();
}

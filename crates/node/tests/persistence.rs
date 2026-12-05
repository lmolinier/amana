//! The node survives restarts, protects its data at rest and recovers from the 24 words.

use std::{fs, path::Path};

use amana_node::{KdfParams, Node, NodeError};

const PASS: &str = "correct horse battery";
const FAST: KdfParams = KdfParams::INSECURE_FAST;

fn init(dir: &Path) -> (Node, String) {
    Node::init(dir, PASS, FAST).unwrap()
}

fn read(node: &Node, space: &str, path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    node.read_file(space, path, &mut out).unwrap();
    out
}

fn all_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(all_files(&path));
        } else {
            out.push(path);
        }
    }
    out
}

fn all_dirs(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.push(path.clone());
            out.extend(all_dirs(&path));
        }
    }
    out
}

#[test]
fn everything_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (spaces_before, id_before) = {
        let (node, mnemonic) = init(dir.path());
        assert_eq!(mnemonic.split_whitespace().count(), 24);
        node.create_space("docs").unwrap();
        node.add_file("docs", "letters/grandma.txt", &b"dear grandma"[..])
            .unwrap();
        node.add_file("docs", "letters/grandma.txt", &b"dear grandma, v2"[..])
            .unwrap();
        node.found_community("Family").unwrap();
        (node.spaces(), node.status().member_id)
    };

    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.status().member_id, id_before);
    assert_eq!(node.spaces(), spaces_before);
    assert_eq!(
        read(&node, "docs", "letters/grandma.txt"),
        b"dear grandma, v2"
    );
    assert_eq!(node.history("docs").unwrap().len(), 2);
    let communities = node.communities();
    assert_eq!(communities.len(), 1);
    assert_eq!(communities[0].name, "Family");
    assert_eq!(communities[0].my_role, "admin");

    // Writing can continue after reopening.
    node.add_file("docs", "other.txt", &b"x"[..]).unwrap();
    assert_eq!(node.history("docs").unwrap().len(), 3);
}

#[test]
fn wrong_passphrase_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    drop(init(dir.path()));
    assert!(matches!(
        Node::open(dir.path(), "another passphrase"),
        Err(NodeError::WrongPassphrase)
    ));
}

#[test]
fn opening_without_a_node_says_so() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        Node::open(dir.path(), PASS),
        Err(NodeError::NotInitialized)
    ));
}

#[test]
fn only_one_process_can_use_a_node_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let (first, _) = init(dir.path());
    assert!(matches!(
        Node::open(dir.path(), PASS),
        Err(NodeError::Locked)
    ));
    drop(first);
    assert!(Node::open(dir.path(), PASS).is_ok());
}

#[test]
fn init_and_recover_refuse_to_overwrite_an_existing_node() {
    let dir = tempfile::tempdir().unwrap();
    let (node, mnemonic) = init(dir.path());
    drop(node);
    assert!(matches!(
        Node::init(dir.path(), PASS, FAST),
        Err(NodeError::AlreadyInitialized)
    ));
    assert!(matches!(
        Node::recover(dir.path(), &mnemonic, PASS, FAST),
        Err(NodeError::AlreadyInitialized)
    ));
}

#[test]
fn weak_passphrases_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        Node::init(dir.path(), "short", FAST),
        Err(NodeError::Invalid(_))
    ));
    assert!(!Node::is_initialized(dir.path()));
}

#[test]
fn nothing_readable_is_left_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let marker = "CONFIDENTIAL-MARKER-0123456789";
    let (node, mnemonic) = init(dir.path());
    node.create_space("secret-space-named").unwrap();
    node.found_community("secret-community").unwrap();
    node.add_file(
        "secret-space-named",
        "private-folder/private-file.txt",
        marker.as_bytes(),
    )
    .unwrap();
    drop(node);

    let words: Vec<&str> = mnemonic.split_whitespace().collect();
    for path in all_files(dir.path()) {
        let bytes = fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for needle in [
            marker,
            "secret-space",
            "secret-community",
            "private-folder",
            "private-file",
            words[0],
        ] {
            // The 24 words are written nowhere. (A word from the list may appear by chance in
            // encrypted bytes: we look for the phrase, not an isolated word.)
            if needle == words[0] {
                assert!(!text.contains(&words[..3].join(" ")), "{}", path.display());
            } else {
                assert!(
                    !text.contains(needle),
                    "{needle:?} readable in {}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn data_files_are_private_to_the_owner() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("amana");
    let (node, _) = Node::init(&data, PASS, FAST).unwrap();
    node.create_space("docs").unwrap();
    node.add_file("docs", "a.txt", &b"x"[..]).unwrap();
    drop(node);

    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&data), 0o700);
    for dir in all_dirs(&data) {
        assert_eq!(mode(&dir) & 0o077, 0, "{} is open to others", dir.display());
    }
    for path in all_files(&data) {
        assert_eq!(
            mode(&path) & 0o077,
            0,
            "{} is readable by others",
            path.display()
        );
    }
}

#[test]
fn a_tampered_state_file_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    {
        let (node, _) = init(dir.path());
        node.create_space("docs").unwrap();
    }
    let state = dir.path().join("state/state.bin");
    let mut bytes = fs::read(&state).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 1;
    fs::write(&state, bytes).unwrap();
    assert!(matches!(
        Node::open(dir.path(), PASS),
        Err(NodeError::Corrupted(_))
    ));
}

#[test]
fn a_lost_device_is_recovered_from_the_24_words() {
    let dir = tempfile::tempdir().unwrap();
    let (original_id, mnemonic) = {
        let (node, mnemonic) = init(dir.path());
        node.create_space("photos").unwrap();
        node.add_file("photos", "2026/summer.jpg", &b"sun"[..])
            .unwrap();
        node.add_file("photos", "2026/winter.jpg", &b"snow"[..])
            .unwrap();
        (node.status().member_id, mnemonic)
    };

    // The vault and local state are lost; the chunks and versions were retrieved from other
    // members and put back in place.
    fs::remove_file(dir.path().join("identity.vault")).unwrap();
    fs::remove_dir_all(dir.path().join("state")).unwrap();

    let node = Node::recover(dir.path(), &mnemonic, "new passphrase", FAST).unwrap();
    assert_eq!(node.status().member_id, original_id);
    let spaces = node.spaces();
    assert_eq!(spaces.len(), 1);
    assert!(spaces[0].name.starts_with("recovered-"));
    assert!(spaces[0].owned);
    let name = spaces[0].name.clone();
    assert_eq!(read(&node, &name, "2026/summer.jpg"), b"sun");
    assert_eq!(read(&node, &name, "2026/winter.jpg"), b"snow");
    node.add_file(&name, "2026/back.jpg", &b"back again"[..])
        .unwrap();
    drop(node);

    // The recovery was saved: the new passphrase works, the old one does not.
    assert!(Node::open(dir.path(), "new passphrase").is_ok());
    assert!(Node::open(dir.path(), PASS).is_err());
}

#[test]
fn recovering_with_the_wrong_words_gives_a_different_empty_identity() {
    let dir = tempfile::tempdir().unwrap();
    let original_id = {
        let (node, _) = init(dir.path());
        node.create_space("photos").unwrap();
        node.add_file("photos", "a.jpg", &b"x"[..]).unwrap();
        node.status().member_id
    };
    fs::remove_file(dir.path().join("identity.vault")).unwrap();
    fs::remove_dir_all(dir.path().join("state")).unwrap();

    let stranger_words = amana_identity::MemberSeed::generate().to_mnemonic();
    let node = Node::recover(dir.path(), &stranger_words, PASS, FAST).unwrap();
    assert_ne!(node.status().member_id, original_id);
    assert!(node.spaces().is_empty(), "Alice's spaces are not his");

    assert!(matches!(
        Node::recover(
            tempfile::tempdir().unwrap().path(),
            "this is not a valid phrase",
            PASS,
            FAST
        ),
        Err(NodeError::Identity(_))
    ));
}

#[test]
fn concurrent_writes_through_the_node_never_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = init(dir.path());
    node.create_space("docs").unwrap();
    std::thread::scope(|scope| {
        for worker in 0..4 {
            let node = &node;
            scope.spawn(move || {
                for i in 0..6 {
                    node.add_file("docs", &format!("w{worker}/f{i}"), &b"x"[..])
                        .unwrap();
                }
            });
        }
    });
    assert_eq!(node.history("docs").unwrap().len(), 24);
    for worker in 0..4 {
        assert_eq!(node.list("docs", &format!("w{worker}")).unwrap().len(), 6);
    }
}

#[test]
fn names_and_lookups_are_validated() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = init(dir.path());
    assert!(matches!(node.create_space(""), Err(NodeError::Invalid(_))));
    assert!(matches!(
        node.create_space("a\nb"),
        Err(NodeError::Invalid(_))
    ));
    node.create_space("ok").unwrap();
    assert!(matches!(
        node.create_space("ok"),
        Err(NodeError::SpaceExists(_))
    ));
    assert!(matches!(
        node.list("absent", ""),
        Err(NodeError::NoSuchSpace(_))
    ));
    assert!(matches!(
        node.add_file("ok", "../outside", &b"x"[..]),
        Err(NodeError::Library(_))
    ));
}

#[test]
fn a_state_file_from_the_previous_format_is_migrated() {
    use amana_community::Community;
    use amana_crypto::aead;
    use amana_identity::MemberSeed;
    use amana_library::Space;
    use amana_shared_kernel::{canonical, Timestamp};
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().unwrap();
    let (node, mnemonic) = init(dir.path());
    let member_id = node.status().member_id;
    drop(node);

    // Builds a state in the previous format (spaces, communities, pending memberships),
    // encrypted the way the node does it.
    let identity = MemberSeed::from_mnemonic(&mnemonic).unwrap().identity();
    let space = Space::create(&identity);
    let space_id = space.id().to_string();
    let community = Community::found(&identity, "Old", Timestamp::from_secs(1)).unwrap();
    let mut spaces = BTreeMap::new();
    spaces.insert("old".to_string(), space);
    let old_state = (
        spaces,
        vec![community.to_v1()],
        Vec::<amana_community::Invitation>::new(),
    );
    let plain = canonical::encode(&old_state).unwrap();
    let key = identity.derive_local_key("state");
    let sealed = aead::seal(&key, &plain, b"amana/v1/node-state");
    fs::write(dir.path().join("state/state.bin"), sealed).unwrap();

    // The node reads the old format and completes it with a device identity.
    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.status().member_id, member_id);
    let spaces = node.spaces();
    assert_eq!((spaces.len(), spaces[0].name.as_str()), (1, "old"));
    assert_eq!(spaces[0].id, space_id);
    assert_eq!(node.communities()[0].name, "Old");
    drop(node);

    // It rewrote the state in the current format: the second opening is identical.
    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.spaces()[0].name, "old");
    node.add_file("old", "a.txt", &b"ok"[..]).unwrap();
}

#[test]
fn a_state_file_from_before_demotions_is_migrated_with_its_device() {
    use amana_community::{Community, CommunityV1, Invitation};
    use amana_crypto::aead;
    use amana_identity::{DeviceCert, MemberSeed};
    use amana_library::Space;
    use amana_shared_kernel::{canonical, Timestamp};
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().unwrap();
    let (node, mnemonic) = init(dir.path());
    drop(node);
    let state_file = dir.path().join("state/state.bin");

    // Without communities or peers the current layout and the one before it are the same
    // bytes: read the state in the old layout, add a community in it, and seal it again.
    let identity = MemberSeed::from_mnemonic(&mnemonic).unwrap().identity();
    let key = identity.derive_local_key("state");
    let aad = b"amana/v1/node-state";
    let stored = aead::open(&key, &fs::read(&state_file).unwrap(), aad).unwrap();
    type Before = (
        BTreeMap<String, Space>,
        Vec<CommunityV1>,
        Vec<Invitation>,
        Option<[u8; 32]>,
        Option<DeviceCert>,
        Vec<()>,
    );
    let mut before: Before = canonical::decode_exact(&stored).unwrap();
    let founded = Community::found(&identity, "Before", Timestamp::from_secs(1)).unwrap();
    before.1.push(founded.to_v1());
    let plain = canonical::encode(&before).unwrap();
    fs::write(&state_file, aead::seal(&key, &plain, aad)).unwrap();

    // The node reads it with its community, and rewrites it in the current layout, with the
    // same device.
    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.communities()[0].name, "Before");
    node.create_space("later").unwrap();
    drop(node);
    let stored = aead::open(&key, &fs::read(&state_file).unwrap(), aad).unwrap();
    type After = (
        BTreeMap<String, Space>,
        Vec<Community>,
        Vec<Invitation>,
        Option<[u8; 32]>,
        Option<DeviceCert>,
        Vec<()>,
    );
    let after: After = canonical::decode_exact(&stored).unwrap();
    assert_eq!(after.1.len(), 1);
    assert_eq!(after.3, before.3);
    assert!(after.4.is_some());
    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.communities()[0].name, "Before");
}

/// Changes made at the same time from several threads are all on disk afterwards: the state is
/// written without holding the lock that readers need, and no write may undo a later one.
#[test]
fn changes_made_at_the_same_time_are_all_on_disk_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = init(dir.path());
    let node = std::sync::Arc::new(node);
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let node = node.clone();
            std::thread::spawn(move || {
                for i in 0..5 {
                    node.create_space(&format!("space-{t}-{i}")).unwrap();
                    // Readers are not held up by the writes.
                    assert!(!node.spaces().is_empty());
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(node.spaces().len(), 40);
    drop(node);

    let reopened = Node::open(dir.path(), PASS).unwrap();
    let mut names: Vec<String> = reopened.spaces().into_iter().map(|s| s.name).collect();
    names.sort();
    assert_eq!(names.len(), 40, "every change was written");
}

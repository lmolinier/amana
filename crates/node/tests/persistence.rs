//! Le nœud survit aux redémarrages, protège ses données au repos et se récupère
//! depuis les 24 mots.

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
        node.add_file("docs", "lettres/mamie.txt", &b"chere mamie"[..])
            .unwrap();
        node.add_file("docs", "lettres/mamie.txt", &b"chere mamie, v2"[..])
            .unwrap();
        node.found_community("Famille").unwrap();
        (node.spaces(), node.status().member_id)
    };

    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.status().member_id, id_before);
    assert_eq!(node.spaces(), spaces_before);
    assert_eq!(read(&node, "docs", "lettres/mamie.txt"), b"chere mamie, v2");
    assert_eq!(node.history("docs").unwrap().len(), 2);
    let communities = node.communities();
    assert_eq!(communities.len(), 1);
    assert_eq!(communities[0].name, "Famille");
    assert_eq!(communities[0].my_role, "admin");

    // On peut continuer à écrire après la réouverture.
    node.add_file("docs", "autre.txt", &b"x"[..]).unwrap();
    assert_eq!(node.history("docs").unwrap().len(), 3);
}

#[test]
fn wrong_passphrase_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    drop(init(dir.path()));
    assert!(matches!(
        Node::open(dir.path(), "une autre phrase"),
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
        Node::init(dir.path(), "court", FAST),
        Err(NodeError::Invalid(_))
    ));
    assert!(!Node::is_initialized(dir.path()));
}

#[test]
fn nothing_readable_is_left_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let marker = "MARQUEUR-CONFIDENTIEL-0123456789";
    let (node, mnemonic) = init(dir.path());
    node.create_space("espace-secret-nommé").unwrap();
    node.found_community("communauté-secrète").unwrap();
    node.add_file(
        "espace-secret-nommé",
        "dossier-prive/fichier-prive.txt",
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
            "espace-secret",
            "communauté-secrète",
            "dossier-prive",
            "fichier-prive",
            words[0],
        ] {
            // Les 24 mots ne sont écrits nulle part. (Un mot de la liste peut apparaître par
            // hasard dans des octets chiffrés: on cherche la phrase, pas un mot isolé.)
            if needle == words[0] {
                assert!(!text.contains(&words[..3].join(" ")), "{}", path.display());
            } else {
                assert!(
                    !text.contains(needle),
                    "{needle:?} lisible dans {}",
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
        assert_eq!(
            mode(&dir) & 0o077,
            0,
            "{} est ouvert aux autres",
            dir.display()
        );
    }
    for path in all_files(&data) {
        assert_eq!(
            mode(&path) & 0o077,
            0,
            "{} est lisible par d'autres",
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
        node.add_file("photos", "2026/ete.jpg", &b"soleil"[..])
            .unwrap();
        node.add_file("photos", "2026/hiver.jpg", &b"neige"[..])
            .unwrap();
        (node.status().member_id, mnemonic)
    };

    // Le coffre et l'état local sont perdus; les chunks et les versions ont été retrouvés
    // chez d'autres membres et remis en place.
    fs::remove_file(dir.path().join("identity.vault")).unwrap();
    fs::remove_dir_all(dir.path().join("state")).unwrap();

    let node = Node::recover(dir.path(), &mnemonic, "nouvelle phrase secrète", FAST).unwrap();
    assert_eq!(node.status().member_id, original_id);
    let spaces = node.spaces();
    assert_eq!(spaces.len(), 1);
    assert!(spaces[0].name.starts_with("recovered-"));
    assert!(spaces[0].owned);
    let name = spaces[0].name.clone();
    assert_eq!(read(&node, &name, "2026/ete.jpg"), b"soleil");
    assert_eq!(read(&node, &name, "2026/hiver.jpg"), b"neige");
    node.add_file(&name, "2026/retour.jpg", &b"de retour"[..])
        .unwrap();
    drop(node);

    // La récupération a été enregistrée: la nouvelle phrase fonctionne, l'ancienne non.
    assert!(Node::open(dir.path(), "nouvelle phrase secrète").is_ok());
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
    assert!(
        node.spaces().is_empty(),
        "les espaces d'Alice ne sont pas les siens"
    );

    assert!(matches!(
        Node::recover(
            tempfile::tempdir().unwrap().path(),
            "ceci n'est pas une phrase valide",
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
        node.add_file("ok", "../hors", &b"x"[..]),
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

    // Fabrique un état au format précédent (espaces, communautés, adhésions en attente),
    // chiffré comme le fait le nœud.
    let identity = MemberSeed::from_mnemonic(&mnemonic).unwrap().identity();
    let space = Space::create(&identity);
    let space_id = space.id().to_string();
    let community = Community::found(&identity, "Ancienne", Timestamp::from_secs(1)).unwrap();
    let mut spaces = BTreeMap::new();
    spaces.insert("ancien".to_string(), space);
    let old_state = (
        spaces,
        vec![community],
        Vec::<amana_community::Invitation>::new(),
    );
    let plain = canonical::encode(&old_state).unwrap();
    let key = identity.derive_local_key("state");
    let sealed = aead::seal(&key, &plain, b"amana/v1/node-state");
    fs::write(dir.path().join("state/state.bin"), sealed).unwrap();

    // Le nœud relit l'ancien format et complète avec une identité d'appareil.
    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.status().member_id, member_id);
    let spaces = node.spaces();
    assert_eq!((spaces.len(), spaces[0].name.as_str()), (1, "ancien"));
    assert_eq!(spaces[0].id, space_id);
    assert_eq!(node.communities()[0].name, "Ancienne");
    drop(node);

    // Il a réécrit l'état au format courant: la deuxième ouverture est identique.
    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.spaces()[0].name, "ancien");
    node.add_file("ancien", "a.txt", &b"ok"[..]).unwrap();
}

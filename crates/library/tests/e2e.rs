//! Scénarios complets: identités, espaces, fichiers, partage, rotation, corruption.

use std::sync::Arc;

use amana_identity::{MemberIdentity, MemberSeed};
use amana_library::{
    ChunkingConfig, EntryKind, Epoch, Head, HeadBody, HeadStore, HistoryAccess, Library,
    LibraryError, MemoryHeadStore, Space,
};
use amana_shared_kernel::{FixedClock, Timestamp};
use amana_storage::{ChunkId, ChunkStore, MemoryChunkStore};
use amana_store_fs::FsChunkStore;

struct World {
    chunks: Arc<MemoryChunkStore>,
    heads: Arc<MemoryHeadStore>,
    clock: Arc<FixedClock>,
    library: Library,
}

fn world() -> World {
    let chunks = Arc::new(MemoryChunkStore::new());
    let heads = Arc::new(MemoryHeadStore::new());
    let clock = Arc::new(FixedClock::new(Timestamp::from_secs(1_000)));
    let library = Library::new(
        chunks.clone(),
        heads.clone(),
        clock.clone(),
        // Petits chunks pour obtenir plusieurs blocs avec peu de données.
        ChunkingConfig::new(1024, 4096, 16384).unwrap(),
    );
    World {
        chunks,
        heads,
        clock,
        library,
    }
}

fn person() -> MemberIdentity {
    MemberSeed::generate().identity()
}

/// Données pseudo-aléatoires reproductibles (xorshift), pour un découpage réaliste.
fn data(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn read(w: &World, space: &Space, path: &str) -> Result<Vec<u8>, LibraryError> {
    let mut out = Vec::new();
    w.library.read_file(space, path, &mut out)?;
    Ok(out)
}

#[test]
fn add_then_read_roundtrip_across_many_chunks() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let content = data(300_000, 1);

    let info = w
        .library
        .add_file(&space, &alice, "photos/2026/ete.jpg", content.as_slice())
        .unwrap();
    assert_eq!(info.size, 300_000);
    assert!(info.chunk_count > 10, "{} chunks", info.chunk_count);
    assert_eq!(read(&w, &space, "photos/2026/ete.jpg").unwrap(), content);
}

#[test]
fn empty_and_tiny_files() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let info = w
        .library
        .add_file(&space, &alice, "vide.txt", &b""[..])
        .unwrap();
    assert_eq!((info.size, info.chunk_count), (0, 0));
    assert!(read(&w, &space, "vide.txt").unwrap().is_empty());

    w.library
        .add_file(&space, &alice, "petit.txt", &b"x"[..])
        .unwrap();
    assert_eq!(read(&w, &space, "petit.txt").unwrap(), b"x");
}

#[test]
fn listing_and_stat() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    assert!(w.library.list(&space, "").unwrap().is_empty());

    w.library
        .add_file(&space, &alice, "a.txt", &b"aa"[..])
        .unwrap();
    w.library
        .add_file(&space, &alice, "docs/b.txt", &b"bbb"[..])
        .unwrap();
    w.library
        .add_file(&space, &alice, "docs/c.txt", &b"cccc"[..])
        .unwrap();

    let root = w.library.list(&space, "/").unwrap();
    let names: Vec<_> = root.iter().map(|e| (e.name.as_str(), e.kind)).collect();
    assert_eq!(
        names,
        vec![("a.txt", EntryKind::File), ("docs", EntryKind::Directory)]
    );
    let docs = w.library.list(&space, "docs").unwrap();
    assert_eq!(docs.len(), 2);
    assert_eq!(docs[1].size, Some(4));
    assert!(matches!(
        w.library.list(&space, "a.txt"),
        Err(LibraryError::NotADirectory(_))
    ));
    assert!(matches!(
        w.library.list(&space, "absent"),
        Err(LibraryError::NotFound(_))
    ));
    assert_eq!(w.library.stat(&space, "docs/b.txt").unwrap().size, 3);
    assert!(matches!(
        w.library.stat(&space, "docs"),
        Err(LibraryError::NotAFile(_))
    ));
}

#[test]
fn every_write_creates_a_version_and_old_versions_stay_readable() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);

    w.library
        .add_file(&space, &alice, "note.txt", &b"version 1"[..])
        .unwrap();
    w.clock.advance(60);
    w.library
        .add_file(&space, &alice, "note.txt", &b"version 2"[..])
        .unwrap();
    w.clock.advance(60);
    w.library
        .add_file(&space, &alice, "autre.txt", &b"x"[..])
        .unwrap();

    let history = w.library.history(&space).unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(
        history.iter().map(|h| h.seq).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert!(history[0].timestamp < history[1].timestamp);

    assert_eq!(read(&w, &space, "note.txt").unwrap(), b"version 2");
    let mut old = Vec::new();
    w.library
        .read_file_at(&space, &history[0].version, "note.txt", &mut old)
        .unwrap();
    assert_eq!(old, b"version 1");
    // À la première version, l'autre fichier n'existait pas encore.
    assert!(matches!(
        w.library
            .read_file_at(&space, &history[0].version, "autre.txt", &mut Vec::new()),
        Err(LibraryError::NotFound(_))
    ));
}

#[test]
fn a_small_edit_only_stores_the_changed_chunks() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let mut content = data(200_000, 7);

    let first = w
        .library
        .add_file(&space, &alice, "gros.bin", content.as_slice())
        .unwrap();
    assert!(first.chunk_count >= 20, "{} chunks", first.chunk_count);

    // Ré-ajouter exactement le même contenu: aucun nouveau chunk de données.
    let before = w.chunks.len();
    w.library
        .add_file(&space, &alice, "gros.bin", content.as_slice())
        .unwrap();
    assert_eq!(
        w.chunks.len() - before,
        1,
        "seul le dossier racine est réécrit"
    );

    // Modifier quelques octets au milieu: un à trois chunks de données seulement.
    for b in &mut content[100_000..100_010] {
        *b ^= 0xFF;
    }
    let before = w.chunks.len();
    let edited = w
        .library
        .add_file(&space, &alice, "gros.bin", content.as_slice())
        .unwrap();
    let created = w.chunks.len() - before;
    assert!(
        created <= 4,
        "{created} nouveaux objets pour 10 octets modifiés"
    );
    assert_eq!(read(&w, &space, "gros.bin").unwrap(), content);
    assert_ne!(edited.content_hash, first.content_hash);
}

#[test]
fn removal_hides_the_file_but_history_keeps_it() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    w.library
        .add_file(&space, &alice, "dossier/a.txt", &b"a"[..])
        .unwrap();
    w.library
        .add_file(&space, &alice, "dossier/b.txt", &b"b"[..])
        .unwrap();

    w.library.remove(&space, &alice, "dossier/a.txt").unwrap();
    assert!(matches!(
        read(&w, &space, "dossier/a.txt"),
        Err(LibraryError::NotFound(_))
    ));
    assert_eq!(read(&w, &space, "dossier/b.txt").unwrap(), b"b");
    let first = w.library.history(&space).unwrap()[0].version;
    let mut old = Vec::new();
    w.library
        .read_file_at(&space, &first, "dossier/a.txt", &mut old)
        .unwrap();
    assert_eq!(old, b"a");

    // Supprimer un dossier entier.
    w.library.remove(&space, &alice, "dossier").unwrap();
    assert!(w.library.list(&space, "").unwrap().is_empty());
    assert!(matches!(
        w.library.remove(&space, &alice, "dossier"),
        Err(LibraryError::NotFound(_))
    ));
}

#[test]
fn path_conflicts_are_reported() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    w.library
        .add_file(&space, &alice, "f.txt", &b"x"[..])
        .unwrap();
    w.library
        .add_file(&space, &alice, "d/g.txt", &b"x"[..])
        .unwrap();

    assert!(matches!(
        w.library.add_file(&space, &alice, "f.txt/sous", &b"x"[..]),
        Err(LibraryError::NotADirectory(_))
    ));
    assert!(matches!(
        w.library.add_file(&space, &alice, "d", &b"x"[..]),
        Err(LibraryError::IsADirectory(_))
    ));
    for bad in ["", "/", "a/../b", "a//b"] {
        assert!(
            matches!(
                w.library.add_file(&space, &alice, bad, &b"x"[..]),
                Err(LibraryError::InvalidPath(_))
            ),
            "{bad:?}"
        );
    }
    assert!(matches!(
        read(&w, &space, "absent.txt"),
        Err(LibraryError::NotFound(_))
    ));
    assert!(matches!(
        read(&w, &space, "d"),
        Err(LibraryError::NotAFile(_))
    ));
}

#[test]
fn a_reader_with_a_grant_reads_but_cannot_write() {
    let w = world();
    let (alice, bob, eve) = (person(), person(), person());
    let mut space = Space::create(&alice);
    let content = data(50_000, 3);
    w.library
        .add_file(&space, &alice, "partage/photo.jpg", content.as_slice())
        .unwrap();

    let grant = space
        .grant_to(
            &alice,
            &bob.public(),
            HistoryAccess::CurrentOnly,
            Timestamp::from_secs(1_001),
        )
        .unwrap();
    let bobs = Space::from_grant(&grant, &bob).unwrap();
    assert_eq!(read(&w, &bobs, "partage/photo.jpg").unwrap(), content);
    assert_eq!(w.library.list(&bobs, "partage").unwrap().len(), 1);
    assert!(matches!(
        w.library.add_file(&bobs, &bob, "intrus.txt", &b"x"[..]),
        Err(LibraryError::NotOwner)
    ));
    assert!(matches!(
        w.library.remove(&bobs, &bob, "partage/photo.jpg"),
        Err(LibraryError::NotOwner)
    ));

    // Eve ne peut pas ouvrir le partage de Bob.
    assert!(Space::from_grant(&grant, &eve).is_err());
}

#[test]
fn a_storage_host_without_keys_cannot_read_anything() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let secret = b"ceci est confidentiel: numero de securite sociale 1 23 45".to_vec();
    w.library
        .add_file(&space, &alice, "prive/secret.txt", secret.as_slice())
        .unwrap();

    // L'hébergeur voit tous les chunks et tous les heads, mais aucune clé.
    for id in w.chunks.ids().unwrap() {
        let bytes = w.chunks.get(&id).unwrap();
        assert!(
            !bytes
                .windows(10)
                .any(|win| secret.windows(10).any(|s| s == win)),
            "du clair apparaît dans un chunk"
        );
        assert!(
            !String::from_utf8_lossy(&bytes).contains("secret.txt"),
            "un nom de fichier apparaît dans un chunk"
        );
    }
    // Un intrus qui connaît l'identifiant de l'espace mais pas l'identité d'Alice ne lit
    // rien: ses clés dérivées sont différentes et le propriétaire des heads ne correspond pas.
    let intruder = Space::recover(&person(), space.id(), Epoch::FIRST);
    assert!(w.library.list(&intruder, "").is_err());
    assert!(read(&w, &intruder, "prive/secret.txt").is_err());
}

#[test]
fn forged_heads_are_rejected_on_read() {
    let w = world();
    let (alice, mallory) = (person(), person());
    let space = Space::create(&alice);
    w.library
        .add_file(&space, &alice, "a.txt", &b"vrai"[..])
        .unwrap();

    // Mallory contrôle l'hébergeur de heads et publie un head signé par elle.
    let latest = w.heads.latest(&space.id()).unwrap().unwrap();
    let fake_root = ChunkId::of(b"racine truquee");
    let forged = Head::sign(
        &mallory,
        HeadBody {
            space: space.id(),
            epoch: Epoch::FIRST,
            seq: latest.body.seq + 1,
            prev: Some(latest.hash()),
            root: fake_root,
            author: mallory.id(),
            timestamp: Timestamp::from_secs(2_000),
        },
    )
    .unwrap();
    w.heads.append(&forged).unwrap();

    assert!(matches!(
        read(&w, &space, "a.txt"),
        Err(LibraryError::InvalidHead)
    ));
    assert!(matches!(
        w.library.list(&space, ""),
        Err(LibraryError::InvalidHead)
    ));
}

#[test]
fn a_corrupted_chunk_is_detected() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let content = data(30_000, 5);
    w.library
        .add_file(&space, &alice, "f.bin", content.as_slice())
        .unwrap();

    // On altère un des chunks de données.
    let victim = w
        .chunks
        .ids()
        .unwrap()
        .into_iter()
        .max_by_key(|id| w.chunks.get(id).map(|b| b.len()).unwrap_or(0))
        .unwrap();
    let mut bytes = w.chunks.get(&victim).unwrap();
    bytes[40] ^= 1;
    w.chunks.corrupt(&victim, bytes);

    assert!(matches!(
        read(&w, &space, "f.bin"),
        Err(LibraryError::Storage(
            amana_storage::StorageError::Corrupted(_)
        ))
    ));
}

#[test]
fn revoking_a_reader_protects_new_data_after_resealing() {
    let w = world();
    let (alice, bob, carol) = (person(), person(), person());
    let mut space = Space::create(&alice);
    let t = |s| Timestamp::from_secs(s);

    w.library
        .add_file(&space, &alice, "docs/ancien.txt", &b"avant"[..])
        .unwrap();
    let v1 = w.library.history(&space).unwrap()[0].version;

    let g_bob = space
        .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1_001))
        .unwrap();
    let g_carol = space
        .grant_to(
            &alice,
            &carol.public(),
            HistoryAccess::CurrentOnly,
            t(1_001),
        )
        .unwrap();
    let mut bobs = Space::from_grant(&g_bob, &bob).unwrap();
    let mut carols = Space::from_grant(&g_carol, &carol).unwrap();
    assert_eq!(read(&w, &bobs, "docs/ancien.txt").unwrap(), b"avant");

    // Alice retire Bob, ré-encrypte l'arbre, puis publie du nouveau contenu.
    let rotation = space.revoke_reader(&alice, bob.id()).unwrap();
    assert_eq!(
        rotation
            .remaining_readers
            .iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
        vec![carol.id()]
    );
    w.library.reseal_tree(&space, &alice).unwrap();
    w.library
        .add_file(&space, &alice, "docs/nouveau.txt", &b"apres"[..])
        .unwrap();

    // Carol reçoit la nouvelle clé et lit tout, y compris les anciens fichiers.
    let g_carol2 = space
        .grant_to(
            &alice,
            &carol.public(),
            HistoryAccess::CurrentOnly,
            t(1_002),
        )
        .unwrap();
    carols.apply_grant(&g_carol2, &carol).unwrap();
    assert_eq!(read(&w, &carols, "docs/nouveau.txt").unwrap(), b"apres");
    assert_eq!(read(&w, &carols, "docs/ancien.txt").unwrap(), b"avant");

    // Bob garde sa clé d'époque 0: il ne lit plus la version courante.
    assert!(matches!(
        read(&w, &bobs, "docs/nouveau.txt"),
        Err(LibraryError::MissingKey(e)) if e.as_u32() == 1
    ));
    assert!(matches!(
        read(&w, &bobs, "docs/ancien.txt"),
        Err(LibraryError::MissingKey(_))
    ));
    // Il lit encore la version qu'il avait déjà le droit de voir.
    let mut old = Vec::new();
    w.library
        .read_file_at(&bobs, &v1, "docs/ancien.txt", &mut old)
        .unwrap();
    assert_eq!(old, b"avant");
    // Et une demande de nouveau partage à son nom n'aboutit pas.
    assert!(bobs.apply_grant(&g_carol2, &bob).is_err());
}

#[test]
fn a_new_reader_can_be_given_the_full_history() {
    let w = world();
    let (alice, dave) = (person(), person());
    let mut space = Space::create(&alice);
    let t = |s| Timestamp::from_secs(s);

    w.library
        .add_file(&space, &alice, "a.txt", &b"epoque 0"[..])
        .unwrap();
    let v1 = w.library.history(&space).unwrap()[0].version;
    // Rotation sans lecteur à retirer: on en ajoute un fictif pour pouvoir le retirer.
    let tmp = person();
    space
        .grant_to(&alice, &tmp.public(), HistoryAccess::CurrentOnly, t(1_001))
        .unwrap();
    space.revoke_reader(&alice, tmp.id()).unwrap();
    w.library.reseal_tree(&space, &alice).unwrap();

    let current_only = space
        .grant_to(&alice, &dave.public(), HistoryAccess::CurrentOnly, t(1_002))
        .unwrap();
    let full = space
        .grant_to(&alice, &dave.public(), HistoryAccess::FullHistory, t(1_002))
        .unwrap();
    let a = Space::from_grant(&current_only, &dave).unwrap();
    let b = Space::from_grant(&full, &dave).unwrap();

    assert_eq!(read(&w, &a, "a.txt").unwrap(), b"epoque 0");
    assert!(w
        .library
        .read_file_at(&a, &v1, "a.txt", &mut Vec::new())
        .is_err());
    let mut old = Vec::new();
    w.library.read_file_at(&b, &v1, "a.txt", &mut old).unwrap();
    assert_eq!(old, b"epoque 0");
}

#[test]
fn identity_recovered_from_the_mnemonic_recovers_the_owned_space() {
    let w = world();
    let seed = MemberSeed::generate();
    let alice = seed.identity();
    let mut space = Space::create(&alice);
    w.library
        .add_file(&space, &alice, "souvenirs/mamie.jpg", &data(20_000, 9)[..])
        .unwrap();
    let helper = person();
    space
        .grant_to(
            &alice,
            &helper.public(),
            HistoryAccess::CurrentOnly,
            Timestamp::from_secs(1_001),
        )
        .unwrap();
    space.revoke_reader(&alice, helper.id()).unwrap();
    w.library.reseal_tree(&space, &alice).unwrap();
    w.library
        .add_file(&space, &alice, "souvenirs/papi.jpg", &data(20_000, 10)[..])
        .unwrap();

    // Le NAS est perdu. Alice ne garde que ses 24 mots; les chunks et les heads se
    // retrouvent chez les membres de la communauté.
    let phrase = seed.to_mnemonic();
    let alice_again = MemberSeed::from_mnemonic(&phrase).unwrap().identity();
    let latest = w.heads.latest(&space.id()).unwrap().unwrap();
    let recovered = Space::recover(&alice_again, latest.body.space, latest.body.epoch);

    assert_eq!(
        read(&w, &recovered, "souvenirs/mamie.jpg").unwrap(),
        data(20_000, 9)
    );
    assert_eq!(
        read(&w, &recovered, "souvenirs/papi.jpg").unwrap(),
        data(20_000, 10)
    );
    // Et elle peut de nouveau écrire.
    w.library
        .add_file(&recovered, &alice_again, "retour.txt", &b"revenue"[..])
        .unwrap();
}

#[test]
fn concurrent_writes_are_serialized_without_losing_files() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);

    std::thread::scope(|scope| {
        for worker in 0..4 {
            let (library, space, alice) = (&w.library, &space, &alice);
            scope.spawn(move || {
                for i in 0..8 {
                    let path = format!("w{worker}/f{i}.txt");
                    loop {
                        match library.add_file(space, alice, &path, path.as_bytes()) {
                            Ok(_) => break,
                            Err(LibraryError::Conflict) => continue,
                            Err(e) => panic!("{e}"),
                        }
                    }
                }
            });
        }
    });

    let mut total = 0;
    for worker in 0..4 {
        let entries = w.library.list(&space, &format!("w{worker}")).unwrap();
        assert_eq!(entries.len(), 8, "w{worker}");
        total += entries.len();
    }
    assert_eq!(total, 32);
    assert_eq!(w.library.history(&space).unwrap().len(), 32);
    assert_eq!(
        read(&w, &space, "w3/f7.txt").unwrap(),
        b"w3/f7.txt".to_vec()
    );
}

#[test]
fn works_on_a_real_filesystem_and_survives_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let heads = Arc::new(MemoryHeadStore::new());
    let clock = Arc::new(FixedClock::new(Timestamp::from_secs(1_000)));
    let alice = person();
    let space = Space::create(&alice);
    let content = data(120_000, 11);

    {
        let store = Arc::new(FsChunkStore::open(dir.path()).unwrap());
        let library = Library::new(
            store,
            heads.clone(),
            clock.clone(),
            ChunkingConfig::new(1024, 4096, 16384).unwrap(),
        );
        library
            .add_file(&space, &alice, "disque/gros.bin", content.as_slice())
            .unwrap();
    }
    // Nouvelle instance sur le même répertoire.
    let store = Arc::new(FsChunkStore::open(dir.path()).unwrap());
    let library = Library::new(store, heads, clock, ChunkingConfig::default());
    let mut out = Vec::new();
    library
        .read_file(&space, "disque/gros.bin", &mut out)
        .unwrap();
    assert_eq!(out, content);
}

#[test]
fn chunking_parameters_are_validated() {
    assert!(ChunkingConfig::new(10, 4096, 16384).is_err());
    assert!(ChunkingConfig::new(4096, 1024, 16384).is_err());
    assert!(ChunkingConfig::new(1024, 4096, 2048 * 1024 * 1024).is_err());
    assert!(ChunkingConfig::new(1024, 4096, 16384).is_ok());
}

#[test]
fn reachable_chunks_cover_the_latest_version_or_the_whole_history() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let v1 = data(60_000, 21);
    let mut v2 = v1.clone();
    for b in &mut v2[30_000..30_010] {
        *b ^= 0xFF;
    }
    w.library
        .add_file(&space, &alice, "dossier/f.bin", v1.as_slice())
        .unwrap();
    let first = w.library.file_chunks(&space, "dossier/f.bin").unwrap();
    w.library
        .add_file(&space, &alice, "dossier/f.bin", v2.as_slice())
        .unwrap();
    let second = w.library.file_chunks(&space, "dossier/f.bin").unwrap();
    assert_ne!(first, second);

    let latest = w.library.reachable_chunks(&space, false).unwrap();
    let everything = w.library.reachable_chunks(&space, true).unwrap();
    // Sans doublon, et tout est réellement présent dans le stockage.
    let unique: std::collections::HashSet<_> = everything.iter().collect();
    assert_eq!(unique.len(), everything.len());
    for id in &everything {
        assert!(w.chunks.has(id).unwrap());
    }
    // La dernière version contient ses chunks et ses dossiers, mais pas les chunks remplacés.
    for id in &second {
        assert!(latest.contains(id));
    }
    let replaced: Vec<_> = first.iter().filter(|c| !second.contains(c)).collect();
    assert!(!replaced.is_empty());
    for id in &replaced {
        assert!(!latest.contains(id));
        assert!(
            everything.contains(id),
            "l'historique doit conserver les anciens chunks"
        );
    }
    assert!(everything.len() > latest.len());
    // 2 dossiers (racine, « dossier ») par version + chunks de données.
    assert_eq!(latest.len(), 2 + second.len());
    assert!(w
        .library
        .reachable_chunks(&Space::create(&person()), true)
        .unwrap()
        .is_empty());
}

#[test]
fn file_chunks_reports_errors_like_the_other_reads() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    assert!(matches!(
        w.library.file_chunks(&space, "absent"),
        Err(LibraryError::NotFound(_))
    ));
    w.library
        .add_file(&space, &alice, "d/f", &b"x"[..])
        .unwrap();
    assert!(matches!(
        w.library.file_chunks(&space, "d"),
        Err(LibraryError::NotAFile(_))
    ));
    assert!(w.library.file_chunks(&space, "../x").is_err());
}

/// Débit du noyau seul (découpage, chiffrement, hash) sur un stockage en mémoire: sépare le coût
/// du CPU de celui du disque.
/// `cargo test --release -p amana-library --test e2e -- --ignored --nocapture cpu_throughput`
#[test]
#[ignore]
fn cpu_throughput_without_disk() {
    let chunks = Arc::new(MemoryChunkStore::new());
    let library = Library::new(
        chunks,
        Arc::new(MemoryHeadStore::new()),
        Arc::new(FixedClock::new(Timestamp::from_secs(1_000))),
        ChunkingConfig::default(),
    );
    let owner = person();
    let space = Space::create(&owner);
    let bytes = data(64 << 20, 6);
    let t = std::time::Instant::now();
    library
        .add_file(&space, &owner, "gros.bin", bytes.as_slice())
        .unwrap();
    let add = t.elapsed();
    let t = std::time::Instant::now();
    let mut out = Vec::new();
    library.read_file(&space, "gros.bin", &mut out).unwrap();
    let get = t.elapsed();
    assert_eq!(out.len(), bytes.len());
    println!(
        "64 Mio en mémoire: écriture {:.0} Mio/s, lecture {:.0} Mio/s",
        64.0 / add.as_secs_f64(),
        64.0 / get.as_secs_f64()
    );
}

/// Débit des primitives, une par une, pour savoir où va le temps.
#[test]
#[ignore]
fn primitive_throughput() {
    use amana_crypto::{aead, Hash};
    let data = data(64 << 20, 9);
    let mib = 64.0;
    let t = std::time::Instant::now();
    let h = Hash::of(&data);
    println!(
        "BLAKE3 de 64 Mio: {:.0} Mio/s ({})",
        mib / t.elapsed().as_secs_f64(),
        h.short()
    );
    let key = aead::SymmetricKey::generate();
    let chunk = 1 << 20;
    let t = std::time::Instant::now();
    let sealed: Vec<Vec<u8>> = data
        .chunks(chunk)
        .map(|c| aead::seal(&key, c, b"x"))
        .collect();
    println!(
        "chiffrement XChaCha20-Poly1305: {:.0} Mio/s",
        mib / t.elapsed().as_secs_f64()
    );
    let t = std::time::Instant::now();
    for s in &sealed {
        aead::open(&key, s, b"x").unwrap();
    }
    println!(
        "déchiffrement: {:.0} Mio/s",
        mib / t.elapsed().as_secs_f64()
    );
    let t = std::time::Instant::now();
    let n = fastcdc::v2020::FastCDC::new(&data, 256 << 10, 1 << 20, 4 << 20).count();
    println!(
        "FastCDC: {:.0} Mio/s ({n} chunks)",
        mib / t.elapsed().as_secs_f64()
    );
}

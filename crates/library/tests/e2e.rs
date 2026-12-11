//! End-to-end scenarios: identities, spaces, files, sharing, rotation, corruption.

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
        // Small chunks to get several blocks from little data.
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

/// Reproducible pseudo-random data (xorshift), for realistic chunking.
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
        .add_file(&space, &alice, "photos/2026/summer.jpg", content.as_slice())
        .unwrap();
    assert_eq!(info.size, 300_000);
    assert!(info.chunk_count > 10, "{} chunks", info.chunk_count);
    assert_eq!(read(&w, &space, "photos/2026/summer.jpg").unwrap(), content);
}

#[test]
fn a_range_of_a_file_reads_only_the_chunks_it_needs() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let content = data(300_000, 7);
    w.library
        .add_file(&space, &alice, "film.mp4", content.as_slice())
        .unwrap();
    let range = |offset: u64, len: u64| {
        let mut out = Vec::new();
        w.library
            .read_range(&space, "film.mp4", offset, len, &mut out)
            .unwrap();
        out
    };
    // The start, the middle across chunks, the end, and more than there is.
    assert_eq!(range(0, 10), content[..10]);
    assert_eq!(range(100_000, 50_000), content[100_000..150_000]);
    assert_eq!(range(299_990, 1000), content[299_990..]);
    assert_eq!(range(300_000, 10), Vec::<u8>::new());
    assert_eq!(range(0, 0), Vec::<u8>::new());
    assert_eq!(
        range(0, u64::MAX),
        content,
        "an overlong length stops at the end"
    );
    // A file that is not there.
    let mut sink = Vec::new();
    assert!(w
        .library
        .read_range(&space, "none.mp4", 0, 1, &mut sink)
        .is_err());
}

#[test]
fn empty_and_tiny_files() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let info = w
        .library
        .add_file(&space, &alice, "empty.txt", &b""[..])
        .unwrap();
    assert_eq!((info.size, info.chunk_count), (0, 0));
    assert!(read(&w, &space, "empty.txt").unwrap().is_empty());

    w.library
        .add_file(&space, &alice, "small.txt", &b"x"[..])
        .unwrap();
    assert_eq!(read(&w, &space, "small.txt").unwrap(), b"x");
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
        w.library.list(&space, "missing"),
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
        .add_file(&space, &alice, "other.txt", &b"x"[..])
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
    // At the first version, the other file did not exist yet.
    assert!(matches!(
        w.library
            .read_file_at(&space, &history[0].version, "other.txt", &mut Vec::new()),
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
        .add_file(&space, &alice, "big.bin", content.as_slice())
        .unwrap();
    assert!(first.chunk_count >= 20, "{} chunks", first.chunk_count);

    // Re-adding exactly the same content: no new data chunk.
    let before = w.chunks.len();
    w.library
        .add_file(&space, &alice, "big.bin", content.as_slice())
        .unwrap();
    assert_eq!(
        w.chunks.len() - before,
        1,
        "only the root folder is rewritten"
    );

    // Modify a few bytes in the middle: only one to three data chunks.
    for b in &mut content[100_000..100_010] {
        *b ^= 0xFF;
    }
    let before = w.chunks.len();
    let edited = w
        .library
        .add_file(&space, &alice, "big.bin", content.as_slice())
        .unwrap();
    let created = w.chunks.len() - before;
    assert!(created <= 4, "{created} new objects for 10 modified bytes");
    assert_eq!(read(&w, &space, "big.bin").unwrap(), content);
    assert_ne!(edited.content_hash, first.content_hash);
}

#[test]
fn removal_hides_the_file_but_history_keeps_it() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    w.library
        .add_file(&space, &alice, "folder/a.txt", &b"a"[..])
        .unwrap();
    w.library
        .add_file(&space, &alice, "folder/b.txt", &b"b"[..])
        .unwrap();

    w.library.remove(&space, &alice, "folder/a.txt").unwrap();
    assert!(matches!(
        read(&w, &space, "folder/a.txt"),
        Err(LibraryError::NotFound(_))
    ));
    assert_eq!(read(&w, &space, "folder/b.txt").unwrap(), b"b");
    let first = w.library.history(&space).unwrap()[0].version;
    let mut old = Vec::new();
    w.library
        .read_file_at(&space, &first, "folder/a.txt", &mut old)
        .unwrap();
    assert_eq!(old, b"a");

    // Remove a whole folder.
    w.library.remove(&space, &alice, "folder").unwrap();
    assert!(w.library.list(&space, "").unwrap().is_empty());
    assert!(matches!(
        w.library.remove(&space, &alice, "folder"),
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
        w.library.add_file(&space, &alice, "f.txt/sub", &b"x"[..]),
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
        read(&w, &space, "missing.txt"),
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
        .add_file(&space, &alice, "shared/photo.jpg", content.as_slice())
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
    assert_eq!(read(&w, &bobs, "shared/photo.jpg").unwrap(), content);
    assert_eq!(w.library.list(&bobs, "shared").unwrap().len(), 1);
    assert!(matches!(
        w.library.add_file(&bobs, &bob, "intruder.txt", &b"x"[..]),
        Err(LibraryError::NotOwner)
    ));
    assert!(matches!(
        w.library.remove(&bobs, &bob, "shared/photo.jpg"),
        Err(LibraryError::NotOwner)
    ));

    // Eve cannot open Bob's grant.
    assert!(Space::from_grant(&grant, &eve).is_err());
}

#[test]
fn a_storage_host_without_keys_cannot_read_anything() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let secret = b"this is confidential: social security number 1 23 45".to_vec();
    w.library
        .add_file(&space, &alice, "private/secret.txt", secret.as_slice())
        .unwrap();

    // The host sees all chunks and all heads, but no key.
    for id in w.chunks.ids().unwrap() {
        let bytes = w.chunks.get(&id).unwrap();
        assert!(
            !bytes
                .windows(10)
                .any(|win| secret.windows(10).any(|s| s == win)),
            "plaintext appears in a chunk"
        );
        assert!(
            !String::from_utf8_lossy(&bytes).contains("secret.txt"),
            "a file name appears in a chunk"
        );
    }
    // An intruder who knows the space identifier but not Alice's identity reads nothing:
    // their derived keys are different and the heads' owner does not match.
    let intruder = Space::recover(&person(), space.id(), Epoch::FIRST);
    assert!(w.library.list(&intruder, "").is_err());
    assert!(read(&w, &intruder, "private/secret.txt").is_err());
}

#[test]
fn forged_heads_are_rejected_on_read() {
    let w = world();
    let (alice, mallory) = (person(), person());
    let space = Space::create(&alice);
    w.library
        .add_file(&space, &alice, "a.txt", &b"true"[..])
        .unwrap();

    // Mallory controls the head host and publishes a head signed by her.
    let latest = w.heads.latest(&space.id()).unwrap().unwrap();
    let fake_root = ChunkId::of(b"forged root");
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

    // Tamper with one of the data chunks.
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
        .add_file(&space, &alice, "docs/old.txt", &b"before"[..])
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
    assert_eq!(read(&w, &bobs, "docs/old.txt").unwrap(), b"before");

    // Alice removes Bob, re-encrypts the tree, then publishes new content.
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
        .add_file(&space, &alice, "docs/new.txt", &b"after"[..])
        .unwrap();

    // Carol receives the new key and reads everything, including the old files.
    let g_carol2 = space
        .grant_to(
            &alice,
            &carol.public(),
            HistoryAccess::CurrentOnly,
            t(1_002),
        )
        .unwrap();
    carols.apply_grant(&g_carol2, &carol).unwrap();
    assert_eq!(read(&w, &carols, "docs/new.txt").unwrap(), b"after");
    assert_eq!(read(&w, &carols, "docs/old.txt").unwrap(), b"before");

    // Bob keeps his epoch 0 key: he can no longer read the current version.
    assert!(matches!(
        read(&w, &bobs, "docs/new.txt"),
        Err(LibraryError::MissingKey(e)) if e.as_u32() == 1
    ));
    assert!(matches!(
        read(&w, &bobs, "docs/old.txt"),
        Err(LibraryError::MissingKey(_))
    ));
    // He can still read the version he was already allowed to see.
    let mut old = Vec::new();
    w.library
        .read_file_at(&bobs, &v1, "docs/old.txt", &mut old)
        .unwrap();
    assert_eq!(old, b"before");
    // And a new grant request in his name does not succeed.
    assert!(bobs.apply_grant(&g_carol2, &bob).is_err());
}

#[test]
fn a_new_reader_can_be_given_the_full_history() {
    let w = world();
    let (alice, dave) = (person(), person());
    let mut space = Space::create(&alice);
    let t = |s| Timestamp::from_secs(s);

    w.library
        .add_file(&space, &alice, "a.txt", &b"epoch 0"[..])
        .unwrap();
    let v1 = w.library.history(&space).unwrap()[0].version;
    // Rotation with no reader to remove: add a dummy one so it can be removed.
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

    assert_eq!(read(&w, &a, "a.txt").unwrap(), b"epoch 0");
    assert!(w
        .library
        .read_file_at(&a, &v1, "a.txt", &mut Vec::new())
        .is_err());
    let mut old = Vec::new();
    w.library.read_file_at(&b, &v1, "a.txt", &mut old).unwrap();
    assert_eq!(old, b"epoch 0");
}

#[test]
fn identity_recovered_from_the_mnemonic_recovers_the_owned_space() {
    let w = world();
    let seed = MemberSeed::generate();
    let alice = seed.identity();
    let mut space = Space::create(&alice);
    w.library
        .add_file(&space, &alice, "memories/grandma.jpg", &data(20_000, 9)[..])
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
        .add_file(
            &space,
            &alice,
            "memories/grandpa.jpg",
            &data(20_000, 10)[..],
        )
        .unwrap();

    // The NAS is lost. Alice only keeps her 24 words; the chunks and heads can be found
    // at the community's members.
    let phrase = seed.to_mnemonic();
    let alice_again = MemberSeed::from_mnemonic(&phrase).unwrap().identity();
    let latest = w.heads.latest(&space.id()).unwrap().unwrap();
    let recovered = Space::recover(&alice_again, latest.body.space, latest.body.epoch);

    assert_eq!(
        read(&w, &recovered, "memories/grandma.jpg").unwrap(),
        data(20_000, 9)
    );
    assert_eq!(
        read(&w, &recovered, "memories/grandpa.jpg").unwrap(),
        data(20_000, 10)
    );
    // And she can write again.
    w.library
        .add_file(&recovered, &alice_again, "back.txt", &b"returned"[..])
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
            .add_file(&space, &alice, "disk/big.bin", content.as_slice())
            .unwrap();
    }
    // New instance on the same directory.
    let store = Arc::new(FsChunkStore::open(dir.path()).unwrap());
    let library = Library::new(store, heads, clock, ChunkingConfig::default());
    let mut out = Vec::new();
    library.read_file(&space, "disk/big.bin", &mut out).unwrap();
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
        .add_file(&space, &alice, "folder/f.bin", v1.as_slice())
        .unwrap();
    let first = w.library.file_chunks(&space, "folder/f.bin").unwrap();
    w.library
        .add_file(&space, &alice, "folder/f.bin", v2.as_slice())
        .unwrap();
    let second = w.library.file_chunks(&space, "folder/f.bin").unwrap();
    assert_ne!(first, second);

    let latest = w.library.reachable_chunks(&space, false).unwrap();
    let everything = w.library.reachable_chunks(&space, true).unwrap();
    // No duplicates, and everything is actually present in storage.
    let unique: std::collections::HashSet<_> = everything.iter().collect();
    assert_eq!(unique.len(), everything.len());
    for id in &everything {
        assert!(w.chunks.has(id).unwrap());
    }
    // The latest version contains its chunks and folders, but not the replaced chunks.
    for id in &second {
        assert!(latest.contains(id));
    }
    let replaced: Vec<_> = first.iter().filter(|c| !second.contains(c)).collect();
    assert!(!replaced.is_empty());
    for id in &replaced {
        assert!(!latest.contains(id));
        assert!(
            everything.contains(id),
            "the history must keep the old chunks"
        );
    }
    assert!(everything.len() > latest.len());
    // 2 folders (root, "folder") per version + data chunks.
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
        w.library.file_chunks(&space, "missing"),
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

/// Throughput of the core alone (chunking, encryption, hash) on in-memory storage: separates
/// the CPU cost from the disk cost.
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
        .add_file(&space, &owner, "big.bin", bytes.as_slice())
        .unwrap();
    let add = t.elapsed();
    let t = std::time::Instant::now();
    let mut out = Vec::new();
    library.read_file(&space, "big.bin", &mut out).unwrap();
    let get = t.elapsed();
    assert_eq!(out.len(), bytes.len());
    println!(
        "64 MiB in memory: write {:.0} MiB/s, read {:.0} MiB/s",
        64.0 / add.as_secs_f64(),
        64.0 / get.as_secs_f64()
    );
}

/// Throughput of the primitives, one by one, to see where the time goes.
#[test]
#[ignore]
fn primitive_throughput() {
    use amana_crypto::{aead, Hash};
    let data = data(64 << 20, 9);
    let mib = 64.0;
    let t = std::time::Instant::now();
    let h = Hash::of(&data);
    println!(
        "BLAKE3 of 64 MiB: {:.0} MiB/s ({})",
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
        "XChaCha20-Poly1305 encryption: {:.0} MiB/s",
        mib / t.elapsed().as_secs_f64()
    );
    let t = std::time::Instant::now();
    for s in &sealed {
        aead::open(&key, s, b"x").unwrap();
    }
    println!("decryption: {:.0} MiB/s", mib / t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let n = fastcdc::v2020::FastCDC::new(&data, 256 << 10, 1 << 20, 4 << 20).count();
    println!(
        "FastCDC: {:.0} MiB/s ({n} chunks)",
        mib / t.elapsed().as_secs_f64()
    );
}

fn names(w: &World, space: &Space, path: &str) -> Vec<String> {
    w.library
        .list(space, path)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect()
}

#[test]
fn empty_folders_can_be_made_and_hold_files_later() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);

    w.library.make_dir(&space, &alice, "trips/2026").unwrap();
    assert_eq!(names(&w, &space, ""), ["trips"]);
    assert_eq!(names(&w, &space, "trips"), ["2026"]);
    assert!(names(&w, &space, "trips/2026").is_empty());

    assert!(matches!(
        w.library.make_dir(&space, &alice, "trips"),
        Err(LibraryError::AlreadyExists(_))
    ));
    w.library
        .add_file(&space, &alice, "file", &b"x"[..])
        .unwrap();
    assert!(matches!(
        w.library.make_dir(&space, &alice, "file"),
        Err(LibraryError::AlreadyExists(_))
    ));
    assert!(matches!(
        w.library.make_dir(&space, &alice, "file/sub"),
        Err(LibraryError::NotADirectory(_))
    ));
    assert!(matches!(
        w.library.make_dir(&space, &alice, ""),
        Err(LibraryError::InvalidPath(_))
    ));
}

#[test]
fn rename_and_move_keep_the_content_in_one_version() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let content = data(50_000, 7);
    w.library
        .add_file(&space, &alice, "a/photo.jpg", content.as_slice())
        .unwrap();
    w.library
        .add_file(&space, &alice, "a/deep/note.txt", &b"note"[..])
        .unwrap();
    let before = w.library.history(&space).unwrap().len();

    // A file, to a folder that does not exist yet.
    w.library
        .rename(&space, &alice, "a/photo.jpg", "b/c/pic.jpg")
        .unwrap();
    assert_eq!(read(&w, &space, "b/c/pic.jpg").unwrap(), content);
    assert!(matches!(
        read(&w, &space, "a/photo.jpg"),
        Err(LibraryError::NotFound(_))
    ));
    assert_eq!(w.library.history(&space).unwrap().len(), before + 1);

    // A whole folder.
    w.library.rename(&space, &alice, "a", "z").unwrap();
    assert_eq!(read(&w, &space, "z/deep/note.txt").unwrap(), b"note");
    assert_eq!(names(&w, &space, ""), ["b", "z"]);

    // The old version still reads as it was.
    let history = w.library.history(&space).unwrap();
    let first_with_photo = history[before - 1].version;
    let mut out = Vec::new();
    w.library
        .read_file_at(&space, &first_with_photo, "a/photo.jpg", &mut out)
        .unwrap();
    assert_eq!(out, content);
}

#[test]
fn rename_refuses_what_would_lose_or_loop() {
    let w = world();
    let alice = person();
    let bob = person();
    let space = Space::create(&alice);
    w.library
        .add_file(&space, &alice, "one", &b"1"[..])
        .unwrap();
    w.library
        .add_file(&space, &alice, "two", &b"2"[..])
        .unwrap();
    w.library
        .add_file(&space, &alice, "d/x", &b"x"[..])
        .unwrap();

    assert!(matches!(
        w.library.rename(&space, &alice, "one", "two"),
        Err(LibraryError::AlreadyExists(_))
    ));
    assert!(matches!(
        w.library.rename(&space, &alice, "d", "d/inside"),
        Err(LibraryError::MoveIntoItself(_))
    ));
    assert!(matches!(
        w.library.rename(&space, &alice, "missing", "other"),
        Err(LibraryError::NotFound(_))
    ));
    assert!(matches!(
        w.library.rename(&space, &alice, "one", "two/under"),
        Err(LibraryError::NotADirectory(_))
    ));
    assert!(matches!(
        w.library.rename(&space, &bob, "one", "uno"),
        Err(LibraryError::NotOwner)
    ));
    // Same place: nothing to do, no new version.
    let n = w.library.history(&space).unwrap().len();
    w.library.rename(&space, &alice, "one", "one").unwrap();
    assert_eq!(w.library.history(&space).unwrap().len(), n);
    assert_eq!(read(&w, &space, "one").unwrap(), b"1");
}

/// A store that cannot write any more after a few chunks (a full disk, a lost network share).
struct FailsAfter {
    inner: MemoryChunkStore,
    left: std::sync::atomic::AtomicIsize,
}

impl ChunkStore for FailsAfter {
    fn put(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, amana_storage::StorageError> {
        if self.left.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) <= 0 {
            return Err(std::io::Error::other("no space left").into());
        }
        self.inner.put(id, bytes)
    }
    fn get(&self, id: &ChunkId) -> Result<Vec<u8>, amana_storage::StorageError> {
        self.inner.get(id)
    }
    fn has(&self, id: &ChunkId) -> Result<bool, amana_storage::StorageError> {
        self.inner.has(id)
    }
    fn delete(&self, id: &ChunkId) -> Result<bool, amana_storage::StorageError> {
        self.inner.delete(id)
    }
    fn ids(&self) -> Result<Vec<ChunkId>, amana_storage::StorageError> {
        self.inner.ids()
    }
}

#[test]
fn a_chunk_that_cannot_be_written_fails_the_whole_file() {
    // Chunks are written while the following ones are cut: a failure in the middle must still
    // be reported, and nothing is published.
    let store = Arc::new(FailsAfter {
        inner: MemoryChunkStore::new(),
        left: std::sync::atomic::AtomicIsize::new(5),
    });
    let library = Library::new(
        store,
        Arc::new(MemoryHeadStore::new()),
        Arc::new(FixedClock::new(Timestamp::from_secs(1_000))),
        ChunkingConfig::new(1024, 4096, 16384).unwrap(),
    );
    let alice = person();
    let space = Space::create(&alice);
    let result = library.add_file(&space, &alice, "big.bin", data(300_000, 3).as_slice());
    assert!(
        matches!(&result, Err(LibraryError::Storage(_))),
        "{result:?}"
    );
    let mut out = Vec::new();
    assert!(library.read_file(&space, "big.bin", &mut out).is_err());
}

#[test]
fn an_index_kept_up_to_date_gives_what_the_whole_history_gives() {
    let w = world();
    let alice = person();
    let space = Space::create(&alice);
    let mut index = amana_library::ReachableIndex::default();
    let epoch = index.epoch();
    let mut before: Vec<ChunkId> = Vec::new();
    let sorted = |mut ids: Vec<ChunkId>| {
        ids.sort_by_key(|id| id.to_string());
        ids
    };
    for round in 0..4u64 {
        for i in 0..3 {
            w.library
                .add_file(
                    &space,
                    &alice,
                    &format!("photos/f{round}-{i}.bin"),
                    &data(20_000, round * 10 + i + 1)[..],
                )
                .unwrap();
        }
        let history = w.heads.history(&space.id()).unwrap();
        w.library
            .extend_reachable(&space, &history, &mut index)
            .unwrap();
        assert_eq!(
            sorted(index.chunks()),
            sorted(w.library.reachable_chunks(&space, true).unwrap()),
            "round {round}"
        );
        // What came after a point is what the next version added, in the same index.
        assert_eq!(index.epoch(), epoch);
        assert_eq!(
            [&before[..], &index.chunks_from(before.len())[..]].concat(),
            index.chunks()
        );
        assert!(index.len() > before.len());
        before = index.chunks();
    }
    // Retention pruned the oldest versions: the index forgets what only they reached.
    let history = w.heads.history(&space.id()).unwrap();
    let kept = &history[history.len() - 2..];
    w.library
        .extend_reachable(&space, kept, &mut index)
        .unwrap();
    assert_eq!(
        sorted(index.chunks()),
        sorted(w.library.reachable_chunks_of(&space, kept, false).unwrap())
    );
    // A missing chunk is an error, and leaves nothing half-known behind.
    let w2 = world();
    let mut index = amana_library::ReachableIndex::default();
    assert!(w2
        .library
        .extend_reachable(&space, kept, &mut index)
        .is_err());
    assert!(index.chunks().is_empty());
}

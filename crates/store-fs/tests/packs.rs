//! Pack files: grouping, re-reading, deletion, compaction, crash resilience.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use amana_storage::{ChunkId, ChunkStore, StorageError};
use amana_store_fs::{FsChunkStore, Integrity, PackOptions};

fn bytes(i: u64, len: usize) -> Vec<u8> {
    let mut state = i.wrapping_mul(0x9E3779B97F4A7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn opts() -> PackOptions {
    PackOptions {
        min_age: Duration::ZERO,
        ..PackOptions::default()
    }
}

fn fill(store: &FsChunkStore, n: u64, len: usize) -> Vec<(ChunkId, Vec<u8>)> {
    (0..n)
        .map(|i| {
            let b = bytes(2 * i + 2, len + i as usize);
            (store.put_bytes(&b).unwrap(), b)
        })
        .collect()
}

fn pack_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir.join("packs"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "pack"))
        .collect();
    v.sort();
    v
}

fn all(_: u64) -> bool {
    true
}

#[test]
fn small_chunks_move_into_packs_and_stay_fully_usable() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let small = fill(&store, 60, 2_000);
    let big = bytes(9_999, 300_000);
    let big_id = store.put_bytes(&big).unwrap();
    let before = store.stats().unwrap();
    assert_eq!((before.loose_chunks, before.packed_chunks), (61, 0));

    let r = store.pack(&opts(), all).unwrap();
    assert_eq!(r.chunks_packed, 60, "{r:?}");
    assert_eq!(r.packs_written, 1);
    let after = store.stats().unwrap();
    assert_eq!(
        (after.loose_chunks, after.packed_chunks, after.pack_files),
        (1, 60, 1)
    );
    assert_eq!(
        before.loose_bytes + before.packed_bytes,
        after.loose_bytes + after.packed_bytes,
        "same chunk bytes"
    );
    assert_eq!(store.total_bytes().unwrap(), before.loose_bytes);

    for (id, b) in &small {
        assert!(store.has(id).unwrap());
        assert_eq!(&store.get(id).unwrap(), b);
        assert_eq!(store.verify(id).unwrap(), Integrity::Intact);
        let (total, part) = store.read_range(id, 100, 50).unwrap().unwrap();
        assert_eq!((total as usize, &part[..]), (b.len(), &b[100..150]));
        let (_, tail) = store
            .read_range(id, b.len() as u64 - 10, 100)
            .unwrap()
            .unwrap();
        assert_eq!(tail, b[b.len() - 10..]);
    }
    assert_eq!(store.get(&big_id).unwrap(), big);
    let ids = store.ids().unwrap();
    assert_eq!(ids.len(), 61);
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    assert!(store.scan().unwrap().iter().all(|c| c.modified.is_some()));
    assert!(!store.put(small[3].0, &small[3].1).unwrap());
    assert_eq!(store.stats().unwrap().loose_chunks, 1);
    assert!(matches!(
        store.get(&ChunkId::of(b"nope")),
        Err(StorageError::NotFound(_))
    ));
    assert_eq!(
        store.verify(&ChunkId::of(b"nope")).unwrap(),
        Integrity::Missing
    );
}

#[test]
fn recent_and_large_chunks_are_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    fill(&store, 40, 1_000);
    let r = store.pack(&PackOptions::default(), all).unwrap();
    assert_eq!(r.chunks_packed, 0, "all are recent");
    let r = store
        .pack(
            &PackOptions {
                max_chunk_bytes: 10,
                ..opts()
            },
            all,
        )
        .unwrap();
    assert_eq!(r.chunks_packed, 0, "all are larger than the threshold");
    let few = tempfile::tempdir().unwrap();
    let s = FsChunkStore::open(few.path()).unwrap();
    fill(&s, 5, 100);
    assert_eq!(
        s.pack(&opts(), all).unwrap().packs_written,
        0,
        "too few for a pack"
    );
}

#[test]
fn packs_survive_reopening_and_a_lost_or_stale_index() {
    let dir = tempfile::tempdir().unwrap();
    let data;
    {
        let store = FsChunkStore::open(dir.path()).unwrap();
        data = fill(&store, 50, 3_000);
        store.pack(&opts(), all).unwrap();
    }
    let check = |label: &str| {
        let store = FsChunkStore::open(dir.path()).unwrap();
        assert_eq!(store.stats().unwrap().packed_chunks, 50, "{label}");
        for (id, b) in &data {
            assert_eq!(&store.get(id).unwrap(), b, "{label}");
        }
    };
    check("reopening");

    let pack = pack_files(dir.path()).remove(0);
    let idx = pack.with_extension("idx");
    assert!(idx.exists());
    fs::remove_file(&idx).unwrap();
    check("lost index");
    assert!(idx.exists(), "the index is rewritten");
    let mut junk = fs::read(&idx).unwrap();
    for b in junk.iter_mut().skip(12 + 32).take(8) {
        *b = 0xff;
    }
    fs::write(&idx, junk).unwrap();
    check("inconsistent index");
    fs::write(&idx, b"anything at all").unwrap();
    check("unreadable index");
}

#[test]
fn a_truncated_pack_keeps_the_complete_records_only() {
    let dir = tempfile::tempdir().unwrap();
    let data;
    {
        let store = FsChunkStore::open(dir.path()).unwrap();
        data = fill(&store, 40, 4_000);
        store.pack(&opts(), all).unwrap();
    }
    let pack = pack_files(dir.path()).remove(0);
    let len = fs::metadata(&pack).unwrap().len();
    fs::OpenOptions::new()
        .write(true)
        .open(&pack)
        .unwrap()
        .set_len(len / 2)
        .unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let alive = store.stats().unwrap().packed_chunks;
    assert!((15..30).contains(&alive), "{alive}");
    let (mut ok, mut gone) = (0, 0);
    for (id, b) in &data {
        match store.get(id) {
            Ok(got) => {
                assert_eq!(&got, b, "never wrong bytes");
                ok += 1;
            }
            Err(StorageError::NotFound(_)) => gone += 1,
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(ok, alive);
    assert_eq!(ok + gone, 40);
}

#[test]
fn a_flipped_bit_inside_a_pack_is_detected_and_never_returned() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let data = fill(&store, 30, 2_500);
    store.pack(&opts(), all).unwrap();
    let pack = pack_files(dir.path()).remove(0);
    let mut raw = fs::read(&pack).unwrap();
    let at = raw.len() / 2;
    raw[at] ^= 0x04;
    fs::write(&pack, raw).unwrap();

    let (mut bad, mut good) = (0, 0);
    for (id, b) in &data {
        match store.verify(id).unwrap() {
            Integrity::Corrupted => {
                bad += 1;
                assert!(matches!(store.get(id), Err(StorageError::Corrupted(_))));
            }
            Integrity::Intact => {
                good += 1;
                assert_eq!(&store.get(id).unwrap(), b);
            }
            Integrity::Missing => panic!("a chunk does not vanish"),
        }
    }
    assert_eq!((bad, good), (1, 29));
    assert_eq!(store.scan().unwrap().len(), 30, "it stays listed");
    let victim = data
        .iter()
        .find(|(id, _)| store.verify(id).unwrap() == Integrity::Corrupted)
        .unwrap();
    assert!(store.delete(&victim.0).unwrap());
    assert!(store.put(victim.0, &victim.1).unwrap(), "re-stored, loose");
    assert_eq!(store.get(&victim.0).unwrap(), victim.1);
}

#[test]
fn deleting_packed_chunks_persists_after_a_flush_and_space_returns_on_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let data;
    let big_len;
    {
        let store = FsChunkStore::open(dir.path()).unwrap();
        data = fill(&store, 80, 5_000);
        store.pack(&opts(), all).unwrap();
        big_len = fs::metadata(&pack_files(dir.path())[0]).unwrap().len();
        for (id, _) in &data[..60] {
            assert!(store.delete(id).unwrap());
            assert!(!store.has(id).unwrap());
            assert!(!store.delete(id).unwrap(), "already deleted");
        }
        let s = store.stats().unwrap();
        assert_eq!((s.packed_chunks, s.pack_files), (20, 1));
        assert!(s.dead_bytes > 0);
        store.flush();
    }
    let store = FsChunkStore::open(dir.path()).unwrap();
    assert_eq!(
        store.stats().unwrap().packed_chunks,
        20,
        "deletions persisted"
    );
    for (id, _) in &data[..60] {
        assert!(!store.has(id).unwrap());
    }

    let r = store.pack(&opts(), all).unwrap();
    assert_eq!(r.packs_compacted, 1, "{r:?}");
    assert!(r.reclaimed_bytes > big_len / 2, "{r:?}");
    let s = store.stats().unwrap();
    assert_eq!((s.packed_chunks, s.pack_files, s.dead_bytes), (20, 1, 0));
    assert!(fs::metadata(&pack_files(dir.path())[0]).unwrap().len() < big_len / 2);
    for (id, b) in &data[60..] {
        assert_eq!(&store.get(id).unwrap(), b);
    }

    for (id, _) in &data[60..] {
        store.delete(id).unwrap();
    }
    store.pack(&opts(), all).unwrap();
    assert!(pack_files(dir.path()).is_empty());
    assert_eq!(store.stats().unwrap().pack_files, 0);
}

#[test]
fn readers_never_fail_while_packing_and_compacting_run() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let data = Arc::new(fill(&store, 300, 3_000));
    let stop = Arc::new(AtomicBool::new(false));
    let readers: Vec<_> = (0..4)
        .map(|r| {
            let (store, data, stop) = (store.clone(), data.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut reads = 0u64;
                while !stop.load(Ordering::SeqCst) {
                    for (i, (id, b)) in data.iter().enumerate() {
                        if i % 4 != r {
                            continue;
                        }
                        let got = store
                            .get(id)
                            .expect("an existing chunk must always be readable");
                        assert_eq!(&got, b);
                        reads += 1;
                    }
                }
                reads
            })
        })
        .collect();
    for _ in 0..4 {
        store.pack(&opts(), all).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
    stop.store(true, Ordering::SeqCst);
    let total: u64 = readers.into_iter().map(|h| h.join().unwrap()).sum();
    assert!(total >= 300, "{total}");
    assert_eq!(store.stats().unwrap().packed_chunks, 300);
}

#[test]
fn readers_survive_compaction_of_the_pack_they_are_reading() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let data = Arc::new(fill(&store, 400, 2_000));
    store.pack(&opts(), all).unwrap();
    // The first 300 are deleted while other threads read the last 100.
    let keep: Vec<_> = data[300..].to_vec();
    let stop = Arc::new(AtomicBool::new(false));
    let readers: Vec<_> = (0..3)
        .map(|_| {
            let (store, keep, stop) = (store.clone(), keep.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    for (id, b) in &keep {
                        assert_eq!(&store.get(id).expect("readable during compaction"), b);
                    }
                }
            })
        })
        .collect();
    for (id, _) in &data[..300] {
        store.delete(id).unwrap();
    }
    let r = store.pack(&opts(), all).unwrap();
    assert_eq!(r.packs_compacted, 1, "{r:?}");
    stop.store(true, Ordering::SeqCst);
    for h in readers {
        h.join().unwrap();
    }
}

#[test]
fn a_budget_that_says_stop_leaves_everything_consistent() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let data = fill(&store, 100, 1_000);
    let mut calls = 0;
    let r = store
        .pack(
            &PackOptions {
                target_pack_bytes: 20_000,
                ..opts()
            },
            |_| {
                calls += 1;
                calls <= 45
            },
        )
        .unwrap();
    assert!(r.packs_written >= 1 && r.chunks_packed < 100, "{r:?}");
    for (id, b) in &data {
        assert_eq!(&store.get(id).unwrap(), b);
    }
    assert_eq!(store.ids().unwrap().len(), 100);
    let r2 = store.pack(&opts(), all).unwrap();
    assert_eq!(r.chunks_packed + r2.chunks_packed, 100);
}

#[test]
fn a_crash_between_packing_and_cleanup_leaves_no_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let data = fill(&store, 30, 2_000);
    let (id0, b0) = data[0].clone();
    store.pack(&opts(), all).unwrap();
    let hex = id0.to_string();
    let loose = dir.path().join(&hex[0..2]).join(&hex[2..4]);
    fs::create_dir_all(&loose).unwrap();
    fs::write(loose.join(&hex), &b0).unwrap();

    assert_eq!(store.ids().unwrap().len(), 30, "no duplicate in the list");
    assert_eq!(store.get(&id0).unwrap(), b0);
    assert!(store.delete(&id0).unwrap());
    assert!(!store.has(&id0).unwrap(), "deleted from both places");
    assert_eq!(store.ids().unwrap().len(), 29);
}

/// Actually allocated space (blocks) and number of files under `dir`.
#[cfg(unix)]
fn allocated(dir: &Path) -> (u64, usize) {
    use std::os::unix::fs::MetadataExt;
    let (mut bytes, mut files) = (0u64, 0usize);
    fn walk(dir: &Path, bytes: &mut u64, files: &mut usize) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let m = fs::metadata(&p).unwrap();
            if m.is_dir() {
                walk(&p, bytes, files);
            } else {
                *bytes += m.blocks() * 512;
                *files += 1;
            }
        }
    }
    walk(dir, &mut bytes, &mut files);
    (bytes, files)
}

#[cfg(unix)]
#[test]
fn packing_saves_disk_space_and_files_for_small_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    // Small chunks of 1 to 9 KiB: typical of folders and small files.
    let mut logical = 0u64;
    for i in 0..1_500u64 {
        let b = bytes(2 * i + 2, 1_000 + (i as usize * 7919) % 8_000);
        logical += b.len() as u64;
        store.put_bytes(&b).unwrap();
    }
    let (loose_bytes, loose_files) = allocated(dir.path());
    store.pack(&opts(), all).unwrap();
    let (packed_bytes, packed_files) = allocated(dir.path());
    println!(
        "1500 chunks ({} KiB useful): {} files / {} KiB allocated -> {} files / {} KiB allocated",
        logical / 1024,
        loose_files,
        loose_bytes / 1024,
        packed_files,
        packed_bytes / 1024
    );
    assert!(
        loose_files >= 1_500 && packed_files < 100,
        "{loose_files} -> {packed_files}"
    );
    assert!(
        (packed_bytes as f64) < loose_bytes as f64 * 0.8,
        "{loose_bytes} -> {packed_bytes}"
    );
    assert!(
        packed_bytes < logical + logical / 5,
        "little overhead: {packed_bytes} vs {logical}"
    );
}

fn all_pages(store: &FsChunkStore, page: usize) -> Vec<ChunkId> {
    let mut out = Vec::new();
    let mut after = None;
    loop {
        let (ids, more) = store.ids_after(after.as_ref(), page).unwrap();
        assert!(ids.len() <= page);
        after = ids.last().copied().or(after);
        out.extend(ids);
        if !more {
            return out;
        }
    }
}

#[test]
fn ids_after_pages_through_isolated_and_packed_chunks_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let first = fill(&store, 120, 1_500);
    store.pack(&opts(), all).unwrap(); // the first 120 go into a pack
    let second: Vec<_> = (200..300u64)
        .map(|i| store.put_bytes(&bytes(2 * i + 2, 2_000)).unwrap())
        .collect(); // 100 loose
    let mut expected: Vec<ChunkId> = first
        .iter()
        .map(|(id, _)| *id)
        .chain(second.iter().copied())
        .collect();
    expected.sort();
    assert_eq!(expected.len(), 220);
    let st = store.stats().unwrap();
    assert_eq!((st.packed_chunks, st.loose_chunks), (120, 100));

    for page in [1usize, 7, 50, 219, 220, 1000] {
        assert_eq!(all_pages(&store, page), expected, "page of {page}");
    }
    // After an identifier that is present or absent: strictly after.
    let mid = expected[100];
    let (ids, more) = store.ids_after(Some(&mid), 5).unwrap();
    assert_eq!(ids, expected[101..106].to_vec());
    assert!(more);
    let (ids, more) = store.ids_after(Some(&expected[219]), 5).unwrap();
    assert!(ids.is_empty() && !more);
    let absent = ChunkId::of(b"never stored");
    let (ids, _) = store.ids_after(Some(&absent), 1000).unwrap();
    assert_eq!(
        ids,
        expected
            .iter()
            .copied()
            .filter(|i| *i > absent)
            .collect::<Vec<_>>()
    );
    // Same list as `ids()`.
    assert_eq!(store.ids().unwrap(), expected);
    // A chunk that is both loose and in a pack appears only once.
    let (id0, b0) = first[0].clone();
    let hex = id0.to_string();
    let loose = dir.path().join(&hex[0..2]).join(&hex[2..4]);
    fs::create_dir_all(&loose).unwrap();
    fs::write(loose.join(&hex), &b0).unwrap();
    assert_eq!(all_pages(&store, 13), expected);
    // Empty store.
    let empty = tempfile::tempdir().unwrap();
    let e = FsChunkStore::open(empty.path()).unwrap();
    assert_eq!(e.ids_after(None, 10).unwrap(), (vec![], false));
}

#[test]
fn a_pack_that_cannot_be_read_is_left_alone_not_compacted_away() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsChunkStore::open(dir.path()).unwrap();
    let data = fill(&store, 80, 5_000);
    store.pack(&opts(), all).unwrap();
    for (id, _) in &data[..60] {
        store.delete(id).unwrap();
    }
    // The disk fails to give the pack's content back (a network share that blinks): the read
    // errors, the chunks are not damaged.
    let pack = pack_files(dir.path()).remove(0);
    let content = fs::read(&pack).unwrap();
    fs::write(&pack, b"").unwrap();

    let r = store.pack(&opts(), all).unwrap();
    assert_eq!((r.packs_compacted, r.skipped_unreadable), (0, 1), "{r:?}");
    assert!(pack.exists(), "the only copy of the live chunks stays");

    // The disk is back: the chunks are all there, and compaction goes through.
    fs::write(&pack, content).unwrap();
    let r = store.pack(&opts(), all).unwrap();
    assert_eq!(r.packs_compacted, 1, "{r:?}");
    for (id, b) in &data[60..] {
        assert_eq!(&store.get(id).unwrap(), b);
    }
}

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use amana_crypto::{random_bytes, Hash};
use amana_library::{Head, HeadStore, HeadStoreError, SpaceId};
use amana_shared_kernel::{canonical, LockExt};

use amana_store_fs::private::{create_new_private, create_private_dir};

/// On-disk head storage: one file per version.
///
/// ```text
/// root/<space id in hex>/00000000000000000000.head
///                               /00000000000000000001.head …
/// ```
///
/// Appending is **exclusive and atomic**: the head is first written to a temporary
/// file, then published through a hard link to its final name. If two writers
/// target the same number, only one succeeds and the other gets `Conflict`.
///
/// The versions of one space that are kept in memory.
type Kept = Arc<Mutex<Vec<Head>>>;

/// The newest head of each space is kept in memory (checked against the next number on disk
/// at each read): finding the newest one by listing the folder cost a full listing (thousands of entries
/// after a photo backup, each a round trip on a network disk) for every file added.
#[derive(Debug, Clone)]
pub struct FsHeadStore {
    root: PathBuf,
    tips: Arc<Mutex<HashMap<SpaceId, Head>>>,
    /// The versions already read, oldest first: a version never changes once written, so a
    /// history is the ones kept plus the new numbers on disk, not a read of every file.
    ///
    /// One lock per space: reading a large history from a slow disk takes minutes, and must
    /// not hold up the other spaces (or a question about what is kept).
    history: Arc<Mutex<HashMap<SpaceId, Kept>>>,
    /// One append at a time: the check of the tip, the publication and the update of the tip.
    appending: Arc<Mutex<()>>,
    /// How many versions the snapshot of each space holds (see [`Self::save_snapshot`]).
    snapshots: Arc<Mutex<HashMap<SpaceId, usize>>>,
}

/// The first line of a snapshot.
const SNAPSHOT_MAGIC: &str = "AMHS1";
/// A snapshot is written again when this many versions were read or added since the last one.
#[cfg(not(test))]
const SNAPSHOT_EVERY: usize = 1000;
#[cfg(test)]
const SNAPSHOT_EVERY: usize = 40;

impl FsHeadStore {
    /// The versions kept in memory, per space.
    pub(crate) fn cached(&self) -> Vec<(SpaceId, Option<usize>)> {
        let spaces: Vec<_> = self
            .history
            .locked()
            .iter()
            .map(|(space, heads)| (*space, heads.clone()))
            .collect();
        spaces
            .into_iter()
            // A space being read is not waited for: it is `None`.
            .map(|(space, heads)| (space, heads.try_lock().ok().map(|h| h.len())))
            .collect()
    }

    /// The versions of a space that are kept, to read or extend.
    fn kept(&self, space: &SpaceId) -> Kept {
        self.history.locked().entry(*space).or_default().clone()
    }

    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        create_private_dir(&root)?;
        Ok(Self {
            root,
            tips: Arc::default(),
            history: Arc::default(),
            appending: Arc::default(),
            snapshots: Arc::default(),
        })
    }

    /// Spaces for which at least one head is held.
    pub fn list_spaces(&self) -> io::Result<Vec<SpaceId>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if let Some(hash) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<Hash>().ok())
            {
                out.push(SpaceId::from_hash(hash));
            }
        }
        Ok(out)
    }

    /// Deletes every version of a space held here.
    pub fn remove_space(&self, space: &SpaceId) -> io::Result<()> {
        self.tips.locked().remove(space);
        self.history.locked().remove(space);
        self.snapshots.locked().remove(space);
        let _ = fs::remove_file(self.snapshot_path(space));
        match fs::remove_dir_all(self.space_dir(space)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn space_dir(&self, space: &SpaceId) -> PathBuf {
        self.root.join(space.to_string())
    }

    /// The snapshot of a space sits next to its folder of versions, not in it.
    fn snapshot_path(&self, space: &SpaceId) -> PathBuf {
        self.root.join(format!("{space}.snapshot"))
    }

    /// The versions the last snapshot of the space holds, or none if there is no usable one.
    ///
    /// A space with tens of thousands of versions is tens of thousands of small files, and on a
    /// network disk each one is a round trip: reading them again at every start kept the disk busy
    /// for many minutes, and everything else with it. The snapshot is one file, read in one go.
    /// Whatever is wrong with it (a missing line, a number out of order, a version that does not
    /// follow the one before, a sum that does not match) makes it unused: the folder is the truth.
    fn read_snapshot(&self, space: &SpaceId) -> Option<Vec<Head>> {
        let bytes = fs::read(self.snapshot_path(space)).ok()?;
        let end = bytes.iter().position(|&b| b == b'\n')?;
        let header = std::str::from_utf8(&bytes[..end]).ok()?;
        let mut parts = header.split(' ');
        if parts.next()? != SNAPSHOT_MAGIC {
            return None;
        }
        let count: usize = parts.next()?.parse().ok()?;
        let sum: Hash = parts.next()?.parse().ok()?;
        let body = &bytes[end + 1..];
        if Hash::of(body) != sum {
            return None;
        }
        let mut heads: Vec<Head> = Vec::with_capacity(count);
        let mut at = 0;
        while at < body.len() {
            let len = u32::from_be_bytes(body.get(at..at + 4)?.try_into().ok()?) as usize;
            let head: Head = canonical::decode(body.get(at + 4..at + 4 + len)?).ok()?;
            at += 4 + len;
            let follows = match heads.last() {
                None => true,
                Some(last) => {
                    head.body.seq == last.body.seq + 1 && head.body.prev == Some(last.hash())
                }
            };
            if head.body.space != *space || !follows {
                return None;
            }
            heads.push(head);
        }
        (heads.len() == count).then_some(heads)
    }

    /// Writes the versions of the space in one file, replacing the last snapshot (written aside,
    /// then renamed: a snapshot is whole or absent). A failure is not one: the next start reads
    /// the folder, as before snapshots.
    fn save_snapshot(&self, space: &SpaceId, heads: &[Head]) {
        let mut body = Vec::new();
        for head in heads {
            let Ok(bytes) = canonical::encode(head) else {
                return;
            };
            body.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            body.extend_from_slice(&bytes);
        }
        let mut out =
            format!("{SNAPSHOT_MAGIC} {} {}\n", heads.len(), Hash::of(&body)).into_bytes();
        out.extend_from_slice(&body);
        let target = self.snapshot_path(space);
        let tmp = self.root.join(format!(
            ".tmp-snapshot-{}",
            hex::encode(random_bytes::<8>())
        ));
        let written = (|| -> io::Result<()> {
            use std::io::Write;
            let mut file = create_new_private(&tmp)?;
            file.write_all(&out)?;
            file.sync_all()?;
            fs::rename(&tmp, &target)
        })();
        match written {
            Ok(()) => {
                self.snapshots.locked().insert(*space, heads.len());
            }
            Err(_) => {
                let _ = fs::remove_file(&tmp);
            }
        }
    }

    fn head_path(dir: &Path, seq: u64) -> PathBuf {
        dir.join(format!("{seq:020}.head"))
    }

    /// Sequence numbers present, sorted.
    fn sequence_numbers(dir: &Path) -> Result<Vec<u64>, HeadStoreError> {
        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(backend(e)),
        };
        let mut seqs = Vec::new();
        for entry in entries {
            let entry = entry.map_err(backend)?;
            if let Some(seq) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".head"))
                .and_then(|n| n.parse::<u64>().ok())
            {
                seqs.push(seq);
            }
        }
        seqs.sort_unstable();
        Ok(seqs)
    }

    fn read_head(dir: &Path, seq: u64) -> Result<Head, HeadStoreError> {
        let bytes = fs::read(Self::head_path(dir, seq)).map_err(backend)?;
        let head: Head = canonical::decode(&bytes)
            .map_err(|_| HeadStoreError::Backend(format!("head {seq} unreadable")))?;
        head.verify()
            .map_err(|_| HeadStoreError::Backend(format!("head {seq}: invalid signature")))?;
        if head.body.seq != seq {
            return Err(HeadStoreError::Backend(format!(
                "head {seq}: inconsistent number"
            )));
        }
        Ok(head)
    }
}

fn backend(e: io::Error) -> HeadStoreError {
    HeadStoreError::Backend(e.to_string())
}

impl HeadStore for FsHeadStore {
    fn latest(&self, space: &SpaceId) -> Result<Option<Head>, HeadStoreError> {
        let dir = self.space_dir(space);
        let cached = self.tips.locked().get(space).cloned();
        if let Some(head) = cached {
            // One look for the next number instead of a listing: files put in the folder by
            // something else (a restored backup, a copy) are still noticed.
            if !Self::head_path(&dir, head.body.seq + 1).exists() {
                return Ok(Some(head));
            }
            self.tips.locked().remove(space);
        }
        let head = match Self::sequence_numbers(&dir)?.last() {
            Some(seq) => Self::read_head(&dir, *seq)?,
            None => return Ok(None),
        };
        // An append may have finished while the disk was being read: never go back.
        let mut tips = self.tips.locked();
        match tips.get(space) {
            Some(known) if known.body.seq >= head.body.seq => Ok(Some(known.clone())),
            _ => {
                tips.insert(*space, head.clone());
                Ok(Some(head))
            }
        }
    }

    fn append(&self, head: &Head) -> Result<(), HeadStoreError> {
        head.verify().map_err(|_| HeadStoreError::Malformed)?;
        let _one_at_a_time = self.appending.locked();
        let space = head.body.space;
        let result = self.append_checked(head);
        match &result {
            Ok(()) => {
                self.tips.locked().insert(space, head.clone());
            }
            // Whatever happened, the next read looks at the disk again.
            Err(_) => {
                self.tips.locked().remove(&space);
            }
        }
        result
    }

    fn after(
        &self,
        space: &SpaceId,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Head>, HeadStoreError> {
        let kept = self.kept(space);
        let mut cache = kept.locked();
        let known = self.refreshed(&mut cache, space)?;
        let from = after.map_or(0, |a| known.partition_point(|h| h.body.seq <= a));
        Ok(known[from..].iter().take(limit).cloned().collect())
    }

    fn history(&self, space: &SpaceId) -> Result<Vec<Head>, HeadStoreError> {
        let kept = self.kept(space);
        let mut cache = kept.locked();
        Ok(self.refreshed(&mut cache, space)?.clone())
    }

    fn get(&self, space: &SpaceId, hash: &Hash) -> Result<Option<Head>, HeadStoreError> {
        // Looked for from the newest, without copying the history: the version asked for is most
        // often a recent one.
        let kept = self.kept(space);
        let mut cache = kept.locked();
        let known = self.refreshed(&mut cache, space)?;
        Ok(known.iter().rev().find(|h| h.hash() == *hash).cloned())
    }
}

impl FsHeadStore {
    /// Reads the versions `seqs`, several at a time: each file is a round trip on a network disk,
    /// and a space with tens of thousands of them takes the better part of an hour one by one.
    fn read_heads(dir: &Path, seqs: &[u64]) -> Result<Vec<Head>, HeadStoreError> {
        const PARALLEL_READS: usize = 32;
        const PER_THREAD_MIN: usize = 64;
        if seqs.len() < PER_THREAD_MIN * 2 {
            return seqs.iter().map(|&seq| Self::read_head(dir, seq)).collect();
        }
        let per_thread = seqs.len().div_ceil(PARALLEL_READS).max(PER_THREAD_MIN);
        let parts: Vec<Result<Vec<Head>, HeadStoreError>> = std::thread::scope(|scope| {
            let workers: Vec<_> = seqs
                .chunks(per_thread)
                .map(|part| {
                    scope.spawn(move || {
                        part.iter()
                            .map(|&seq| Self::read_head(dir, seq))
                            .collect::<Result<Vec<_>, _>>()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|w| {
                    w.join()
                        .unwrap_or_else(|_| Err(HeadStoreError::Backend("reader panicked".into())))
                })
                .collect()
        });
        let mut all = Vec::with_capacity(seqs.len());
        for part in parts {
            all.extend(part?);
        }
        Ok(all)
    }

    /// The versions of a space, read from disk only as far as they are not already kept.
    fn refreshed<'a>(
        &self,
        known: &'a mut Vec<Head>,
        space: &SpaceId,
    ) -> Result<&'a Vec<Head>, HeadStoreError> {
        let dir = self.space_dir(space);
        // After a start nothing is kept yet: the snapshot gives what it holds, and the folder
        // only what came after.
        if known.is_empty() {
            if let Some(heads) = self.read_snapshot(space) {
                self.snapshots.locked().insert(*space, heads.len());
                *known = heads;
            }
        }
        // What is kept still holds while its first and last files are there: only the numbers
        // after it are looked for, one file each. Listing a folder of tens of thousands of files
        // is a long job on a network disk, and a version is added after nearly every write.
        let intact = match (known.first(), known.last()) {
            (Some(first), Some(last)) => {
                Self::head_path(&dir, first.body.seq).exists()
                    && Self::head_path(&dir, last.body.seq).exists()
            }
            _ => false,
        };
        if intact {
            while let Some(last) = known.last() {
                let next = last.body.seq + 1;
                if !Self::head_path(&dir, next).exists() {
                    break;
                }
                known.push(Self::read_head(&dir, next)?);
            }
        } else {
            let seqs = Self::sequence_numbers(&dir)?;
            // What is kept must still be the beginning of what is on disk; if not, start again.
            let beginning = match known.last() {
                None => true,
                Some(last) => seqs.get(known.len() - 1) == Some(&last.body.seq),
            };
            if !beginning {
                known.clear();
            }
            known.extend(Self::read_heads(&dir, &seqs[known.len()..])?);
        }
        let saved = self.snapshots.locked().get(space).copied().unwrap_or(0);
        if known.len() >= saved + SNAPSHOT_EVERY {
            self.save_snapshot(space, known);
        }
        Ok(known)
    }
}

impl FsHeadStore {
    fn append_checked(&self, head: &Head) -> Result<(), HeadStoreError> {
        let dir = self.space_dir(&head.body.space);
        create_private_dir(&dir).map_err(backend)?;

        match self.latest(&head.body.space)? {
            None => {
                if head.body.seq != 0 || head.body.prev.is_some() {
                    return Err(HeadStoreError::Conflict);
                }
            }
            Some(last) => {
                if head.body.seq != last.body.seq + 1 || head.body.prev != Some(last.hash()) {
                    return Err(HeadStoreError::Conflict);
                }
            }
        }

        let bytes = canonical::encode(head)
            .map_err(|_| HeadStoreError::Backend("serialization failed".into()))?;
        let tmp = dir.join(format!(".tmp-{}", hex::encode(random_bytes::<8>())));
        let write = || -> io::Result<()> {
            use std::io::Write;
            let mut file = create_new_private(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()
        };
        write().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            backend(e)
        })?;

        // Exclusive publication: fails if another writer took this number in the meantime.
        let target = Self::head_path(&dir, head.body.seq);
        let published = match fs::hard_link(&tmp, &target) {
            // Some file systems (a CIFS mount without Unix extensions, FAT) have no hard links:
            // publish with a rename after checking the number is still free. The data directory
            // is locked by a single daemon, so nobody else takes it in between.
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists && !target.exists() => {
                fs::rename(&tmp, &target)
            }
            other => other,
        };
        let _ = fs::remove_file(&tmp);
        match published {
            Ok(()) => {
                if let Ok(d) = fs::File::open(&dir) {
                    let _ = d.sync_all();
                }
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(HeadStoreError::Conflict),
            Err(e) => Err(backend(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use amana_identity::{MemberIdentity, MemberSeed};
    use amana_library::{Epoch, HeadBody, Space};
    use amana_shared_kernel::Timestamp;
    use amana_storage::ChunkId;

    fn person() -> MemberIdentity {
        MemberSeed::generate().identity()
    }

    fn head(
        author: &MemberIdentity,
        space: SpaceId,
        seq: u64,
        prev: Option<Hash>,
        root: &[u8],
    ) -> Head {
        Head::sign(
            author,
            HeadBody {
                space,
                epoch: Epoch::FIRST,
                seq,
                prev,
                root: ChunkId::of(root),
                author: author.id(),
                timestamp: Timestamp::from_secs(seq),
            },
        )
        .unwrap()
    }

    #[test]
    fn chain_roundtrip_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let h0 = head(&alice, space, 0, None, b"r0");
        let h1 = head(&alice, space, 1, Some(h0.hash()), b"r1");
        {
            let store = FsHeadStore::open(dir.path()).unwrap();
            assert!(store.latest(&space).unwrap().is_none());
            store.append(&h0).unwrap();
            store.append(&h1).unwrap();
        }
        let store = FsHeadStore::open(dir.path()).unwrap();
        assert_eq!(store.latest(&space).unwrap().unwrap(), h1);
        assert_eq!(store.history(&space).unwrap(), vec![h0.clone(), h1]);
        assert_eq!(store.get(&space, &h0.hash()).unwrap(), Some(h0));
        assert_eq!(store.list_spaces().unwrap(), vec![space]);
    }

    /// Appends a chain of `n` versions to a store in `dir`.
    fn chain(dir: &Path, n: u64) -> (SpaceId, Vec<Head>, MemberIdentity) {
        let alice = person();
        let space = Space::create(&alice).id();
        let store = FsHeadStore::open(dir).unwrap();
        let mut heads: Vec<Head> = Vec::new();
        for seq in 0..n {
            let prev = heads.last().map(Head::hash);
            let h = head(&alice, space, seq, prev, &seq.to_be_bytes());
            store.append(&h).unwrap();
            heads.push(h);
        }
        (space, heads, alice)
    }

    #[test]
    fn a_start_reads_the_snapshot_and_only_what_came_after() {
        let dir = tempfile::tempdir().unwrap();
        let (space, heads, alice) = chain(dir.path(), SNAPSHOT_EVERY as u64 + 20);
        // The first read writes the snapshot.
        let first = FsHeadStore::open(dir.path()).unwrap();
        assert_eq!(first.history(&space).unwrap(), heads);
        assert!(first.snapshot_path(&space).exists());
        // A version in the middle goes missing from the folder: only the snapshot still has it,
        // so a start that gets it back from there used the snapshot.
        fs::remove_file(FsHeadStore::head_path(&first.space_dir(&space), 20)).unwrap();
        let second = FsHeadStore::open(dir.path()).unwrap();
        assert_eq!(second.history(&space).unwrap(), heads);
        // A version added after the snapshot is found in the folder.
        let last = heads.last().unwrap();
        let next = head(
            &alice,
            space,
            last.body.seq + 1,
            Some(last.hash()),
            b"after",
        );
        second.append(&next).unwrap();
        let third = FsHeadStore::open(dir.path()).unwrap();
        assert_eq!(third.history(&space).unwrap().len(), heads.len() + 1);
    }

    #[test]
    fn a_damaged_snapshot_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let (space, heads, _) = chain(dir.path(), SNAPSHOT_EVERY as u64 + 5);
        let store = FsHeadStore::open(dir.path()).unwrap();
        store.history(&space).unwrap();
        let path = store.snapshot_path(&space);
        let mut bytes = fs::read(&path).unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 0xFF;
        fs::write(&path, bytes).unwrap();
        fs::remove_file(FsHeadStore::head_path(&store.space_dir(&space), 3)).unwrap();
        let again = FsHeadStore::open(dir.path()).unwrap();
        // The folder is the truth: without the missing file, one version less.
        assert_eq!(again.history(&space).unwrap().len(), heads.len() - 1);
    }

    #[test]
    fn forks_and_gaps_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let h0 = head(&alice, space, 0, None, b"r0");
        store.append(&h0).unwrap();
        assert!(matches!(
            store.append(&head(&alice, space, 0, None, b"other")),
            Err(HeadStoreError::Conflict)
        ));
        assert!(matches!(
            store.append(&head(&alice, space, 2, Some(h0.hash()), b"x")),
            Err(HeadStoreError::Conflict)
        ));
        assert!(matches!(
            store.append(&head(&alice, space, 1, Some(Hash::of(b"fake")), b"x")),
            Err(HeadStoreError::Conflict)
        ));
    }

    #[test]
    fn racing_writers_get_exactly_one_winner_per_slot() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let h0 = head(&alice, space, 0, None, b"r0");
        store.append(&h0).unwrap();

        let results: Vec<bool> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|i| {
                    let (store, alice, prev) = (&store, &alice, h0.hash());
                    scope.spawn(move || {
                        let h = head(alice, space, 1, Some(prev), format!("r{i}").as_bytes());
                        store.append(&h).is_ok()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(results.iter().filter(|ok| **ok).count(), 1);
        assert_eq!(store.history(&space).unwrap().len(), 2);
    }

    #[test]
    fn the_history_reads_only_the_new_versions_and_notices_a_space_that_was_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let h0 = head(&alice, space, 0, None, b"r0");
        let h1 = head(&alice, space, 1, Some(h0.hash()), b"r1");
        store.append(&h0).unwrap();
        assert_eq!(store.history(&space).unwrap(), vec![h0.clone()]);
        store.append(&h1).unwrap();
        assert_eq!(store.history(&space).unwrap(), vec![h0.clone(), h1.clone()]);

        // A history that no longer begins as the one kept is read again, from the disk.
        let first = FsHeadStore::head_path(&store.space_dir(&space), 0);
        fs::remove_file(&first).unwrap();
        assert_eq!(store.history(&space).unwrap(), vec![h1.clone()]);
        store.remove_space(&space).unwrap();
        assert!(store.history(&space).unwrap().is_empty());
        assert_eq!(store.get(&space, &h1.hash()).unwrap(), None);
    }

    #[test]
    fn a_long_history_read_in_parallel_comes_back_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let mut prev = None;
        for seq in 0..300u64 {
            let h = head(&alice, space, seq, prev, format!("r{seq}").as_bytes());
            prev = Some(h.hash());
            store.append(&h).unwrap();
        }
        let reopened = FsHeadStore::open(dir.path()).unwrap();
        let seqs: Vec<u64> = reopened
            .history(&space)
            .unwrap()
            .iter()
            .map(|h| h.body.seq)
            .collect();
        assert_eq!(seqs, (0..300).collect::<Vec<_>>());
    }

    #[test]
    fn tampered_files_are_detected_on_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        store.append(&head(&alice, space, 0, None, b"r0")).unwrap();
        let path = FsHeadStore::head_path(&store.space_dir(&space), 0);
        let mut bytes = fs::read(&path).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 1;
        fs::write(&path, bytes).unwrap();
        // The running store knows the newest head it wrote; a store opened afterwards (the
        // daemon restarting) reads the file and notices.
        let reopened = FsHeadStore::open(dir.path()).unwrap();
        assert!(reopened.latest(&space).is_err());
        assert!(reopened.history(&space).is_err());
    }

    #[test]
    fn no_temporary_files_remain() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let h0 = head(&alice, space, 0, None, b"r0");
        store.append(&h0).unwrap();
        let _ = store.append(&h0); // refused
        let names: Vec<_> = fs::read_dir(store.space_dir(&space))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }
}

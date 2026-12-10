use amana_shared_kernel::{LockExt, RwLockExt};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock,
    },
    time::{Duration, SystemTime},
};

use amana_crypto::random_bytes;

use amana_storage::{ChunkId, ChunkStore, StorageError};

use crate::{
    pack::{self, Loc, Packs, RECORD_HEADER},
    private::{create_new_private, create_private_dir, sync_dir},
};

/// Default granularity of the last-use timestamp.
const DEFAULT_TOUCH_AFTER: Duration = Duration::from_secs(300);

/// A chunk present on disk, seen without reading its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkInfo {
    pub id: ChunkId,
    pub size: u64,
    /// Last modification of the file (arrival date of the chunk, or of its last use).
    /// For a chunk stored in a pack: that of the pack, or of its last use since startup.
    pub modified: Option<std::time::SystemTime>,
}

/// Result of re-reading a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    Intact,
    Missing,
    /// The file exists but its hash no longer matches its name.
    Corrupted,
}

/// Settings for grouping into packs.
#[derive(Debug, Clone)]
pub struct PackOptions {
    /// Only chunks of at most this size are grouped.
    pub max_chunk_bytes: u64,
    /// A chunk newer than this stays loose (it may still be in active use).
    pub min_age: Duration,
    /// Target size of a pack.
    pub target_pack_bytes: u64,
    /// A pack with less than this live fraction is rewritten (0.0-1.0).
    pub compact_below: f64,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            max_chunk_bytes: 128 * 1024,
            min_age: Duration::from_secs(3600),
            target_pack_bytes: 32 * 1024 * 1024,
            compact_below: 0.6,
        }
    }
}

/// What a packing pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackReport {
    pub chunks_packed: usize,
    pub packs_written: usize,
    /// Bytes of chunks moved from one file each into a pack.
    pub bytes_packed: u64,
    /// Corrupted chunks left loose (the integrity check will deal with them).
    pub skipped_corrupt: usize,
    /// Packs left as they are because a chunk in them could not be read (an I/O error, not a
    /// damaged chunk): compacting would have dropped chunks that are only out of reach for now.
    pub skipped_unreadable: usize,
    pub packs_compacted: usize,
    /// Bytes returned to the disk by compaction.
    pub reclaimed_bytes: u64,
}

/// Storage usage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreStats {
    pub loose_chunks: usize,
    pub loose_bytes: u64,
    pub packed_chunks: usize,
    pub packed_bytes: u64,
    pub pack_files: usize,
    /// Dead bytes in packs (deleted chunks, not yet compacted).
    pub dead_bytes: u64,
}

/// On-disk storage: one file per chunk, filed by hash prefix, plus **packs** for small
/// chunks (see `pack`).
///
/// ```text
/// root/
/// ├─ tmp/                 writes in progress
/// ├─ packs/               small chunks grouped together
/// └─ ab/cd/abcd...(64 hex)  loose chunk
/// ```
///
/// Atomic write: temporary file, `fsync`, then rename. A chunk is therefore never visible
/// half-written, even after a power cut.
#[derive(Debug, Clone)]
pub struct FsChunkStore {
    root: PathBuf,
    /// A chunk whose date is older than this is "refreshed" when it is read again.
    touch_after_ms: Arc<AtomicU64>,
    packs: Arc<RwLock<Packs>>,
}

impl FsChunkStore {
    /// Opens (and creates if needed) a store in `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, StorageError> {
        let root = root.into();
        create_private_dir(&root.join("tmp"))?;
        let packs = Packs::open(root.join("packs"))?;
        Ok(Self {
            root,
            touch_after_ms: Arc::new(AtomicU64::new(DEFAULT_TOUCH_AFTER.as_millis() as u64)),
            packs: Arc::new(RwLock::new(packs)),
        })
    }

    fn packs(&self) -> std::sync::RwLockReadGuard<'_, Packs> {
        self.packs.reading()
    }

    fn packs_mut(&self) -> std::sync::RwLockWriteGuard<'_, Packs> {
        self.packs.writing()
    }

    /// Saves to disk the index of packs from which chunks were deleted. To be called after a
    /// series of deletions; it does not affect correctness (a stale index only resurrects
    /// deleted chunks, which garbage collection will delete again).
    pub fn flush(&self) {
        self.packs_mut().flush();
    }

    /// Reads a chunk stored in a pack (hash not verified here).
    fn read_packed(&self, id: &ChunkId) -> io::Result<Option<Vec<u8>>> {
        // A compaction can replace the pack between the lookup and the read: retry.
        for _ in 0..3 {
            let (path, loc) = {
                let packs = self.packs();
                let Some(loc) = packs.entries.get(id).copied() else {
                    return Ok(None);
                };
                let Some(path) = packs.pack_path(loc.pack) else {
                    return Ok(None);
                };
                (path, loc)
            };
            match pack::read_at(&path, loc.offset, loc.len as usize) {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    fn is_packed(&self, id: &ChunkId) -> bool {
        self.packs().entries.contains_key(id)
    }

    /// Granularity of the last-use timestamp (see [`FsChunkStore::touch`]).
    pub fn set_touch_granularity(&self, granularity: Duration) {
        self.touch_after_ms
            .store(granularity.as_millis() as u64, Ordering::SeqCst);
    }

    /// Notes that this chunk was just used: its modification date becomes "now", unless it is
    /// already more recent than the configured granularity (5 minutes by default), to avoid
    /// writing on every read. This date is used to evict the least recently used.
    /// No effect if the chunk does not exist; errors are ignored (it is only a hint).
    ///
    /// A chunk stored in a pack has no file of its own: its last use is kept in memory (lost
    /// on restart, where we fall back to the pack's date).
    pub fn touch(&self, id: &ChunkId) {
        // A packed chunk: noted in memory, under the read lock; no look at the disk.
        {
            let packs = self.packs();
            if packs.entries.contains_key(id) {
                packs.touched.locked().insert(*id, SystemTime::now());
                return;
            }
        }
        let path = self.path_of(id);
        let granularity = Duration::from_millis(self.touch_after_ms.load(Ordering::SeqCst));
        let stale = fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age >= granularity);
        if !stale {
            return;
        }
        if let Ok(file) = File::options().read(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    /// A piece of a chunk: `(total size, bytes [offset, offset + len))`, without reading the
    /// rest of the file. `None` if the chunk does not exist.
    ///
    /// Integrity is not re-checked here (that would require reading everything for each
    /// piece): the recipient verifies the hash of the complete chunk.
    pub fn read_range(
        &self,
        id: &ChunkId,
        offset: u64,
        len: usize,
    ) -> Result<Option<(u64, Vec<u8>)>, StorageError> {
        let mut file = match File::open(self.path_of(id)) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Stored in a pack: this is a small chunk, so read it whole.
                return Ok(self.read_packed(id)?.map(|bytes| {
                    let total = bytes.len() as u64;
                    let start = offset.min(total) as usize;
                    let end = (start + len).min(bytes.len());
                    (total, bytes[start..end].to_vec())
                }));
            }
            Err(e) => return Err(e.into()),
        };
        let total = file.metadata()?.len();
        let start = offset.min(total);
        let count = (len as u64).min(total - start) as usize;
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = vec![0u8; count];
        file.read_exact(&mut bytes)?;
        Ok(Some((total, bytes)))
    }

    /// Deletes a chunk and says how many bytes that freed (as [`FsChunkStore::total_bytes`]
    /// counts them), `None` if it was not there: a figure kept up to date by subtracting is
    /// worth one more file lookup, where measuring it again is a walk of every chunk.
    pub fn delete_sized(&self, id: &ChunkId) -> Result<Option<u64>, StorageError> {
        let mut packs = self.packs_mut();
        let path = self.path_of(id);
        let loose = match fs::metadata(&path) {
            Ok(meta) => match fs::remove_file(&path) {
                Ok(()) => Some(meta.len()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let packed = packs.entries.get(id).map(|loc| loc.len as u64);
        packs.remove(id);
        Ok(match (loose, packed) {
            (None, None) => None,
            (loose, packed) => Some(loose.unwrap_or(0) + packed.unwrap_or(0)),
        })
    }

    /// Cumulative size of the stored chunks (bytes), for hosting quotas. Counts the chunks'
    /// bytes, not the packs' (a pack's dead records are not counted).
    pub fn total_bytes(&self) -> Result<u64, StorageError> {
        let stats = self.stats()?;
        Ok(stats.loose_bytes + stats.packed_bytes)
    }

    /// The chunks of the packs, whose table is kept in memory.
    pub fn packed_entries(&self) -> usize {
        self.packs().entries.len()
    }

    /// Storage usage.
    pub fn stats(&self) -> Result<StoreStats, StorageError> {
        let mut stats = StoreStats::default();
        for info in self.scan_loose()? {
            stats.loose_chunks += 1;
            stats.loose_bytes += info.size;
        }
        let packs = self.packs();
        stats.packed_chunks = packs.entries.len();
        stats.packed_bytes = packs.entries.values().map(|l| l.len as u64).sum();
        stats.pack_files = packs.files.len();
        stats.dead_bytes = packs
            .files
            .values()
            .map(|f| f.file_len.saturating_sub(8 + f.live_len))
            .sum();
        Ok(stats)
    }

    /// Lists the chunks with their size and date, sorted by identifier, **without reading
    /// their content** (metadata only).
    pub fn scan(&self) -> Result<Vec<ChunkInfo>, StorageError> {
        let mut out = self.scan_loose()?;
        let loose: HashSet<ChunkId> = out.iter().map(|c| c.id).collect();
        {
            let packs = self.packs();
            let touched = packs.touched.locked();
            for (id, loc) in &packs.entries {
                if loose.contains(id) {
                    continue;
                }
                let pack_date = packs.files.get(&loc.pack).map(|f| f.modified);
                let used = touched.get(id).copied();
                out.push(ChunkInfo {
                    id: *id,
                    size: loc.len as u64,
                    modified: match (pack_date, used) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    },
                });
            }
        }
        out.sort_by_key(|c| c.id);
        Ok(out)
    }

    fn scan_loose(&self) -> Result<Vec<ChunkInfo>, StorageError> {
        let mut out = Vec::new();
        for level1 in read_dirs(&self.root)? {
            if level1
                .file_name()
                .is_some_and(|n| n == "tmp" || n == "packs")
            {
                continue;
            }
            for level2 in read_dirs(&level1)? {
                for entry in fs::read_dir(&level2)? {
                    let entry = entry?;
                    let Some(id) = entry
                        .file_name()
                        .to_str()
                        .and_then(|name| name.parse::<ChunkId>().ok())
                    else {
                        continue;
                    };
                    let meta = entry.metadata()?;
                    out.push(ChunkInfo {
                        id,
                        size: meta.len(),
                        modified: meta.modified().ok(),
                    });
                }
            }
        }
        out.sort_by_key(|c| c.id);
        Ok(out)
    }

    /// A page of sorted identifiers, strictly after `after` (at most `limit`), and `true` if
    /// more remain. Only reads the necessary directories (loose chunks are filed by hash
    /// prefix): requesting pages one after another does not scan everything each time.
    pub fn ids_after(
        &self,
        after: Option<&ChunkId>,
        limit: usize,
    ) -> Result<(Vec<ChunkId>, bool), StorageError> {
        let want = limit + 1;
        let loose = self.loose_ids_after(after, want)?;
        let packed: Vec<ChunkId> = {
            use std::ops::Bound::{Excluded, Unbounded};
            let packs = self.packs();
            let lower = after.map_or(Unbounded, Excluded);
            packs
                .entries
                .range((lower, Unbounded))
                .map(|(id, _)| *id)
                .take(want)
                .collect()
        };
        // Merge of two sorted lists, without duplicates (a chunk can be both loose AND in a pack
        // after a crash).
        let mut out = Vec::with_capacity(want);
        let (mut a, mut b) = (loose.into_iter().peekable(), packed.into_iter().peekable());
        while out.len() < want {
            let next = match (a.peek(), b.peek()) {
                (Some(x), Some(y)) if x == y => {
                    b.next();
                    a.next()
                }
                (Some(x), Some(y)) if x < y => a.next(),
                (Some(_), Some(_)) => b.next(),
                (Some(_), None) => a.next(),
                (None, Some(_)) => b.next(),
                (None, None) => break,
            };
            out.extend(next);
        }
        let more = out.len() > limit;
        out.truncate(limit);
        Ok((out, more))
    }

    /// Loose chunks after `after`, in ascending order, reading only the useful directories.
    fn loose_ids_after(
        &self,
        after: Option<&ChunkId>,
        want: usize,
    ) -> Result<Vec<ChunkId>, StorageError> {
        let hex_after = after.map(|a| a.to_string());
        let (p1, p2) = match &hex_after {
            Some(h) => (&h[0..2], &h[2..4]),
            None => ("", ""),
        };
        let sorted_dirs = |dir: &Path| -> io::Result<Vec<(String, PathBuf)>> {
            let mut dirs: Vec<(String, PathBuf)> = fs::read_dir(dir)?
                .filter_map(Result::ok)
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
                .filter(|(n, _)| n.len() == 2 && n.bytes().all(|b| b.is_ascii_hexdigit()))
                .collect();
            dirs.sort();
            Ok(dirs)
        };
        let mut out = Vec::new();
        for (n1, d1) in sorted_dirs(&self.root)? {
            if n1.as_str() < p1 {
                continue;
            }
            for (n2, d2) in sorted_dirs(&d1)? {
                if n1.as_str() == p1 && n2.as_str() < p2 {
                    continue;
                }
                let mut ids: Vec<ChunkId> = fs::read_dir(&d2)?
                    .filter_map(Result::ok)
                    .filter_map(|e| e.file_name().to_str().and_then(|n| n.parse().ok()))
                    .filter(|id| after.is_none_or(|a| id > a))
                    .collect();
                ids.sort();
                out.extend(ids);
                if out.len() >= want {
                    out.truncate(want);
                    return Ok(out);
                }
            }
        }
        Ok(out)
    }

    /// Re-reads the chunk (loose or in a pack) and recomputes its hash.
    pub fn verify(&self, id: &ChunkId) -> Result<Integrity, StorageError> {
        match fs::read(self.path_of(id)) {
            Ok(bytes) if id.matches(&bytes) => return Ok(Integrity::Intact),
            Ok(_) => return Ok(Integrity::Corrupted),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        match self.read_packed(id) {
            Ok(Some(bytes)) if id.matches(&bytes) => Ok(Integrity::Intact),
            Ok(Some(_)) => Ok(Integrity::Corrupted),
            Ok(None) => Ok(Integrity::Missing),
            // A truncated or unreadable pack: that chunk is lost.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(Integrity::Corrupted),
            Err(e) => Err(e.into()),
        }
    }

    /// Groups small loose chunks into packs, then compacts packs that are too dead.
    ///
    /// `budget(bytes)` is called before each chunk read: returning `false` stops the pass
    /// cleanly (what is already grouped stays grouped).
    pub fn pack(
        &self,
        options: &PackOptions,
        mut budget: impl FnMut(u64) -> bool,
    ) -> Result<PackReport, StorageError> {
        let mut report = PackReport::default();
        let now = SystemTime::now();
        let mut candidates: Vec<ChunkInfo> = self
            .scan_loose()?
            .into_iter()
            .filter(|c| c.size <= options.max_chunk_bytes)
            .filter(|c| {
                c.modified
                    .and_then(|m| now.duration_since(m).ok())
                    .is_some_and(|age| age >= options.min_age)
            })
            .collect();
        candidates.sort_by_key(|c| c.modified);

        let mut batch: Vec<(ChunkId, Vec<u8>)> = Vec::new();
        let mut batch_bytes = 0u64;
        let mut stopped = false;
        let mut candidates = candidates.into_iter().peekable();
        while candidates.peek().is_some() || !batch.is_empty() {
            while let Some(c) = candidates.peek().copied() {
                if batch_bytes >= options.target_pack_bytes {
                    break;
                }
                candidates.next();
                if !budget(c.size) {
                    stopped = true;
                    break;
                }
                match fs::read(self.path_of(&c.id)) {
                    Ok(bytes) if c.id.matches(&bytes) => {
                        batch_bytes += bytes.len() as u64 + RECORD_HEADER;
                        batch.push((c.id, bytes));
                    }
                    Ok(_) => report.skipped_corrupt += 1,
                    Err(_) => {} // deleted in the meantime
                }
            }
            // A tiny pack is not worth it (unless it ends a full batch).
            let worthwhile = batch.len() >= 16 || batch_bytes >= 1024 * 1024;
            if worthwhile {
                self.commit_batch(std::mem::take(&mut batch), &mut report)?;
                batch_bytes = 0;
            } else {
                batch.clear();
                batch_bytes = 0;
            }
            if stopped {
                break;
            }
        }

        if !stopped {
            self.compact(options, &mut budget, &mut report)?;
        }
        Ok(report)
    }

    /// Writes a pack, then files its chunks in the index and deletes the loose files.
    fn commit_batch(
        &self,
        batch: Vec<(ChunkId, Vec<u8>)>,
        report: &mut PackReport,
    ) -> Result<(), StorageError> {
        let pack_dir = self.root.join("packs");
        let (name, file_len, placed) = pack::write_pack(&pack_dir, &self.root.join("tmp"), &batch)?;
        // Under the lock: a chunk deleted during the write must not come back.
        let mut packs = self.packs_mut();
        let keep: Vec<(ChunkId, u64, u32)> = placed
            .into_iter()
            .filter(|(id, _, _)| self.path_of(id).is_file() && !packs.entries.contains_key(id))
            .collect();
        if keep.is_empty() {
            let _ = fs::remove_file(pack_dir.join(format!("{name}.pack")));
            return Ok(());
        }
        packs.add_pack(name, file_len, &keep)?;
        // The chunks are in the index: the lock is let go before the loose files are removed (one
        // call each, on a network disk; every read and every write of the store waits for the
        // lock). Until a file is removed, the chunk is there twice, which is harmless: a crash
        // here leaves the same state, and the next pass removes the leftovers.
        drop(packs);
        for (id, _, len) in &keep {
            let _ = fs::remove_file(self.path_of(id));
            report.chunks_packed += 1;
            report.bytes_packed += *len as u64;
        }
        report.packs_written += 1;
        Ok(())
    }

    /// Rewrites the packs whose live fraction is too low.
    fn compact(
        &self,
        options: &PackOptions,
        budget: &mut impl FnMut(u64) -> bool,
        report: &mut PackReport,
    ) -> Result<(), StorageError> {
        let victims: Vec<u32> = {
            let packs = self.packs();
            packs
                .files
                .iter()
                .filter(|(_, f)| {
                    let body = f.file_len.saturating_sub(8).max(1);
                    (f.live_len as f64) / (body as f64) < options.compact_below
                })
                .map(|(p, _)| *p)
                .collect()
        };
        for pack_id in victims {
            let (old_path, old_len, live): (PathBuf, u64, Vec<(ChunkId, Loc)>) = {
                let packs = self.packs();
                let Some(path) = packs.pack_path(pack_id) else {
                    continue;
                };
                (
                    path,
                    packs.files[&pack_id].file_len,
                    packs
                        .entries
                        .iter()
                        .filter(|(_, l)| l.pack == pack_id)
                        .map(|(id, l)| (*id, *l))
                        .collect(),
                )
            };
            let mut records = Vec::with_capacity(live.len());
            let mut unreadable = false;
            for (id, loc) in &live {
                if !budget(loc.len as u64) {
                    return Ok(());
                }
                match pack::read_at(&old_path, loc.offset, loc.len as usize) {
                    Ok(bytes) if id.matches(&bytes) => records.push((*id, bytes)),
                    // Damaged in the pack: do not copy it over (the integrity check will declare it
                    // missing and repair it).
                    Ok(_) => report.skipped_corrupt += 1,
                    // Could not be read at all (a network disk that blinks, a failing disk): that
                    // says nothing about the chunk. The old pack is the only copy: leave it.
                    Err(_) => {
                        unreadable = true;
                        break;
                    }
                }
            }
            if unreadable {
                report.skipped_unreadable += 1;
                continue;
            }
            if records.is_empty() {
                self.packs_mut().drop_pack(pack_id);
                report.packs_compacted += 1;
                report.reclaimed_bytes += old_len;
                continue;
            }
            let pack_dir = self.root.join("packs");
            let (name, file_len, placed) =
                pack::write_pack(&pack_dir, &self.root.join("tmp"), &records)?;
            let mut packs = self.packs_mut();
            // Only chunks still in place in the old pack move into the new one.
            let keep: Vec<(ChunkId, u64, u32)> = placed
                .into_iter()
                .filter(|(id, _, _)| packs.entries.get(id).is_some_and(|l| l.pack == pack_id))
                .collect();
            if keep.is_empty() {
                let _ = fs::remove_file(pack_dir.join(format!("{name}.pack")));
            } else {
                // `add_pack` does not replace entries: lift them, and put them back if it fails,
                // so that the chunks do not read as missing while the old pack is still there.
                let lifted: Vec<(ChunkId, Loc)> = keep
                    .iter()
                    .filter_map(|(id, _, _)| packs.entries.remove(id).map(|l| (*id, l)))
                    .collect();
                if let Err(e) = packs.add_pack(name.clone(), file_len, &keep) {
                    packs.entries.extend(lifted);
                    let _ = fs::remove_file(pack_dir.join(format!("{name}.pack")));
                    return Err(e.into());
                }
            }
            packs.drop_pack(pack_id);
            report.packs_compacted += 1;
            report.reclaimed_bytes += old_len.saturating_sub(file_len);
        }
        Ok(())
    }

    fn path_of(&self, id: &ChunkId) -> PathBuf {
        let hex = id.to_string();
        self.root.join(&hex[0..2]).join(&hex[2..4]).join(hex)
    }
}

impl ChunkStore for FsChunkStore {
    fn put(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, StorageError> {
        if !id.matches(bytes) {
            return Err(StorageError::HashMismatch(id));
        }
        let target = self.path_of(&id);
        if target.exists() || self.is_packed(&id) {
            return Ok(false);
        }
        let tmp = self
            .root
            .join("tmp")
            .join(hex::encode(random_bytes::<12>()));
        let write = || -> io::Result<()> {
            let mut file = create_new_private(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            let shard = target.parent().expect("a chunk path has a parent");
            let new_shard = !shard.exists();
            create_private_dir(shard)?;
            fs::rename(&tmp, &target)?;
            // The chunk is acknowledged: its name must survive a power cut.
            sync_dir(shard);
            if new_shard {
                if let Some(parent) = shard.parent() {
                    sync_dir(parent);
                }
            }
            Ok(())
        };
        if let Err(e) = write() {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(true)
    }

    fn get(&self, id: &ChunkId) -> Result<Vec<u8>, StorageError> {
        let bytes = match fs::read(self.path_of(id)) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => match self.read_packed(id) {
                Ok(Some(b)) => b,
                Ok(None) => return Err(StorageError::NotFound(*id)),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Err(StorageError::Corrupted(*id))
                }
                Err(e) => return Err(e.into()),
            },
            Err(e) => return Err(e.into()),
        };
        if !id.matches(&bytes) {
            return Err(StorageError::Corrupted(*id));
        }
        Ok(bytes)
    }

    fn has(&self, id: &ChunkId) -> Result<bool, StorageError> {
        // The packs are in memory: a lookup costs nothing, a file test is a round trip on a network disk.
        Ok(self.is_packed(id) || self.path_of(id).is_file())
    }

    fn delete(&self, id: &ChunkId) -> Result<bool, StorageError> {
        // Under the packs lock: does not race with a packing pass in progress.
        let mut packs = self.packs_mut();
        let loose = match fs::remove_file(self.path_of(id)) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        let packed = packs.remove(id);
        Ok(loose || packed)
    }

    fn ids(&self) -> Result<Vec<ChunkId>, StorageError> {
        Ok(self.scan()?.into_iter().map(|c| c.id).collect())
    }
}

fn read_dirs(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            out.push(entry.path());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn satisfies_the_conformance_suite() {
        let dir = tempfile::tempdir().unwrap();
        amana_storage::conformance_suite(&FsChunkStore::open(dir.path()).unwrap());
    }

    #[test]
    fn scan_and_verify_see_damage_without_the_chunk_being_read_by_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let a = store.put_bytes(b"alpha alpha alpha").unwrap();
        let b = store.put_bytes(b"beta beta").unwrap();
        let c = store.put_bytes(b"gamma").unwrap();
        let scan = store.scan().unwrap();
        assert_eq!(scan.len(), 3);
        assert!(scan.windows(2).all(|w| w[0].id < w[1].id), "sorted");
        assert_eq!(scan.iter().find(|i| i.id == a).unwrap().size, 17);
        assert!(scan.iter().all(|i| i.modified.is_some()));
        assert_eq!(store.verify(&a).unwrap(), Integrity::Intact);

        // One byte flipped on disk, one file deleted.
        let hex = b.to_string();
        let path = dir.path().join(&hex[0..2]).join(&hex[2..4]).join(&hex);
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 1;
        fs::write(&path, bytes).unwrap();
        store.delete(&c).unwrap();
        assert_eq!(store.verify(&b).unwrap(), Integrity::Corrupted);
        assert_eq!(store.verify(&c).unwrap(), Integrity::Missing);
        assert_eq!(
            store.scan().unwrap().len(),
            2,
            "the damaged chunk stays listed"
        );
    }

    #[test]
    fn touch_refreshes_the_date_only_when_it_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let id = store.put_bytes(b"a chunk").unwrap();
        let modified = |s: &FsChunkStore| s.scan().unwrap()[0].modified.unwrap();
        // Age the file by 2 hours.
        let past = SystemTime::now() - Duration::from_secs(7200);
        let hex = id.to_string();
        let path = dir.path().join(&hex[0..2]).join(&hex[2..4]).join(&hex);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(past)
            .unwrap();

        store.set_touch_granularity(Duration::from_secs(3600 * 24));
        store.touch(&id); // less than 24 h apart: no write
        assert!(modified(&store) <= past + Duration::from_secs(1));

        store.set_touch_granularity(Duration::from_secs(300));
        store.touch(&id); // 2 h apart: refreshed
        let fresh = modified(&store);
        assert!(SystemTime::now().duration_since(fresh).unwrap() < Duration::from_secs(60));

        store.touch(&ChunkId::of(b"absent")); // no effect, no error
        assert_eq!(store.get(&id).unwrap(), b"a chunk");
    }

    #[test]
    fn ranges_are_read_without_loading_the_whole_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let data: Vec<u8> = (0..=255u8).cycle().take(10_000).collect();
        let id = store.put_bytes(&data).unwrap();
        assert_eq!(
            store.read_range(&id, 0, 100).unwrap().unwrap(),
            (10_000, data[..100].to_vec())
        );
        assert_eq!(
            store.read_range(&id, 9_900, 500).unwrap().unwrap().1,
            data[9_900..].to_vec()
        );
        // Past the end: empty piece, no error.
        assert_eq!(
            store.read_range(&id, 20_000, 10).unwrap().unwrap(),
            (10_000, vec![])
        );
        assert!(store
            .read_range(&ChunkId::of(b"absent"), 0, 10)
            .unwrap()
            .is_none());
    }

    #[test]
    fn total_bytes_counts_every_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        assert_eq!(store.total_bytes().unwrap(), 0);
        store.put_bytes(&[1u8; 100]).unwrap();
        store.put_bytes(&[2u8; 250]).unwrap();
        store.put_bytes(&[2u8; 250]).unwrap(); // duplicate
        assert_eq!(store.total_bytes().unwrap(), 350);
    }

    #[test]
    fn deleting_says_how_many_bytes_it_freed() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let a = store.put_bytes(&[1u8; 100]).unwrap();
        let b = store.put_bytes(&[2u8; 250]).unwrap();
        assert_eq!(store.delete_sized(&a).unwrap(), Some(100));
        assert_eq!(store.delete_sized(&a).unwrap(), None);
        assert_eq!(store.total_bytes().unwrap(), 250);
        assert_eq!(store.delete_sized(&b).unwrap(), Some(250));
        assert_eq!(store.total_bytes().unwrap(), 0);
    }

    #[test]
    fn data_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let id = FsChunkStore::open(dir.path())
            .unwrap()
            .put_bytes(b"persistent")
            .unwrap();
        let reopened = FsChunkStore::open(dir.path()).unwrap();
        assert_eq!(reopened.get(&id).unwrap(), b"persistent");
    }

    #[test]
    fn bit_rot_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let id = store.put_bytes(b"intact").unwrap();
        fs::write(store.path_of(&id), b"altered").unwrap();
        assert!(matches!(store.get(&id), Err(StorageError::Corrupted(_))));
    }

    #[test]
    fn no_temporary_files_are_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        store.put_bytes(b"a").unwrap();
        let _ = store.put(ChunkId::of(b"x"), b"y");
        assert_eq!(fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn directories_are_private_too() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("chunks");
        let store = FsChunkStore::open(&root).unwrap();
        let id = store.put_bytes(b"x").unwrap();
        let mut dirs = vec![root.clone(), root.join("tmp")];
        let mut p = store.path_of(&id);
        while p.pop() && p != root {
            dirs.push(p.clone());
        }
        assert!(dirs.len() >= 4);
        for d in dirs {
            let mode = fs::metadata(&d).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{} is open to others", d.display());
        }
    }

    #[cfg(unix)]
    #[test]
    fn chunk_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let id = store.put_bytes(b"private").unwrap();
        let mode = fs::metadata(store.path_of(&id))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }
}

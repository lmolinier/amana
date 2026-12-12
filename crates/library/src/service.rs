//! Application layer of Library: the use cases (add, read, list, remove...).
//!
//! `Library` orchestrates the domain (spaces, manifests, heads) through ports
//! (`ChunkStore`, `HeadStore`, `Clock`). It performs no I/O of its own.

use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    sync::{mpsc, Arc, Mutex},
};

use amana_crypto::{aead, Hash, Hasher, SymmetricKey};
use amana_identity::{MemberId, MemberIdentity};
use amana_shared_kernel::{canonical, Clock, LockExt, Timestamp};
use amana_storage::{ChunkId, ChunkStore, StorageError};
use fastcdc::v2020::{
    StreamCDC, AVERAGE_MAX, AVERAGE_MIN, MAXIMUM_MAX, MAXIMUM_MIN, MINIMUM_MAX, MINIMUM_MIN,
};

use crate::{
    manifest::{ChunkRef, Directory, FileRecord, Node},
    Epoch, Head, HeadBody, HeadStore, LibraryError, Space, SpaceId, SpacePath,
};

const KIND_DIRECTORY: &[u8] = b"amana/v1/directory";
const CHUNK_AAD: &[u8] = b"amana/v1/chunk";
/// Chunks written at the same time.
const PUT_THREADS: usize = 16;

/// Parameters for content-defined chunking (FastCDC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkingConfig {
    min: usize,
    avg: usize,
    max: usize,
}

impl ChunkingConfig {
    pub fn new(min: usize, avg: usize, max: usize) -> Result<Self, LibraryError> {
        let valid = (MINIMUM_MIN..=MINIMUM_MAX).contains(&min)
            && (AVERAGE_MIN..=AVERAGE_MAX).contains(&avg)
            && (MAXIMUM_MIN..=MAXIMUM_MAX).contains(&max)
            && min <= avg
            && avg <= max;
        if valid {
            Ok(Self { min, avg, max })
        } else {
            Err(LibraryError::InvalidChunking)
        }
    }
}

impl Default for ChunkingConfig {
    /// 256 KiB minimum, 1 MiB average, 4 MiB maximum.
    fn default() -> Self {
        Self {
            min: 256 * 1024,
            avg: 1024 * 1024,
            max: 4 * 1024 * 1024,
        }
    }
}

/// Summary of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInfo {
    pub size: u64,
    pub content_hash: Hash,
    pub chunk_count: usize,
    pub modified: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

/// Entry listed in a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryInfo {
    pub name: String,
    pub kind: EntryKind,
    /// Size, for a file.
    pub size: Option<u64>,
    pub modified: Option<Timestamp>,
    /// Hash of the content, for a file.
    pub content_hash: Option<Hash>,
}

/// A version of the space, as the history presents it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadInfo {
    /// Identifier of the version (to pass to `read_file_at`).
    pub version: Hash,
    pub seq: u64,
    pub timestamp: Timestamp,
    pub author: MemberId,
}

/// Application service of the library.
pub struct Library {
    chunks: Arc<dyn ChunkStore>,
    heads: Arc<dyn HeadStore>,
    clock: Arc<dyn Clock>,
    chunking: ChunkingConfig,
    /// Folders already opened, by identifier: a folder never changes under its identifier.
    opened: Mutex<(HashMap<ChunkId, Opened>, usize)>,
}

/// A folder opened for a space, with the key epoch it was sealed with: only a reader that holds
/// that key may be served from the cache.
type Opened = (SpaceId, Epoch, Arc<Directory>);

/// What the cache of opened folders may hold, in entries (a few MiB): a folder with thousands of
/// files (a flat folder of thumbnails) is otherwise opened again for every file read in it.
const OPENED_ENTRIES: usize = 40_000;

/// The chunks reachable from a set of versions, kept between calls: see
/// [`Library::extend_reachable`].
#[derive(Debug)]
pub struct ReachableIndex {
    versions: HashSet<Hash>,
    /// The chunks in the order they were found: what came after a given point is what is new.
    chunks: ChunkSet,
    epoch: u64,
}

/// A set of chunks that remembers the order they came in, for a few bytes each.
///
/// A `HashSet<ChunkId>` next to a `Vec<ChunkId>` keeps every 32-byte identifier twice, plus the
/// table's spare room: about 100 bytes a chunk, and a large space has millions. Here the
/// identifiers are kept once, in the `Vec`, and the table holds only positions in it (4 bytes
/// each). An identifier is a hash already, so a piece of it is the table's hash.
#[derive(Debug, Default)]
struct ChunkSet {
    order: Vec<ChunkId>,
    /// Position in `order` plus one; 0 is an empty slot. Its length is 0 or a power of two.
    table: Vec<u32>,
}

impl ChunkSet {
    fn slot(id: &ChunkId, mask: usize) -> usize {
        let bytes = id.hash().as_bytes();
        let mut head = [0u8; 8];
        head.copy_from_slice(&bytes[..8]);
        (u64::from_le_bytes(head) as usize) & mask
    }

    /// Adds `id`; false if it was there already.
    fn insert(&mut self, id: ChunkId) -> bool {
        // Kept under three quarters full, so a probe stays short.
        if (self.order.len() + 1) * 4 > self.table.len() * 3 {
            self.grow();
        }
        let mask = self.table.len() - 1;
        let mut at = Self::slot(&id, mask);
        loop {
            match self.table[at] {
                0 => break,
                n if self.order[n as usize - 1] == id => return false,
                _ => at = (at + 1) & mask,
            }
        }
        self.order.push(id);
        self.table[at] = u32::try_from(self.order.len()).expect("fewer than 2^32 chunks");
        true
    }

    fn grow(&mut self) {
        let size = (self.table.len() * 2).max(1024);
        let mask = size - 1;
        let mut table = vec![0u32; size];
        for (i, id) in self.order.iter().enumerate() {
            let mut at = Self::slot(id, mask);
            while table[at] != 0 {
                at = (at + 1) & mask;
            }
            table[at] = (i + 1) as u32;
        }
        self.table = table;
    }

    fn as_slice(&self) -> &[ChunkId] {
        &self.order
    }

    fn into_vec(self) -> Vec<ChunkId> {
        self.order
    }

    fn len(&self) -> usize {
        self.order.len()
    }

    fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn bytes(&self) -> usize {
        self.order.capacity() * std::mem::size_of::<ChunkId>()
            + self.table.capacity() * std::mem::size_of::<u32>()
    }
}

impl Default for ReachableIndex {
    fn default() -> Self {
        static EPOCHS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self {
            versions: HashSet::new(),
            chunks: ChunkSet::default(),
            epoch: EPOCHS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        }
    }
}

impl ReachableIndex {
    /// All the chunks, oldest finding first.
    pub fn chunks(&self) -> Vec<ChunkId> {
        self.chunks.as_slice().to_vec()
    }

    /// The chunks found after the first `offset`.
    pub fn chunks_from(&self, offset: usize) -> Vec<ChunkId> {
        self.chunks
            .as_slice()
            .get(offset..)
            .unwrap_or_default()
            .to_vec()
    }

    /// Takes out of `doomed` every chunk this index knows, without copying them.
    pub fn spare(&self, doomed: &mut HashSet<ChunkId>) {
        for id in self.chunks.as_slice() {
            if doomed.is_empty() {
                break;
            }
            doomed.remove(id);
        }
    }

    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// What the index holds in memory: the chunks it knows, and the bytes its tables take.
    pub fn memory(&self) -> (usize, usize) {
        let hash = std::mem::size_of::<Hash>();
        (
            self.chunks.len(),
            self.chunks.bytes() + self.versions.capacity() * hash,
        )
    }

    /// Changes whenever the index starts again from nothing (a version it knew was dropped, or a
    /// read failed): positions given before are then meaningless.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
}

impl Library {
    pub fn new(
        chunks: Arc<dyn ChunkStore>,
        heads: Arc<dyn HeadStore>,
        clock: Arc<dyn Clock>,
        chunking: ChunkingConfig,
    ) -> Self {
        Self {
            chunks,
            heads,
            clock,
            chunking,
            opened: Mutex::new((HashMap::new(), 0)),
        }
    }

    // ----- Writing -------------------------------------------------------------------

    /// Adds or replaces a file. Publishes a new version of the space.
    ///
    /// Blocks identical to those of the previous version of the same file are neither
    /// re-encrypted nor re-sent: a small change costs one or two chunks.
    pub fn add_file(
        &self,
        space: &Space,
        author: &MemberIdentity,
        path: &str,
        source: impl Read,
    ) -> Result<FileInfo, LibraryError> {
        let record = self.ingest_file(space, author, path, source)?;
        self.publish_file(space, author, path, record)
    }

    /// First half of [`Library::add_file`]: reads the source and stores its chunks, and returns
    /// the record of the file, not published yet. This is the slow part (it waits for the
    /// source), and it changes no head: the caller need not hold its write lock for it, only for
    /// [`Library::publish_file`]. The chunks stay unreferenced until then.
    pub fn ingest_file(
        &self,
        space: &Space,
        author: &MemberIdentity,
        path: &str,
        source: impl Read,
    ) -> Result<FileRecord, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        ensure_owner(space, author)?;

        // The previous version only tells which chunks need not be stored again.
        let previous = match self.latest_verified(space)? {
            Some(head) => match self.lookup(space, &head.body.root, parsed.components()) {
                Ok(Node::File(record)) => Some(record),
                _ => None,
            },
            None => None,
        };
        self.ingest(source, previous.as_ref())
    }

    /// Second half of [`Library::add_file`]: puts the record at `path` in a new version of the
    /// space, on top of the latest one (read here, so a version published since the ingestion is
    /// kept). The caller holds its write lock.
    pub fn publish_file(
        &self,
        space: &Space,
        author: &MemberIdentity,
        path: &str,
        record: FileRecord,
    ) -> Result<FileInfo, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        ensure_owner(space, author)?;

        let latest = self.latest_verified(space)?;
        let root = latest.as_ref().map(|h| h.body.root);
        let info = file_info(&record);
        let new_root = self.set_node(space, root, parsed.components(), Some(Node::File(record)))?;
        self.commit(space, author, latest.as_ref(), new_root)?;
        Ok(info)
    }

    /// Puts several records in **one** new version of the space: what [`Library::publish_file`]
    /// does for a file, for files that belong together (a sheet and its header), without a
    /// version for each. The caller holds its write lock.
    pub fn publish_files(
        &self,
        space: &Space,
        author: &MemberIdentity,
        records: Vec<(String, FileRecord)>,
    ) -> Result<Vec<FileInfo>, LibraryError> {
        ensure_owner(space, author)?;
        let latest = self.latest_verified(space)?;
        let mut root = latest.as_ref().map(|h| h.body.root);
        let mut infos = Vec::with_capacity(records.len());
        for (path, record) in records {
            let parsed = SpacePath::parse(&path)?;
            parsed.require_entry(&path)?;
            infos.push(file_info(&record));
            root =
                Some(self.set_node(space, root, parsed.components(), Some(Node::File(record)))?);
        }
        if let Some(root) = root.filter(|_| !infos.is_empty()) {
            self.commit(space, author, latest.as_ref(), root)?;
        }
        Ok(infos)
    }

    /// Removes a file or a folder (with its contents). The old version remains readable
    /// in the history. Chunks are not deleted (later garbage collection).
    pub fn remove(
        &self,
        space: &Space,
        author: &MemberIdentity,
        path: &str,
    ) -> Result<(), LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        ensure_owner(space, author)?;

        let latest = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        let new_root = self.set_node(space, Some(latest.body.root), parsed.components(), None)?;
        self.commit(space, author, Some(&latest), new_root)
    }

    /// Creates an empty folder (and the folders above it that do not exist yet). Publishes a
    /// new version of the space.
    pub fn make_dir(
        &self,
        space: &Space,
        author: &MemberIdentity,
        path: &str,
    ) -> Result<(), LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        ensure_owner(space, author)?;

        let latest = self.latest_verified(space)?;
        let root = latest.as_ref().map(|h| h.body.root);
        if let Some(root) = root {
            match self.lookup(space, &root, parsed.components()) {
                Ok(_) => return Err(LibraryError::AlreadyExists(path.to_string())),
                Err(LibraryError::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let empty = self.store_dir(space, &Directory::default())?;
        let new_root = self.set_node(space, root, parsed.components(), Some(Node::Dir(empty)))?;
        self.commit(space, author, latest.as_ref(), new_root)
    }

    /// Renames or moves a file or a folder (with its contents) in a single new version: the
    /// content is not touched, only the folders that name it are rewritten. Missing folders
    /// above `to` are created. Nothing is replaced: `to` must not exist.
    pub fn rename(
        &self,
        space: &Space,
        author: &MemberIdentity,
        from: &str,
        to: &str,
    ) -> Result<(), LibraryError> {
        let source = SpacePath::parse(from)?;
        source.require_entry(from)?;
        let target = SpacePath::parse(to)?;
        target.require_entry(to)?;
        ensure_owner(space, author)?;

        let latest = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(from.to_string()))?;
        let root = latest.body.root;
        let node = self.lookup(space, &root, source.components())?;
        if source == target {
            return Ok(());
        }
        if target.components().starts_with(source.components()) {
            return Err(LibraryError::MoveIntoItself(to.to_string()));
        }
        match self.lookup(space, &root, target.components()) {
            Ok(_) => return Err(LibraryError::AlreadyExists(to.to_string())),
            Err(LibraryError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        let with_target = self.set_node(space, Some(root), target.components(), Some(node))?;
        let new_root = self.set_node(space, Some(with_target), source.components(), None)?;
        self.commit(space, author, Some(&latest), new_root)
    }

    /// Re-encrypts all folders with the current key and publishes a new version.
    ///
    /// To be called after [`Space::revoke_reader`]. Folders contain the chunk keys: as long
    /// as they remain encrypted with the old epoch, a removed reader (or a new reader
    /// without the history) cannot make sense of them. Cost is proportional to the number of
    /// folders, not to the size of the data.
    pub fn reseal_tree(&self, space: &Space, author: &MemberIdentity) -> Result<(), LibraryError> {
        ensure_owner(space, author)?;
        let Some(latest) = self.latest_verified(space)? else {
            return Ok(());
        };
        let new_root = self.reseal_dir(space, &latest.body.root)?;
        self.commit(space, author, Some(&latest), new_root)
    }

    fn reseal_dir(&self, space: &Space, id: &ChunkId) -> Result<ChunkId, LibraryError> {
        let mut dir = self.load_dir(space, id)?;
        for node in dir.entries.values_mut() {
            if let Node::Dir(child) = node {
                *child = self.reseal_dir(space, child)?;
            }
        }
        self.store_dir(space, &dir)
    }

    // ----- Reading --------------------------------------------------------------------

    /// Writes the content of a file (latest version) to `out`.
    pub fn read_file(
        &self,
        space: &Space,
        path: &str,
        out: &mut dyn Write,
    ) -> Result<FileInfo, LibraryError> {
        let head = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        self.read_at_root(space, &head.body.root, path, out)
    }

    /// Writes `len` bytes of a file (latest version) from `offset` (fewer at the end of the
    /// file). Only the chunks that overlap the range are read; each one is checked on its own
    /// (it must decrypt and match its hash), but not the file as a whole: a program that needs
    /// the end of a large file (the index of a video) does not read all of it.
    pub fn read_range(
        &self,
        space: &Space,
        path: &str,
        offset: u64,
        len: u64,
        out: &mut dyn Write,
    ) -> Result<FileInfo, LibraryError> {
        let head = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        let record = match self.lookup(space, &head.body.root, parsed.components())? {
            Node::File(r) => r,
            Node::Dir(_) => return Err(LibraryError::NotAFile(path.to_string())),
        };
        let end = offset.saturating_add(len).min(record.size);
        let mut at: u64 = 0;
        for chunk in &record.chunks {
            let next = at + u64::from(chunk.plain_len);
            if next > offset && at < end {
                let sealed = self.chunks.get(&chunk.id)?;
                let plain = open_chunk(chunk, &sealed)?;
                let from = offset.saturating_sub(at) as usize;
                let to = (end.min(next) - at) as usize;
                out.write_all(&plain[from..to])?;
            }
            at = next;
            if at >= end {
                break;
            }
        }
        Ok(file_info(&record))
    }

    /// Writes the content of a file as it was at a given version.
    pub fn read_file_at(
        &self,
        space: &Space,
        version: &Hash,
        path: &str,
        out: &mut dyn Write,
    ) -> Result<FileInfo, LibraryError> {
        let head = self
            .heads
            .get(&space.id(), version)?
            .ok_or_else(|| LibraryError::NotFound("version".into()))?;
        self.verify_head(space, &head)?;
        self.read_at_root(space, &head.body.root, path, out)
    }

    /// Lists a folder (`""` for the root). A still-empty space is an empty folder.
    pub fn list(&self, space: &Space, path: &str) -> Result<Vec<EntryInfo>, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        let Some(head) = self.latest_verified(space)? else {
            return if parsed.is_root() {
                Ok(Vec::new())
            } else {
                Err(LibraryError::NotFound(path.to_string()))
            };
        };
        let dir = if parsed.is_root() {
            self.shared_dir(space, &head.body.root)?
        } else {
            match self.lookup(space, &head.body.root, parsed.components())? {
                Node::Dir(id) => self.shared_dir(space, &id)?,
                Node::File(_) => return Err(LibraryError::NotADirectory(path.to_string())),
            }
        };
        Ok(dir
            .entries
            .iter()
            .map(|(name, node)| match node {
                Node::File(r) => EntryInfo {
                    name: name.clone(),
                    kind: EntryKind::File,
                    size: Some(r.size),
                    modified: Some(r.modified),
                    content_hash: Some(r.content_hash),
                },
                Node::Dir(_) => EntryInfo {
                    name: name.clone(),
                    kind: EntryKind::Directory,
                    size: None,
                    modified: None,
                    content_hash: None,
                },
            })
            .collect())
    }

    /// Information about a file, without reading it.
    pub fn stat(&self, space: &Space, path: &str) -> Result<FileInfo, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        let head = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        match self.lookup(space, &head.body.root, parsed.components())? {
            Node::File(record) => Ok(file_info(&record)),
            Node::Dir(_) => Err(LibraryError::NotAFile(path.to_string())),
        }
    }

    /// The record of a file (latest version): size, content hash and, for each chunk, its address
    /// and **key**. This is a read capability for that one file: whoever holds it can fetch the
    /// encrypted chunks from anywhere and decrypt them with [`open_chunk`], without any space key.
    pub fn file_record(&self, space: &Space, path: &str) -> Result<FileRecord, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        let head = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        match self.lookup(space, &head.body.root, parsed.components())? {
            Node::File(record) => Ok(record),
            Node::Dir(_) => Err(LibraryError::NotAFile(path.to_string())),
        }
    }

    /// Chunks of a file (latest version), in order. Used to prefetch them in parallel.
    pub fn file_chunks(&self, space: &Space, path: &str) -> Result<Vec<ChunkId>, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        let head = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        match self.lookup(space, &head.body.root, parsed.components())? {
            Node::File(record) => Ok(record.chunks.iter().map(|c| c.id).collect()),
            Node::Dir(_) => Err(LibraryError::NotAFile(path.to_string())),
        }
    }

    /// All objects (folders and data chunks) reachable from the latest version, or from
    /// **all** versions (`all_versions`), without duplicates.
    ///
    /// This is what gets replicated to a host or downloaded to keep a local copy. Versions
    /// whose folders are encrypted with a key epoch we do not hold are counted by their root
    /// folder alone.
    pub fn reachable_chunks(
        &self,
        space: &Space,
        all_versions: bool,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        self.reachable_inner(space, all_versions, false)
    }

    /// Like [`Library::reachable_chunks`], but a folder missing from storage is treated as a
    /// leaf instead of an error. For a space read on demand, whose local cache is incomplete
    /// by nature.
    pub fn reachable_chunks_lenient(
        &self,
        space: &Space,
        all_versions: bool,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        self.reachable_inner(space, all_versions, true)
    }

    fn reachable_inner(
        &self,
        space: &Space,
        all_versions: bool,
        lenient: bool,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        let heads: Vec<Head> = if all_versions {
            self.heads.history(&space.id())?
        } else {
            self.latest_verified(space)?.into_iter().collect()
        };
        self.reachable_chunks_of(space, &heads, lenient)
    }

    /// Chunks reachable from those versions only (for example those the retention policy
    /// keeps). See [`Library::reachable_chunks_lenient`] for `lenient`.
    pub fn reachable_chunks_of(
        &self,
        space: &Space,
        heads: &[Head],
        lenient: bool,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        let mut found = ChunkSet::default();
        for head in heads {
            self.check_head(space, head)?;
            self.collect_reachable(space, &head.body.root, lenient, &mut found)?;
        }
        Ok(found.into_vec())
    }

    /// Takes out of `doomed` every chunk that `space` still reaches (all its versions, or the
    /// latest). Nothing is listed: a folder is read once and each chunk it names is struck off
    /// at once, so a large space costs its folders, not its millions of chunk identifiers. For
    /// the deletion of a space, which must keep what the others use.
    pub fn spare_reachable(
        &self,
        space: &Space,
        all_versions: bool,
        lenient: bool,
        doomed: &mut HashSet<ChunkId>,
    ) -> Result<(), LibraryError> {
        let heads: Vec<Head> = if all_versions {
            self.heads.history(&space.id())?
        } else {
            self.latest_verified(space)?.into_iter().collect()
        };
        let mut visited: HashSet<ChunkId> = HashSet::new();
        for head in &heads {
            if doomed.is_empty() {
                break;
            }
            self.check_head(space, head)?;
            self.spare_from(space, &head.body.root, lenient, &mut visited, doomed)?;
        }
        Ok(())
    }

    fn spare_from(
        &self,
        space: &Space,
        dir_id: &ChunkId,
        lenient: bool,
        visited: &mut HashSet<ChunkId>,
        doomed: &mut HashSet<ChunkId>,
    ) -> Result<(), LibraryError> {
        if !visited.insert(*dir_id) {
            return Ok(());
        }
        doomed.remove(dir_id);
        let dir = match self.load_dir(space, dir_id) {
            Ok(dir) => dir,
            Err(LibraryError::MissingKey(_)) => return Ok(()),
            Err(LibraryError::Storage(StorageError::NotFound(_))) if lenient => return Ok(()),
            Err(e) => return Err(e),
        };
        for node in dir.entries.values() {
            match node {
                Node::Dir(child) => self.spare_from(space, child, lenient, visited, doomed)?,
                Node::File(record) => {
                    for chunk in &record.chunks {
                        doomed.remove(&chunk.id);
                    }
                }
            }
        }
        Ok(())
    }

    fn collect_reachable(
        &self,
        space: &Space,
        dir_id: &ChunkId,
        lenient: bool,
        found: &mut ChunkSet,
    ) -> Result<(), LibraryError> {
        if !found.insert(*dir_id) {
            return Ok(());
        }
        let dir = match self.load_dir(space, dir_id) {
            Ok(dir) => dir,
            Err(LibraryError::MissingKey(_)) => return Ok(()),
            Err(LibraryError::Storage(StorageError::NotFound(_))) if lenient => return Ok(()),
            Err(e) => return Err(e),
        };
        for node in dir.entries.values() {
            match node {
                Node::Dir(child) => self.collect_reachable(space, child, lenient, found)?,
                Node::File(record) => {
                    for chunk in &record.chunks {
                        found.insert(chunk.id);
                    }
                }
            }
        }
        Ok(())
    }

    /// Brings `index` up to date with `heads`: only the versions it has not seen are read, so
    /// asking again after one more version costs that version, not the whole history.
    ///
    /// An index that has seen a version no longer in `heads` (retention pruned it) is rebuilt,
    /// since a set cannot give chunks back. Strict: a missing chunk is an error, and leaves the
    /// index empty rather than half-filled.
    pub fn extend_reachable(
        &self,
        space: &Space,
        heads: &[Head],
        index: &mut ReachableIndex,
    ) -> Result<(), LibraryError> {
        // A version's hash is an encoding and a digest: worked out once for each, not twice.
        let hashes: Vec<Hash> = heads.iter().map(Head::hash).collect();
        let kept: HashSet<&Hash> = hashes.iter().collect();
        if !index.versions.iter().all(|known| kept.contains(known)) {
            *index = ReachableIndex::default();
        }
        for (head, hash) in heads.iter().zip(hashes) {
            if index.versions.contains(&hash) {
                continue;
            }
            let step = self.check_head(space, head).and_then(|()| {
                self.collect_reachable(space, &head.body.root, false, &mut index.chunks)
            });
            if let Err(e) = step {
                *index = ReachableIndex::default();
                return Err(e);
            }
            index.versions.insert(hash);
        }
        Ok(())
    }

    /// Number of the newest version, `None` if the space has none.
    pub fn latest_seq(&self, space: &Space) -> Result<Option<u64>, LibraryError> {
        Ok(self.latest_verified(space)?.map(|head| head.body.seq))
    }

    /// Version history, from oldest to newest.
    pub fn history(&self, space: &Space) -> Result<Vec<HeadInfo>, LibraryError> {
        let mut out = Vec::new();
        for head in self.heads.history(&space.id())? {
            self.check_head(space, &head)?;
            out.push(HeadInfo {
                version: head.hash(),
                seq: head.body.seq,
                timestamp: head.body.timestamp,
                author: head.body.author,
            });
        }
        Ok(out)
    }

    // ----- Details: files ----------------------------------------------------------

    fn ingest(
        &self,
        source: impl Read,
        previous: Option<&FileRecord>,
    ) -> Result<FileRecord, LibraryError> {
        // Chunks are written by several threads while the next ones are cut, hashed and sealed:
        // a store makes each chunk durable before acknowledging it (a sync), which costs a
        // network round trip or more on a network disk, and written one by one that was the whole
        // time of an upload. The file is not acknowledged before every chunk is stored, so
        // durability is unchanged.
        let (jobs, queue) = mpsc::sync_channel::<(ChunkId, Vec<u8>)>(PUT_THREADS);
        let queue = Mutex::new(queue);
        let failure: Mutex<Option<StorageError>> = Mutex::new(None);
        let produced = std::thread::scope(|scope| {
            for _ in 0..PUT_THREADS {
                scope.spawn(|| loop {
                    let job = queue.locked().recv();
                    let Ok((id, bytes)) = job else { break };
                    if failure.locked().is_some() {
                        continue; // drain: the file is lost already
                    }
                    if let Err(e) = self.chunks.put(id, &bytes) {
                        failure.locked().get_or_insert(e);
                    }
                });
            }
            let produced = self.cut_and_seal(source, previous, &jobs, &failure);
            drop(jobs); // the workers finish what is queued, then stop
            produced
        });
        let record = produced?;
        if let Some(e) = failure.into_inner().unwrap_or_else(|p| p.into_inner()) {
            return Err(e.into());
        }
        Ok(record)
    }

    /// Cuts the source into chunks, seals them, and hands the new ones to the writers.
    fn cut_and_seal(
        &self,
        source: impl Read,
        previous: Option<&FileRecord>,
        jobs: &mpsc::SyncSender<(ChunkId, Vec<u8>)>,
        failure: &Mutex<Option<StorageError>>,
    ) -> Result<FileRecord, LibraryError> {
        let mut known: HashMap<Hash, ChunkRef> = previous
            .map(|r| r.chunks.iter().map(|c| (c.plain_hash, c.clone())).collect())
            .unwrap_or_default();
        let mut chunks = Vec::new();
        let mut total: u64 = 0;
        let mut hasher = Hasher::new();

        let cdc = StreamCDC::new(
            source,
            self.chunking.min,
            self.chunking.avg,
            self.chunking.max,
        );
        for item in cdc {
            if failure.locked().is_some() {
                break; // reported by the caller
            }
            let data = item
                .map_err(|e| match e {
                    fastcdc::v2020::Error::IoError(io) => LibraryError::Io(io),
                    other => LibraryError::Corrupted(other.to_string()),
                })?
                .data;
            hasher.update(&data);
            total += data.len() as u64;
            let plain_hash = Hash::of(&data);

            if let Some(existing) = known.get(&plain_hash) {
                if self.chunks.has(&existing.id)? {
                    chunks.push(existing.clone());
                    continue;
                }
            }
            let key = SymmetricKey::generate();
            let sealed = aead::seal(&key, &data, CHUNK_AAD);
            let id = ChunkId::of(&sealed);
            let chunk = ChunkRef {
                id,
                key,
                plain_len: u32::try_from(data.len()).map_err(|_| LibraryError::InvalidChunking)?,
                plain_hash,
            };
            jobs.send((id, sealed))
                .map_err(|_| LibraryError::Corrupted("the chunk writers stopped".into()))?;
            known.insert(plain_hash, chunk.clone());
            chunks.push(chunk);
        }
        Ok(FileRecord {
            size: total,
            modified: self.clock.now(),
            content_hash: hasher.finalize(),
            chunks,
        })
    }

    fn read_at_root(
        &self,
        space: &Space,
        root: &ChunkId,
        path: &str,
        out: &mut dyn Write,
    ) -> Result<FileInfo, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        let record = match self.lookup(space, root, parsed.components())? {
            Node::File(r) => r,
            Node::Dir(_) => return Err(LibraryError::NotAFile(path.to_string())),
        };

        let mut hasher = Hasher::new();
        let mut written: u64 = 0;
        for chunk in &record.chunks {
            let sealed = self.chunks.get(&chunk.id)?;
            let plain = open_chunk(chunk, &sealed)?;
            hasher.update(&plain);
            out.write_all(&plain)?;
            written += plain.len() as u64;
        }
        if written != record.size || hasher.finalize() != record.content_hash {
            return Err(LibraryError::Corrupted(format!("file {path}")));
        }
        Ok(file_info(&record))
    }

    // ----- Details: folder tree -------------------------------------------------

    /// Finds a node starting from a root folder.
    fn lookup(
        &self,
        space: &Space,
        root: &ChunkId,
        components: &[String],
    ) -> Result<Node, LibraryError> {
        let mut dir_id = *root;
        let mut walked = String::new();
        for (i, name) in components.iter().enumerate() {
            let dir = self.shared_dir(space, &dir_id)?;
            if !walked.is_empty() {
                walked.push('/');
            }
            walked.push_str(name);
            let node = dir
                .entries
                .get(name)
                .cloned()
                .ok_or_else(|| LibraryError::NotFound(walked.clone()))?;
            if i + 1 == components.len() {
                return Ok(node);
            }
            match node {
                Node::Dir(id) => dir_id = id,
                Node::File(_) => return Err(LibraryError::NotADirectory(walked)),
            }
        }
        Ok(Node::Dir(dir_id))
    }

    /// Copy-on-write: replaces (`Some`) or removes (`None`) the node at the end of the path,
    /// rewrites the folders traversed, and returns the new identifier of the starting folder.
    fn set_node(
        &self,
        space: &Space,
        dir_id: Option<ChunkId>,
        components: &[String],
        node: Option<Node>,
    ) -> Result<ChunkId, LibraryError> {
        // The folders of the path are sealed first and stored together afterwards: each store is
        // durable before it returns, and one after the other they cost a round trip each on a
        // network disk (several per file). Nothing refers to them before this returns.
        let mut sealed = Vec::new();
        let id = self.set_node_into(space, dir_id, components, node, &mut sealed)?;
        self.put_all(sealed)?;
        Ok(id)
    }

    fn put_all(&self, items: Vec<(ChunkId, Vec<u8>)>) -> Result<(), LibraryError> {
        if let [(id, bytes)] = items.as_slice() {
            self.chunks.put(*id, bytes)?;
            return Ok(());
        }
        std::thread::scope(|scope| {
            let handles: Vec<_> = items
                .iter()
                .map(|(id, bytes)| scope.spawn(|| self.chunks.put(*id, bytes)))
                .collect();
            let mut result = Ok(());
            for handle in handles {
                match handle.join() {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) if result.is_ok() => result = Err(e.into()),
                    Ok(Err(_)) => {}
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
            result
        })
    }

    fn set_node_into(
        &self,
        space: &Space,
        dir_id: Option<ChunkId>,
        components: &[String],
        node: Option<Node>,
        sealed: &mut Vec<(ChunkId, Vec<u8>)>,
    ) -> Result<ChunkId, LibraryError> {
        let mut dir = match dir_id {
            Some(id) => self.load_dir(space, &id)?,
            None => Directory::default(),
        };
        let (name, rest) = components
            .split_first()
            .expect("set_node receives at least one component");

        if rest.is_empty() {
            match node {
                Some(new_node) => {
                    if matches!(dir.entries.get(name), Some(Node::Dir(_))) {
                        return Err(LibraryError::IsADirectory(name.clone()));
                    }
                    dir.entries.insert(name.clone(), new_node);
                }
                None => {
                    if dir.entries.remove(name).is_none() {
                        return Err(LibraryError::NotFound(name.clone()));
                    }
                }
            }
        } else {
            let child = match dir.entries.get(name) {
                Some(Node::Dir(id)) => Some(*id),
                Some(Node::File(_)) => return Err(LibraryError::NotADirectory(name.clone())),
                None if node.is_none() => return Err(LibraryError::NotFound(name.clone())),
                None => None,
            };
            let new_child = self.set_node_into(space, child, rest, node, sealed)?;
            dir.entries.insert(name.clone(), Node::Dir(new_child));
        }
        let plain = canonical::encode(&dir)?;
        let bytes = space.seal_object(KIND_DIRECTORY, &plain);
        let id = ChunkId::of(&bytes);
        sealed.push((id, bytes));
        Ok(id)
    }

    /// A folder for reading: opened once, then kept (see [`OPENED_ENTRIES`]).
    fn shared_dir(&self, space: &Space, id: &ChunkId) -> Result<Arc<Directory>, LibraryError> {
        if let Some((of, epoch, dir)) = self
            .opened
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .get(id)
        {
            if *of == space.id() && space.key(*epoch).is_ok() {
                // Kept in memory, but used: the chunk must not look unused to the cache.
                self.chunks.touch(id);
                return Ok(dir.clone());
            }
        }
        let bytes = self.chunks.get(id)?;
        let epoch = bytes
            .get(..4)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map(Epoch::from_be_bytes);
        let plain = space.open_object(KIND_DIRECTORY, &bytes)?;
        let dir = Arc::new(canonical::decode::<Directory>(&plain)?);
        let size = dir.entries.len() + 1;
        if let (Some(epoch), true) = (epoch, size <= OPENED_ENTRIES) {
            let mut opened = self.opened.lock().unwrap_or_else(|e| e.into_inner());
            if opened.1 + size > OPENED_ENTRIES {
                opened.0.clear();
                opened.1 = 0;
            }
            if opened
                .0
                .insert(*id, (space.id(), epoch, dir.clone()))
                .is_none()
            {
                opened.1 += size;
            }
        }
        Ok(dir)
    }

    fn load_dir(&self, space: &Space, id: &ChunkId) -> Result<Directory, LibraryError> {
        let bytes = self.chunks.get(id)?;
        let plain = space.open_object(KIND_DIRECTORY, &bytes)?;
        Ok(canonical::decode(&plain)?)
    }

    fn store_dir(&self, space: &Space, dir: &Directory) -> Result<ChunkId, LibraryError> {
        let plain = canonical::encode(dir)?;
        let sealed = space.seal_object(KIND_DIRECTORY, &plain);
        let id = ChunkId::of(&sealed);
        self.chunks.put(id, &sealed)?;
        Ok(id)
    }

    // ----- Details: heads -------------------------------------------------------------

    fn verify_head(&self, space: &Space, head: &Head) -> Result<(), LibraryError> {
        self.check_head(space, head)?;
        head.verify()?;
        Ok(())
    }

    /// The version belongs to this space and was written by its owner. The signature is not
    /// checked again: a head store only holds versions whose signature it checked when it took
    /// them in (and, for a disk, when it read them back), and checking tens of thousands of
    /// them at each walk of a history costs seconds.
    fn check_head(&self, space: &Space, head: &Head) -> Result<(), LibraryError> {
        if head.body.space != space.id() {
            return Err(LibraryError::WrongSpace);
        }
        if head.body.author != space.owner() {
            return Err(LibraryError::InvalidHead);
        }
        Ok(())
    }

    fn latest_verified(&self, space: &Space) -> Result<Option<Head>, LibraryError> {
        match self.heads.latest(&space.id())? {
            Some(head) => {
                self.verify_head(space, &head)?;
                Ok(Some(head))
            }
            None => Ok(None),
        }
    }

    fn commit(
        &self,
        space: &Space,
        author: &MemberIdentity,
        previous: Option<&Head>,
        root: ChunkId,
    ) -> Result<(), LibraryError> {
        let body = HeadBody {
            space: space.id(),
            epoch: space.current_epoch(),
            seq: previous.map_or(0, |h| h.body.seq + 1),
            prev: previous.map(Head::hash),
            root,
            author: author.id(),
            timestamp: self.clock.now(),
        };
        let head = Head::sign(author, body)?;
        self.heads.append(&head)?;
        Ok(())
    }
}

fn ensure_owner(space: &Space, author: &MemberIdentity) -> Result<(), LibraryError> {
    if space.is_owned_by(&author.id()) {
        Ok(())
    } else {
        Err(LibraryError::NotOwner)
    }
}

fn file_info(record: &FileRecord) -> FileInfo {
    FileInfo {
        size: record.size,
        content_hash: record.content_hash,
        chunk_count: record.chunks.len(),
        modified: record.modified,
    }
}

/// Decrypts one chunk of a file and checks it against the record (length and plaintext hash).
///
/// This is all a reader needs once it has a [`FileRecord`] and the encrypted bytes: a thin client
/// can fetch `sealed` from any peer, since the address is the hash of those bytes.
pub fn open_chunk(chunk: &ChunkRef, sealed: &[u8]) -> Result<Vec<u8>, LibraryError> {
    if !chunk.id.matches(sealed) {
        return Err(LibraryError::Corrupted(format!("chunk {}", chunk.id)));
    }
    let plain = aead::open(&chunk.key, sealed, CHUNK_AAD)?;
    if plain.len() != chunk.plain_len as usize || Hash::of(&plain) != chunk.plain_hash {
        return Err(LibraryError::Corrupted(format!("chunk {}", chunk.id)));
    }
    Ok(plain)
}

#[cfg(test)]
mod chunk_set_tests {
    use super::*;

    #[test]
    fn a_chunk_is_added_once_and_the_order_is_kept() {
        let mut set = ChunkSet::default();
        let ids: Vec<ChunkId> = (0u32..5000)
            .map(|i| ChunkId::of(&i.to_le_bytes()))
            .collect();
        for id in &ids {
            assert!(set.insert(*id));
        }
        for id in &ids {
            assert!(!set.insert(*id), "second insertion must be refused");
        }
        assert_eq!(set.len(), 5000);
        assert_eq!(set.as_slice(), ids.as_slice());
        // Few bytes each: the table is 4 bytes a slot, kept under three quarters full.
        assert!(set.bytes() < 5000 * 64, "{} bytes", set.bytes());
    }

    #[test]
    fn an_empty_set_has_no_chunk() {
        let set = ChunkSet::default();
        assert!(set.is_empty());
        assert!(set.into_vec().is_empty());
    }
}

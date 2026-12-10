//! Hosting: storing, for other members, chunks and versions that we cannot read.
//!
//! ```text
//! hosted/<member in hex>/chunks/…   encrypted chunks entrusted by this member
//! hosted/<member in hex>/heads/…    signed versions of their spaces
//! ```
//!
//! Each member has their own directory and their own quota: nobody can fill the disk
//! at the expense of others, and a removed member is deleted in one go.

use amana_shared_kernel::{LockExt, RwLockExt};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
};

use amana_library::{Head, HeadStore, HeadStoreError, SpaceId};
use amana_net::{BackendError, PutProgress};
use amana_storage::{ChunkId, ChunkStore, StorageError};
use amana_store_fs::FsChunkStore;

use amana_store_fs::private::create_private_dir;

use crate::{fs_heads::FsHeadStore, quota::StoragePool};

/// Default hosting quota per member: 50 GiB.
pub const DEFAULT_HOSTING_QUOTA: u64 = 50 * 1024 * 1024 * 1024;

/// In-progress chunk uploads, at most, per member.
const MAX_PARTIALS: usize = 32;
/// An upload abandoned for longer than this is deleted.
const PARTIAL_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// A chunk being received: its size, how much of it is on disk, and whether a piece is being
/// written (a second piece for the same chunk meanwhile is told where the upload stands).
struct Upload {
    total: u64,
    have: u64,
    writing: bool,
}

pub(crate) struct Hosted {
    pub chunks: FsChunkStore,
    pub heads: FsHeadStore,
    /// In-progress uploads: `<id>.<total size>.part`, the next byte being the file size.
    partial_dir: PathBuf,
    /// Bytes used by the chunks hosted. Held only to read or change the figure, never during disk
    /// work: on a network disk the uploads of one member would otherwise queue behind each
    /// other's file operations.
    used: Mutex<u64>,
    /// The uploads in progress. The quota check and the reservation of a new upload are made
    /// under this lock, together, so that two uploads cannot both find room for what only one
    /// fits; the writing itself is not.
    uploads: Mutex<HashMap<ChunkId, Upload>>,
    /// Sum of the bytes used by every hosted member of this node (shared counter).
    total: Arc<AtomicU64>,
}

impl Hosted {
    fn open(dir: PathBuf, total: Arc<AtomicU64>) -> Result<Self, BackendError> {
        let internal = |e: &dyn std::fmt::Display| BackendError::Internal(e.to_string());
        create_private_dir(&dir).map_err(|e| internal(&e))?;
        let chunks = FsChunkStore::open(dir.join("chunks")).map_err(|e| internal(&e))?;
        let heads = FsHeadStore::open(dir.join("heads")).map_err(|e| internal(&e))?;
        let used = chunks.total_bytes().map_err(|e| internal(&e))?;
        let partial_dir = dir.join("partial");
        create_private_dir(&partial_dir).map_err(|e| internal(&e))?;
        remove_stale_partials(&partial_dir);
        let uploads = partials_on_disk(&partial_dir);
        total.fetch_add(used, Ordering::SeqCst);
        Ok(Self {
            chunks,
            heads,
            partial_dir,
            used: Mutex::new(used),
            uploads: Mutex::new(uploads),
            total,
        })
    }

    /// Sets the bytes used (under the member's lock) and keeps the shared counter in step.
    fn set_used(&self, guard: &mut u64, new: u64) {
        let old = std::mem::replace(guard, new);
        if new >= old {
            self.total.fetch_add(new - old, Ordering::SeqCst);
        } else {
            self.total.fetch_sub(old - new, Ordering::SeqCst);
        }
    }

    fn partial_path(&self, id: &ChunkId, total: u64) -> PathBuf {
        self.partial_dir.join(format!("{id}.{total}.part"))
    }

    /// Takes freed bytes off the figure of used ones.
    fn release(&self, freed: u64) {
        let mut used = self.used.locked();
        let new = used.saturating_sub(freed);
        self.set_used(&mut used, new);
    }

    /// Deletes a tampered chunk (the owner will send it again at their next audit).
    pub(crate) fn drop_corrupt(&self, id: &ChunkId) -> Result<(), BackendError> {
        let freed = self.chunks.delete_sized(id).unwrap_or(None).unwrap_or(0);
        self.chunks.flush();
        self.release(freed);
        Ok(())
    }

    /// Sorted page of hosted chunks, after `after` (exclusive).
    pub(crate) fn list(
        &self,
        after: Option<&ChunkId>,
        limit: usize,
    ) -> Result<(Vec<ChunkId>, bool), BackendError> {
        self.chunks
            .ids_after(after, limit)
            .map_err(|e| BackendError::Internal(e.to_string()))
    }

    /// Deletes these chunks. Returns how many existed.
    pub(crate) fn drop_chunks(&self, ids: &[ChunkId]) -> Result<usize, BackendError> {
        let (mut dropped, mut freed) = (0, 0);
        for id in ids {
            if let Ok(Some(bytes)) = self.chunks.delete_sized(id) {
                dropped += 1;
                freed += bytes;
            }
        }
        self.chunks.flush();
        self.release(freed);
        Ok(dropped)
    }

    /// Presence proof of a hosted chunk (see `amana_net::challenge_proof`).
    ///
    /// The chunk is re-read in full and its hash checked: a chunk tampered with on disk is
    /// deleted (the quota is recomputed) and declared absent, so that the owner sends it again.
    pub(crate) fn prove(
        &self,
        id: &ChunkId,
        nonce: &[u8; 32],
        offset: u64,
        len: u32,
    ) -> Result<Option<amana_crypto::Hash>, BackendError> {
        let internal = |e: &dyn std::fmt::Display| BackendError::Internal(e.to_string());
        // A chunk is read whole (up to 32 MiB): only a few at a time, the others wait their turn,
        // so that a burst of challenges cannot fill the memory.
        let _turn = PROOFS.enter();
        let bytes = match self.chunks.get(id) {
            Ok(bytes) => bytes,
            Err(StorageError::NotFound(_)) => return Ok(None),
            Err(StorageError::Corrupted(_)) => {
                self.drop_corrupt(id)?;
                return Ok(None);
            }
            Err(e) => return Err(internal(&e)),
        };
        let end = offset
            .checked_add(len as u64)
            .filter(|end| *end <= bytes.len() as u64)
            .ok_or_else(|| BackendError::Invalid("window outside the chunk".into()))?;
        Ok(Some(amana_net::challenge_proof(
            nonce,
            id,
            offset,
            &bytes[offset as usize..end as usize],
        )))
    }

    pub(crate) fn used(&self) -> u64 {
        *self.used.locked()
    }
}

/// How many presence proofs are computed at once, for the whole node.
const MAX_CONCURRENT_PROOFS: usize = 4;

/// Waiting room for the proofs in progress.
struct ProofGate {
    running: Mutex<usize>,
    freed: std::sync::Condvar,
}

/// A proof in progress: gives its place back when dropped.
struct ProofTurn<'a>(&'a ProofGate);

impl ProofGate {
    fn enter(&self) -> ProofTurn<'_> {
        let mut running = self.running.locked();
        while *running >= MAX_CONCURRENT_PROOFS {
            running = self
                .freed
                .wait(running)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *running += 1;
        ProofTurn(self)
    }
}

impl Drop for ProofTurn<'_> {
    fn drop(&mut self) {
        *self.0.running.locked() -= 1;
        self.0.freed.notify_one();
    }
}

static PROOFS: ProofGate = ProofGate {
    running: Mutex::new(0),
    freed: std::sync::Condvar::new(),
};

/// What this node accepts to host, beyond the default per-member quota.
#[derive(Clone, Debug, Default)]
pub(crate) struct HostingLimits {
    /// Quota of specific members, in bytes (hexadecimal member identifier).
    pub members: std::collections::BTreeMap<String, u64>,
    /// Most this node hosts for everybody together.
    pub total: Option<u64>,
}

pub(crate) struct HostingRegistry {
    root: PathBuf,
    quota: AtomicU64,
    limits: RwLock<HostingLimits>,
    /// Bytes hosted for all members; registered in the storage pool.
    total: Arc<AtomicU64>,
    pool: RwLock<Arc<StoragePool>>,
    /// Uploads refused because a limit was reached (since the daemon started).
    refused: AtomicU64,
    owners: Mutex<HashMap<String, Arc<Hosted>>>,
}

/// The uploads left on disk (`<id>.<total size>.part`), with how much of each there is.
fn partials_on_disk(dir: &std::path::Path) -> HashMap<ChunkId, Upload> {
    let Ok(entries) = fs::read_dir(dir) else {
        return HashMap::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let (id, total) = name.strip_suffix(".part")?.split_once('.')?;
            Some((
                id.parse::<ChunkId>().ok()?,
                Upload {
                    total: total.parse().ok()?,
                    have: entry.metadata().ok()?.len(),
                    writing: false,
                },
            ))
        })
        .collect()
}

/// Deletes uploads abandoned for a long time (the peer never came back).
fn remove_stale_partials(dir: &std::path::Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > PARTIAL_MAX_AGE);
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn is_member_dir_name(name: &str) -> bool {
    name.len() == 64 && name.chars().all(|c| c.is_ascii_hexdigit())
}

impl HostingRegistry {
    pub(crate) fn open(root: PathBuf, quota: u64) -> std::io::Result<Self> {
        create_private_dir(&root)?;
        let total = Arc::new(AtomicU64::new(0));
        let pool = StoragePool::new(root.clone());
        pool.register(&total);
        Ok(Self {
            root,
            quota: AtomicU64::new(quota),
            limits: RwLock::new(HostingLimits::default()),
            total,
            pool: RwLock::new(pool),
            refused: AtomicU64::new(0),
            owners: Mutex::new(HashMap::new()),
        })
    }

    /// Default quota offered to each member.
    pub(crate) fn quota(&self) -> u64 {
        self.quota.load(Ordering::SeqCst)
    }

    /// Quota offered to this member: their own if one was set, the default otherwise.
    pub(crate) fn quota_for(&self, owner: &str) -> u64 {
        self.limits
            .reading()
            .members
            .get(owner)
            .copied()
            .unwrap_or_else(|| self.quota())
    }

    pub(crate) fn set_limits(&self, limits: HostingLimits) {
        *self.limits.writing() = limits;
    }

    pub(crate) fn account_cap(&self) -> Option<u64> {
        self.limits.reading().total
    }

    /// Bytes hosted for all members.
    pub(crate) fn total_used(&self) -> u64 {
        self.total.load(Ordering::SeqCst)
    }

    pub(crate) fn pool(&self) -> Arc<StoragePool> {
        self.pool.reading().clone()
    }

    /// Joins a pool shared with other nodes (several accounts in one daemon).
    pub(crate) fn join_pool(&self, pool: Arc<StoragePool>) {
        pool.register(&self.total);
        *self.pool.writing() = pool;
    }

    pub(crate) fn refused(&self) -> u64 {
        self.refused.load(Ordering::SeqCst)
    }

    /// Limits shared by all members: this node's cap, the pool's cap and the free disk space.
    fn check_shared_limits(&self, incoming: u64) -> Result<(), BackendError> {
        if let Some(cap) = self.account_cap() {
            let used = self.total_used();
            if used.saturating_add(incoming) > cap {
                return Err(BackendError::QuotaExceeded { used, quota: cap });
            }
        }
        self.pool()
            .check(incoming)
            .map_err(|(used, quota)| BackendError::QuotaExceeded { used, quota })
    }

    pub(crate) fn set_quota(&self, quota: u64) {
        self.quota.store(quota, Ordering::SeqCst);
    }

    /// Hosting of a member (created on demand). `owner` is the hexadecimal identifier.
    pub(crate) fn hosted(&self, owner: &str) -> Result<Arc<Hosted>, BackendError> {
        if !is_member_dir_name(owner) {
            return Err(BackendError::Invalid("invalid member identifier".into()));
        }
        let mut owners = self.owners.locked();
        if let Some(h) = owners.get(owner) {
            return Ok(h.clone());
        }
        let hosted = Arc::new(Hosted::open(self.root.join(owner), self.total.clone())?);
        owners.insert(owner.to_string(), hosted.clone());
        Ok(hosted)
    }

    /// All hosted members (including those from a previous session).
    pub(crate) fn all(&self) -> Vec<(String, Arc<Hosted>)> {
        let names: Vec<String> = fs::read_dir(&self.root)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| is_member_dir_name(n))
                    .collect()
            })
            .unwrap_or_default();
        names
            .into_iter()
            .filter_map(|name| self.hosted(&name).ok().map(|h| (name, h)))
            .collect()
    }

    /// Receives a piece of a chunk to host, with resumption.
    ///
    /// Pieces are appended in order to an upload file. If the sender proposes a
    /// different `offset` (it resumes after an interruption), we tell it where we are. The quota is
    /// reserved from the first piece (in-progress uploads count), and the hash is only checked
    /// once the chunk is complete: an incomplete or wrong chunk is never hosted.
    pub(crate) fn put_chunk_part(
        &self,
        owner: &str,
        id: ChunkId,
        total: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<PutProgress, BackendError> {
        let internal = |e: &dyn std::fmt::Display| BackendError::Internal(e.to_string());
        let hosted = self.hosted(owner)?;
        if total == 0 {
            return Err(BackendError::Invalid("empty chunk".into()));
        }
        let path = hosted.partial_path(&id, total);

        // The upload this piece belongs to: found, or begun (quota and number of uploads checked,
        // and the room reserved, all under the lock).
        let mut begun = false;
        let have = {
            let mut uploads = hosted.uploads.locked();
            match uploads.get_mut(&id) {
                Some(up) if up.total == total => {
                    if up.writing {
                        // Another piece of this chunk is being written: ours is not the next one.
                        return Ok(PutProgress {
                            next_offset: up.have,
                            complete: false,
                            newly: false,
                        });
                    }
                    up.writing = true;
                    up.have
                }
                _ => {
                    // A chunk already hosted is not received again. (Not asked for the pieces of an
                    // upload in progress: the chunk is not there yet, and a lookup is a round trip
                    // on a network disk.)
                    if hosted.chunks.has(&id).map_err(|e| internal(&e))? {
                        return Ok(PutProgress {
                            next_offset: total,
                            complete: true,
                            newly: false,
                        });
                    }
                    // New upload: another upload of the same chunk with a different size is stale.
                    if let Some(stale) = uploads.remove(&id) {
                        let _ = fs::remove_file(hosted.partial_path(&id, stale.total));
                    }
                    if uploads.len() >= MAX_PARTIALS {
                        return Err(BackendError::Invalid("too many in-progress uploads".into()));
                    }
                    let reserved: u64 = uploads.values().map(|u| u.total).sum();
                    let used = *hosted.used.locked();
                    let quota = self.quota_for(owner);
                    let refuse = if used + reserved + total > quota {
                        Some(BackendError::QuotaExceeded { used, quota })
                    } else {
                        self.check_shared_limits(reserved + total).err()
                    };
                    if let Some(error) = refuse {
                        self.refused.fetch_add(1, Ordering::SeqCst);
                        return Err(error);
                    }
                    uploads.insert(
                        id,
                        Upload {
                            total,
                            have: 0,
                            writing: true,
                        },
                    );
                    begun = true;
                    0
                }
            }
        };

        // From here the upload is marked as being written: whatever happens, that mark is lifted
        // (or the upload given up) before leaving.
        let outcome = self.write_part(&hosted, &id, &path, total, have, offset, bytes, begun);
        let mut uploads = hosted.uploads.locked();
        match &outcome {
            Ok(PutProgress {
                complete: true,
                newly: true,
                ..
            }) => {
                // Counted as used before it stops being counted as reserved: never both missing.
                let mut used = hosted.used.locked();
                let new = *used + total;
                hosted.set_used(&mut used, new);
                drop(used);
                uploads.remove(&id);
            }
            Ok(progress) => {
                if let Some(up) = uploads.get_mut(&id) {
                    up.have = progress.next_offset.min(up.total);
                    up.writing = false;
                }
            }
            Err(_) => {
                // The file may hold part of a piece: start the upload again rather than guess.
                uploads.remove(&id);
                let _ = fs::remove_file(&path);
            }
        }
        outcome
    }

    /// The disk part of [`Self::put_chunk_part`]: the piece is appended if it is the next one, and
    /// a complete chunk is checked and hosted.
    #[allow(clippy::too_many_arguments)]
    fn write_part(
        &self,
        hosted: &Hosted,
        id: &ChunkId,
        path: &std::path::Path,
        total: u64,
        have: u64,
        offset: u64,
        bytes: &[u8],
        begun: bool,
    ) -> Result<PutProgress, BackendError> {
        use std::io::Write;
        let internal = |e: &dyn std::fmt::Display| BackendError::Internal(e.to_string());
        if offset != have {
            return Ok(PutProgress {
                next_offset: have,
                complete: false,
                newly: false,
            });
        }
        if have + bytes.len() as u64 > total {
            return Err(BackendError::Invalid("upload larger than announced".into()));
        }
        if !bytes.is_empty() {
            let mut options = fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options
                .open(path)
                .and_then(|mut f| f.write_all(bytes))
                .map_err(|e| internal(&e))?;
        } else if begun {
            // Probe of a new upload: the room is reserved, and the file marks it.
            fs::File::create(path).map_err(|e| internal(&e))?;
        }
        let now = have + bytes.len() as u64;
        if now < total {
            return Ok(PutProgress {
                next_offset: now,
                complete: false,
                newly: false,
            });
        }

        // Complete: hash verification, then hosting.
        let content = fs::read(path).map_err(|e| internal(&e))?;
        let _ = fs::remove_file(path);
        match hosted.chunks.put(*id, &content) {
            Ok(_) => {}
            Err(StorageError::HashMismatch(_)) => {
                return Err(BackendError::Invalid(
                    "bytes do not match the identifier".into(),
                ))
            }
            Err(e) => return Err(internal(&e)),
        }
        Ok(PutProgress {
            next_offset: total,
            complete: true,
            newly: true,
        })
    }

    pub(crate) fn status(&self, owner: &str) -> (u64, u64) {
        let used = self.hosted(owner).map(|h| h.used()).unwrap_or(0);
        (used, self.quota_for(owner))
    }

    /// A piece of a hosted chunk, whichever its owner.
    pub(crate) fn read_range(
        &self,
        id: &ChunkId,
        offset: u64,
        len: usize,
    ) -> Option<(u64, Vec<u8>)> {
        self.all()
            .into_iter()
            .find_map(|(_, hosted)| hosted.chunks.read_range(id, offset, len).ok().flatten())
    }

    pub(crate) fn get_chunk(&self, id: &ChunkId) -> Option<Vec<u8>> {
        self.all()
            .into_iter()
            .find_map(|(_, hosted)| hosted.chunks.get(id).ok())
    }

    /// The hosting that holds the versions of this space, if there is one.
    pub(crate) fn heads_for(&self, space: &SpaceId) -> Option<Arc<Hosted>> {
        self.all()
            .into_iter()
            .map(|(_, hosted)| hosted)
            .find(|hosted| matches!(hosted.heads.latest(space), Ok(Some(_))))
    }

    /// Hosting versions already known has no effect; a fork is a conflict.
    pub(crate) fn put_heads(&self, owner: &str, heads: &[Head]) -> Result<(), BackendError> {
        let hosted = self.hosted(owner)?;
        for head in heads {
            let is_known = || -> Result<bool, BackendError> {
                Ok(hosted
                    .heads
                    .get(&head.body.space, &head.hash())
                    .map_err(|e| BackendError::Internal(e.to_string()))?
                    .is_some())
            };
            if is_known()? {
                continue;
            }
            match hosted.heads.append(head) {
                Ok(()) => {}
                // Two syncs pushing the same version at once: the other one won the race and
                // stored this very head. That is no fork, the version is there.
                Err(HeadStoreError::Conflict) if is_known()? => {}
                Err(HeadStoreError::Conflict) => return Err(BackendError::Conflict),
                Err(e) => return Err(BackendError::Invalid(e.to_string())),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "ab00000000000000000000000000000000000000000000000000000000000001";
    const OTHER: &str = "cd00000000000000000000000000000000000000000000000000000000000002";

    /// Uploads a whole chunk in a single piece. Returns `true` if it was new.
    fn put(hosting: &HostingRegistry, owner: &str, bytes: &[u8]) -> Result<bool, BackendError> {
        let progress =
            hosting.put_chunk_part(owner, ChunkId::of(bytes), bytes.len() as u64, 0, bytes)?;
        assert!(progress.complete);
        Ok(progress.newly)
    }

    /// Two syncs pushing the same versions at once (automatic + manual): none is a conflict.
    #[test]
    fn concurrent_push_of_the_same_heads_is_not_a_conflict() {
        use amana_identity::MemberSeed;
        use amana_library::{Epoch, HeadBody, Space};
        use amana_shared_kernel::Timestamp;

        let author = MemberSeed::generate().identity();
        let space = Space::create(&author).id();
        let sign = |seq: u64, prev| {
            Head::sign(
                &author,
                HeadBody {
                    space,
                    epoch: Epoch::FIRST,
                    seq,
                    prev,
                    root: ChunkId::of(&seq.to_le_bytes()),
                    author: author.id(),
                    timestamp: Timestamp::from_secs(seq),
                },
            )
            .unwrap()
        };
        for _ in 0..50 {
            let (_dir, hosting) = registry(1 << 20);
            let h0 = sign(0, None);
            let h1 = sign(1, Some(h0.hash()));
            let heads = [h0, h1];
            let barrier = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                let workers: Vec<_> = (0..4)
                    .map(|_| {
                        scope.spawn(|| {
                            barrier.wait();
                            hosting.put_heads(OWNER, &heads)
                        })
                    })
                    .collect();
                for worker in workers {
                    worker.join().unwrap().expect("same heads pushed twice");
                }
            });
        }
    }

    fn registry(quota: u64) -> (tempfile::TempDir, HostingRegistry) {
        let dir = tempfile::tempdir().unwrap();
        let registry = HostingRegistry::open(dir.path().join("hosted"), quota).unwrap();
        (dir, registry)
    }

    #[test]
    fn quota_is_per_member_and_enforced() {
        let (_dir, hosting) = registry(1000);
        let a = vec![1u8; 600];
        let b = vec![2u8; 600];
        assert!(put(&hosting, OWNER, &a).unwrap());
        assert!(!put(&hosting, OWNER, &a).unwrap(), "duplicate is free");
        assert_eq!(hosting.status(OWNER), (600, 1000));
        assert!(matches!(
            put(&hosting, OWNER, &b),
            Err(BackendError::QuotaExceeded {
                used: 600,
                quota: 1000
            })
        ));
        // Another member has their own quota.
        assert!(put(&hosting, OTHER, &b).unwrap());
        assert_eq!(hosting.status(OTHER), (600, 1000));
    }

    #[test]
    fn usage_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("hosted");
        {
            let hosting = HostingRegistry::open(root.clone(), 10_000).unwrap();
            put(&hosting, OWNER, &[7u8; 300]).unwrap();
        }
        let hosting = HostingRegistry::open(root, 10_000).unwrap();
        assert_eq!(hosting.status(OWNER).0, 300);
        assert_eq!(hosting.all().len(), 1);
        assert_eq!(
            hosting.get_chunk(&ChunkId::of(&[7u8; 300])).unwrap(),
            vec![7u8; 300]
        );
    }

    #[test]
    fn mismatched_bytes_are_refused_without_counting() {
        let (_dir, hosting) = registry(1000);
        assert!(matches!(
            hosting.put_chunk_part(OWNER, ChunkId::of(b"announced"), 5, 0, b"other"),
            Err(BackendError::Invalid(_))
        ));
        assert_eq!(hosting.status(OWNER).0, 0);
    }

    #[test]
    fn member_names_cannot_escape_the_hosting_directory() {
        let (dir, hosting) = registry(1000);
        for bad in ["../escape", "", "abc", "ab/../..", &"g".repeat(64)] {
            assert!(hosting.hosted(bad).is_err(), "{bad:?}");
        }
        assert!(!dir.path().join("escape").exists());
    }

    #[test]
    fn a_member_can_have_a_quota_of_their_own() {
        let (_dir, hosting) = registry(1000);
        let mut limits = HostingLimits::default();
        limits.members.insert(OTHER.to_string(), 300);
        hosting.set_limits(limits);
        assert_eq!(hosting.quota_for(OWNER), 1000, "default for the others");
        assert_eq!(hosting.quota_for(OTHER), 300);
        assert!(put(&hosting, OTHER, &[1u8; 200]).unwrap());
        assert!(matches!(
            put(&hosting, OTHER, &[2u8; 200]),
            Err(BackendError::QuotaExceeded { quota: 300, .. })
        ));
        assert!(
            put(&hosting, OWNER, &[3u8; 900]).unwrap(),
            "the other member is unaffected"
        );
        assert_eq!(hosting.refused(), 1);
    }

    #[test]
    fn the_node_cap_bounds_everybody_together() {
        let (_dir, hosting) = registry(1000);
        hosting.set_limits(HostingLimits {
            total: Some(500),
            ..HostingLimits::default()
        });
        assert!(put(&hosting, OWNER, &[1u8; 300]).unwrap());
        // Each member is far below their own quota, but the node as a whole is not.
        assert!(matches!(
            put(&hosting, OTHER, &[2u8; 300]),
            Err(BackendError::QuotaExceeded {
                used: 300,
                quota: 500
            })
        ));
        assert!(put(&hosting, OTHER, &[2u8; 200]).unwrap());
        assert_eq!(hosting.total_used(), 500);
        // Deleting frees room for others.
        let id = ChunkId::of(&[1u8; 300]);
        hosting.hosted(OWNER).unwrap().drop_corrupt(&id).unwrap();
        assert_eq!(hosting.total_used(), 200);
        assert!(put(&hosting, OTHER, &[4u8; 300]).unwrap());
    }

    #[test]
    fn nodes_sharing_a_pool_share_its_cap() {
        let (_d1, first) = registry(1000);
        let (_d2, second) = registry(1000);
        let pool = first.pool();
        second.join_pool(pool.clone());
        pool.configure(Some(500), None);
        assert!(put(&first, OWNER, &[1u8; 300]).unwrap());
        assert!(matches!(
            put(&second, OWNER, &[2u8; 300]),
            Err(BackendError::QuotaExceeded {
                used: 300,
                quota: 500
            })
        ));
        assert!(put(&second, OWNER, &[2u8; 200]).unwrap());
        assert_eq!(pool.hosted_total(), 500);
    }

    #[test]
    fn hosting_leaves_the_free_space_it_was_asked_to() {
        let (_dir, hosting) = registry(1000);
        // A reserve no disk can satisfy: everything is refused, and nothing is written.
        hosting.pool().configure(None, Some(u64::MAX / 2));
        assert!(matches!(
            put(&hosting, OWNER, &[1u8; 10]),
            Err(BackendError::QuotaExceeded { .. })
        ));
        assert_eq!(hosting.total_used(), 0);
        hosting.pool().configure(None, None);
        assert!(put(&hosting, OWNER, &[1u8; 10]).unwrap());
    }

    #[test]
    fn the_quota_can_be_changed_at_runtime() {
        let (_dir, hosting) = registry(100);
        let big = vec![3u8; 500];
        assert!(put(&hosting, OWNER, &big).is_err());
        hosting.set_quota(1000);
        assert!(put(&hosting, OWNER, &big).unwrap());
    }

    #[test]
    fn concurrent_deposits_never_exceed_the_quota() {
        let (_dir, hosting) = registry(10_000);
        let hosting = Arc::new(hosting);
        let accepted: usize = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..16u8)
                .map(|i| {
                    let hosting = hosting.clone();
                    scope.spawn(move || {
                        let bytes = vec![i; 1500];
                        put(&hosting, OWNER, &bytes).is_ok()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap() as usize)
                .sum()
        });
        assert_eq!(accepted, 6, "10,000 / 1,500 = at most 6 uploads");
        assert!(hosting.status(OWNER).0 <= 10_000);
    }

    // ----- Chunked uploads, with resumption --------------------------------------------------

    #[test]
    fn a_chunk_is_received_in_parts_and_verified_at_the_end() {
        let (_dir, hosting) = registry(1_000_000);
        let data: Vec<u8> = (0..30_000u32).map(|i| (i % 251) as u8).collect();
        let id = ChunkId::of(&data);
        let total = data.len() as u64;
        let mut offset = 0u64;
        for part in data.chunks(10_000) {
            let progress = hosting
                .put_chunk_part(OWNER, id, total, offset, part)
                .unwrap();
            offset += part.len() as u64;
            assert_eq!(progress.next_offset, offset);
            assert_eq!(progress.complete, offset == total);
            // As long as it is not finished, nothing is hosted or counted.
            if !progress.complete {
                assert_eq!(hosting.status(OWNER).0, 0);
            }
        }
        assert_eq!(hosting.status(OWNER).0, total);
        assert_eq!(hosting.get_chunk(&id).unwrap(), data);
        assert_eq!(
            hosting.read_range(&id, 100, 50).unwrap().1,
            data[100..150].to_vec()
        );
    }

    #[test]
    fn the_host_tells_the_sender_where_to_resume() {
        let (_dir, hosting) = registry(1_000_000);
        let data = vec![9u8; 20_000];
        let id = ChunkId::of(&data);
        hosting
            .put_chunk_part(OWNER, id, 20_000, 0, &data[..8_000])
            .unwrap();
        // After an interruption, the sender probes at the start: we answer where to resume.
        let probe = hosting.put_chunk_part(OWNER, id, 20_000, 0, &[]).unwrap();
        assert_eq!((probe.next_offset, probe.complete), (8_000, false));
        // A misplaced piece corrupts nothing: same answer.
        let wrong = hosting
            .put_chunk_part(OWNER, id, 20_000, 3_000, &data[3_000..4_000])
            .unwrap();
        assert_eq!(wrong.next_offset, 8_000);
        // Resuming at the indicated spot leads to the end.
        let done = hosting
            .put_chunk_part(OWNER, id, 20_000, 8_000, &data[8_000..])
            .unwrap();
        assert!(done.complete && done.newly);
        assert_eq!(hosting.get_chunk(&id).unwrap(), data);
    }

    #[test]
    fn a_wrong_chunk_is_discarded_at_the_end_and_never_hosted() {
        let (_dir, hosting) = registry(1_000_000);
        let id = ChunkId::of(b"the real content");
        hosting.put_chunk_part(OWNER, id, 10, 0, b"01234").unwrap();
        let err = hosting
            .put_chunk_part(OWNER, id, 10, 5, b"56789")
            .unwrap_err();
        assert!(matches!(err, BackendError::Invalid(_)), "{err:?}");
        assert!(hosting.get_chunk(&id).is_none());
        assert_eq!(hosting.status(OWNER).0, 0);
        // The faulty upload is deleted: we start again from zero.
        let again = hosting.put_chunk_part(OWNER, id, 10, 0, &[]).unwrap();
        assert_eq!(again.next_offset, 0);
    }

    #[test]
    fn the_quota_is_reserved_from_the_first_part_and_counts_partial_uploads() {
        let (_dir, hosting) = registry(10_000);
        let a = vec![1u8; 6_000];
        let b = vec![2u8; 6_000];
        // A is half received: its space is reserved.
        hosting
            .put_chunk_part(OWNER, ChunkId::of(&a), 6_000, 0, &a[..1_000])
            .unwrap();
        // B no longer fits with A in progress (6,000 + 6,000 > 10,000), even if A is not finished.
        let err = hosting
            .put_chunk_part(OWNER, ChunkId::of(&b), 6_000, 0, &b[..1_000])
            .unwrap_err();
        assert!(matches!(err, BackendError::QuotaExceeded { .. }), "{err:?}");
        // A huge chunk is refused outright, before sending anything.
        let err = hosting
            .put_chunk_part(OWNER, ChunkId::of(b"huge"), 50_000, 0, &[])
            .unwrap_err();
        assert!(matches!(err, BackendError::QuotaExceeded { .. }), "{err:?}");
        // Once A is finished, B goes through if the remaining space suffices (here no: 6,000 used).
        hosting
            .put_chunk_part(OWNER, ChunkId::of(&a), 6_000, 1_000, &a[1_000..])
            .unwrap();
        assert_eq!(hosting.status(OWNER).0, 6_000);
    }

    #[test]
    fn the_number_of_uploads_in_progress_is_bounded() {
        let (_dir, hosting) = registry(1_000_000_000);
        for i in 0..MAX_PARTIALS {
            let id = ChunkId::of(format!("chunk {i}").as_bytes());
            hosting.put_chunk_part(OWNER, id, 100, 0, &[]).unwrap();
        }
        let err = hosting
            .put_chunk_part(OWNER, ChunkId::of(b"one too many"), 100, 0, &[])
            .unwrap_err();
        assert!(matches!(err, BackendError::Invalid(_)), "{err:?}");
        // An upload already in progress can, however, continue.
        let id = ChunkId::of(b"chunk 0");
        assert!(hosting.put_chunk_part(OWNER, id, 100, 0, &[]).is_ok());
    }

    #[test]
    fn oversized_or_empty_uploads_are_refused() {
        let (_dir, hosting) = registry(1_000_000);
        let id = ChunkId::of(b"x");
        assert!(hosting.put_chunk_part(OWNER, id, 0, 0, &[]).is_err());
        // More bytes than the announced size.
        let err = hosting
            .put_chunk_part(OWNER, id, 3, 0, b"too long")
            .unwrap_err();
        assert!(matches!(err, BackendError::Invalid(_)));
    }

    #[test]
    fn an_upload_survives_a_restart_and_abandoned_ones_are_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("hosted");
        let data = vec![5u8; 9_000];
        let id = ChunkId::of(&data);
        {
            let hosting = HostingRegistry::open(root.clone(), 1_000_000).unwrap();
            hosting
                .put_chunk_part(OWNER, id, 9_000, 0, &data[..4_000])
                .unwrap();
        }
        let hosting = HostingRegistry::open(root.clone(), 1_000_000).unwrap();
        let probe = hosting.put_chunk_part(OWNER, id, 9_000, 0, &[]).unwrap();
        assert_eq!(
            probe.next_offset, 4_000,
            "the in-progress upload survives a restart"
        );

        // An upload abandoned for more than 24 h is deleted on open.
        let stale = root
            .join(OWNER)
            .join("partial")
            .join(format!("{id}.9000.part"));
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 24 * 3600);
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();
        drop(hosting);
        let hosting = HostingRegistry::open(root, 1_000_000).unwrap();
        let probe = hosting.put_chunk_part(OWNER, id, 9_000, 0, &[]).unwrap();
        assert_eq!(probe.next_offset, 0, "the stale upload was cleaned up");
    }
}

#[cfg(test)]
mod proof_gate_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// However many challenges arrive, only a few proofs are computed (and so held in memory) at once.
    #[test]
    fn only_a_few_proofs_run_at_once_and_all_of_them_do_run() {
        static GATE: ProofGate = ProofGate {
            running: Mutex::new(0),
            freed: std::sync::Condvar::new(),
        };
        let now = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..24)
            .map(|_| {
                let (now, most, done) = (now.clone(), most.clone(), done.clone());
                std::thread::spawn(move || {
                    let _turn = GATE.enter();
                    let here = now.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(here, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    now.fetch_sub(1, Ordering::SeqCst);
                    done.fetch_add(1, Ordering::SeqCst);
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(done.load(Ordering::SeqCst), 24);
        assert!(most.load(Ordering::SeqCst) <= MAX_CONCURRENT_PROOFS);
        assert!(most.load(Ordering::SeqCst) > 1, "they do run side by side");
    }
}

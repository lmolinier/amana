//! "On demand" chunk storage: local first, then peers.
//!
//! What is downloaded is verified (the hash is authoritative), kept locally, and therefore
//! served again to other peers: this is the "torrent" side of sharing.

use amana_shared_kernel::RwLockExt;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, RwLock,
};

use amana_storage::{ChunkId, ChunkStore, StorageError};
use amana_store_fs::FsChunkStore;

/// Fetches a chunk from peers. Returns `None` if nobody has it.
pub(crate) type Fetcher = dyn Fn(&ChunkId) -> Option<Vec<u8>> + Send + Sync;

pub(crate) struct NetChunkStore {
    local: Arc<FsChunkStore>,
    fetcher: RwLock<Option<Arc<Fetcher>>>,
    /// Chunks missing locally, fetched from a peer since startup.
    fetched: AtomicU64,
}

impl NetChunkStore {
    pub(crate) fn new(local: Arc<FsChunkStore>) -> Self {
        Self {
            local,
            fetcher: RwLock::new(None),
            fetched: AtomicU64::new(0),
        }
    }

    pub(crate) fn fetched(&self) -> u64 {
        self.fetched.load(Ordering::SeqCst)
    }

    pub(crate) fn set_fetcher(&self, fetcher: Option<Arc<Fetcher>>) {
        *self.fetcher.writing() = fetcher;
    }
}

impl ChunkStore for NetChunkStore {
    fn put(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, StorageError> {
        self.local.put(id, bytes)
    }

    fn touch(&self, id: &ChunkId) {
        self.local.touch(id);
    }

    fn get(&self, id: &ChunkId) -> Result<Vec<u8>, StorageError> {
        match self.local.get(id) {
            Err(StorageError::NotFound(_)) => {}
            other => {
                if other.is_ok() {
                    self.local.touch(id); // used: the least recently used one goes first
                }
                return other;
            }
        }
        let fetcher = self.fetcher.reading().clone();
        match fetcher.and_then(|fetch| fetch(id)) {
            // Defense in depth: the network already verified, we verify again before storing.
            Some(bytes) if id.matches(&bytes) => {
                self.local.put(*id, &bytes)?;
                self.fetched.fetch_add(1, Ordering::SeqCst);
                Ok(bytes)
            }
            _ => Err(StorageError::NotFound(*id)),
        }
    }

    fn has(&self, id: &ChunkId) -> Result<bool, StorageError> {
        self.local.has(id)
    }

    fn delete(&self, id: &ChunkId) -> Result<bool, StorageError> {
        self.local.delete(id)
    }

    fn ids(&self) -> Result<Vec<ChunkId>, StorageError> {
        self.local.ids()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Arc<FsChunkStore>, NetChunkStore) {
        let dir = tempfile::tempdir().unwrap();
        let local = Arc::new(FsChunkStore::open(dir.path()).unwrap());
        (dir, local.clone(), NetChunkStore::new(local))
    }

    #[test]
    fn local_data_never_touches_the_network() {
        let (_dir, local, net) = store();
        let id = local.put_bytes(b"local").unwrap();
        net.set_fetcher(Some(Arc::new(|_| panic!("must not be called"))));
        assert_eq!(net.get(&id).unwrap(), b"local");
    }

    #[test]
    fn missing_chunks_are_fetched_verified_and_cached() {
        let (_dir, local, net) = store();
        let id = ChunkId::of(b"remote");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        net.set_fetcher(Some(Arc::new(move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(b"remote".to_vec())
        })));
        assert_eq!(net.get(&id).unwrap(), b"remote");
        assert!(local.has(&id).unwrap(), "the chunk is kept locally");
        assert_eq!(net.get(&id).unwrap(), b"remote");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a single download"
        );
    }

    #[test]
    fn bytes_that_do_not_match_are_refused_and_not_stored() {
        let (_dir, local, net) = store();
        let id = ChunkId::of(b"expected");
        net.set_fetcher(Some(Arc::new(|_| Some(b"liar".to_vec()))));
        assert!(matches!(net.get(&id), Err(StorageError::NotFound(_))));
        assert!(!local.has(&id).unwrap());
    }

    #[test]
    fn without_a_fetcher_or_when_nobody_has_it_the_chunk_is_not_found() {
        let (_dir, _local, net) = store();
        let id = ChunkId::of(b"missing");
        assert!(matches!(net.get(&id), Err(StorageError::NotFound(_))));
        net.set_fetcher(Some(Arc::new(|_| None)));
        assert!(matches!(net.get(&id), Err(StorageError::NotFound(_))));
    }
}

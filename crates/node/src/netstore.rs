//! Stockage de chunks « à la demande »: le local d'abord, les pairs ensuite.
//!
//! Ce que l'on télécharge est vérifié (le hash fait foi), conservé localement, et donc
//! resservi aux autres pairs: c'est le côté « torrent » du partage.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, RwLock,
};

use amana_storage::{ChunkId, ChunkStore, StorageError};
use amana_store_fs::FsChunkStore;

/// Récupère un chunk auprès des pairs. Renvoie `None` si personne ne l'a.
pub(crate) type Fetcher = dyn Fn(&ChunkId) -> Option<Vec<u8>> + Send + Sync;

pub(crate) struct NetChunkStore {
    local: Arc<FsChunkStore>,
    fetcher: RwLock<Option<Arc<Fetcher>>>,
    /// Chunks manquants en local, récupérés chez un pair depuis le démarrage.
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
        *self.fetcher.write().expect("verrou du récupérateur") = fetcher;
    }
}

impl ChunkStore for NetChunkStore {
    fn put(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, StorageError> {
        self.local.put(id, bytes)
    }

    fn get(&self, id: &ChunkId) -> Result<Vec<u8>, StorageError> {
        match self.local.get(id) {
            Err(StorageError::NotFound(_)) => {}
            other => {
                if other.is_ok() {
                    self.local.touch(id); // utilisé: le moins récemment utilisé part en premier
                }
                return other;
            }
        }
        let fetcher = self.fetcher.read().expect("verrou du récupérateur").clone();
        match fetcher.and_then(|fetch| fetch(id)) {
            // Défense en profondeur: le réseau a déjà vérifié, on revérifie avant de stocker.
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
        net.set_fetcher(Some(Arc::new(|_| panic!("ne doit pas être appelé"))));
        assert_eq!(net.get(&id).unwrap(), b"local");
    }

    #[test]
    fn missing_chunks_are_fetched_verified_and_cached() {
        let (_dir, local, net) = store();
        let id = ChunkId::of(b"distant");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        net.set_fetcher(Some(Arc::new(move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(b"distant".to_vec())
        })));
        assert_eq!(net.get(&id).unwrap(), b"distant");
        assert!(local.has(&id).unwrap(), "le chunk est conservé localement");
        assert_eq!(net.get(&id).unwrap(), b"distant");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "un seul téléchargement"
        );
    }

    #[test]
    fn bytes_that_do_not_match_are_refused_and_not_stored() {
        let (_dir, local, net) = store();
        let id = ChunkId::of(b"attendu");
        net.set_fetcher(Some(Arc::new(|_| Some(b"menteur".to_vec()))));
        assert!(matches!(net.get(&id), Err(StorageError::NotFound(_))));
        assert!(!local.has(&id).unwrap());
    }

    #[test]
    fn without_a_fetcher_or_when_nobody_has_it_the_chunk_is_not_found() {
        let (_dir, _local, net) = store();
        let id = ChunkId::of(b"absent");
        assert!(matches!(net.get(&id), Err(StorageError::NotFound(_))));
        net.set_fetcher(Some(Arc::new(|_| None)));
        assert!(matches!(net.get(&id), Err(StorageError::NotFound(_))));
    }
}

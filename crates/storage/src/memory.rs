use std::{collections::HashMap, sync::Mutex};

use crate::{ChunkId, ChunkStore, StorageError};

/// Stockage en mémoire, pour les tests et les démonstrations.
#[derive(Debug, Default)]
pub struct MemoryChunkStore {
    chunks: Mutex<HashMap<ChunkId, Vec<u8>>>,
}

impl MemoryChunkStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Remplace brutalement le contenu d'un chunk (tests de corruption uniquement).
    #[cfg(any(test, feature = "test-util"))]
    pub fn corrupt(&self, id: &ChunkId, bytes: Vec<u8>) {
        self.lock().insert(*id, bytes);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ChunkId, Vec<u8>>> {
        self.chunks.lock().expect("verrou du stockage empoisonné")
    }
}

impl ChunkStore for MemoryChunkStore {
    fn put(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, StorageError> {
        if !id.matches(bytes) {
            return Err(StorageError::HashMismatch(id));
        }
        Ok(self.lock().insert(id, bytes.to_vec()).is_none())
    }

    fn get(&self, id: &ChunkId) -> Result<Vec<u8>, StorageError> {
        let bytes = self
            .lock()
            .get(id)
            .cloned()
            .ok_or(StorageError::NotFound(*id))?;
        if !id.matches(&bytes) {
            return Err(StorageError::Corrupted(*id));
        }
        Ok(bytes)
    }

    fn has(&self, id: &ChunkId) -> Result<bool, StorageError> {
        Ok(self.lock().contains_key(id))
    }

    fn delete(&self, id: &ChunkId) -> Result<bool, StorageError> {
        Ok(self.lock().remove(id).is_some())
    }

    fn ids(&self) -> Result<Vec<ChunkId>, StorageError> {
        Ok(self.lock().keys().copied().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn satisfies_the_conformance_suite() {
        crate::conformance_suite(&MemoryChunkStore::new());
    }

    #[test]
    fn corruption_is_detected_on_read() {
        let store = MemoryChunkStore::new();
        let id = store.put_bytes(b"bon").unwrap();
        store.corrupt(&id, b"mauvais".to_vec());
        assert!(matches!(store.get(&id), Err(StorageError::Corrupted(_))));
    }
}

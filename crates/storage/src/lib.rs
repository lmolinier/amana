//! **Storage** context: local storage of encrypted chunks.
//!
//! A chunk is an opaque sequence of bytes identified by its hash ([`ChunkId`]).
//! Storage knows nothing about their content: it only checks that the bytes
//! match the identifier (the invariant of content-addressed storage).
//!
//! This crate only contains the **port** ([`ChunkStore`]), the domain types ([`ChunkId`],
//! [`StorageError`]) and an in-memory adapter for tests ([`MemoryChunkStore`]). Adapters
//! that touch the disk live in `amana-store-fs`: this way the domain crates that depend on
//! this one inherit no I/O.

mod memory;

use std::{fmt, str::FromStr};

use amana_crypto::{CryptoError, Hash};
use serde::{Deserialize, Serialize};

pub use memory::MemoryChunkStore;

/// Identifier of a chunk: BLAKE3 hash of its (already encrypted) bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChunkId(Hash);

impl ChunkId {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Hash::of(bytes))
    }

    pub const fn from_hash(hash: Hash) -> Self {
        Self(hash)
    }

    pub const fn hash(&self) -> &Hash {
        &self.0
    }

    /// Do the bytes match this identifier?
    pub fn matches(&self, bytes: &[u8]) -> bool {
        self.0.ct_eq(&Hash::of(bytes))
    }
}

impl fmt::Display for ChunkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl fmt::Debug for ChunkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ChunkId({})", self.0.short())
    }
}

impl FromStr for ChunkId {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.parse()?))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("chunk not found: {0}")]
    NotFound(ChunkId),
    #[error("bytes do not match identifier {0}")]
    HashMismatch(ChunkId),
    #[error("chunk corrupted on disk: {0}")]
    Corrupted(ChunkId),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Chunk storage port.
///
/// Implementations are synchronous and thread-safe. Asynchronous adapters
/// (network, S3...) will rely on the same contract.
pub trait ChunkStore: Send + Sync {
    /// Stores a chunk. Returns `true` if it was absent.
    ///
    /// Fails with [`StorageError::HashMismatch`] if `bytes` does not match `id`.
    fn put(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, StorageError>;

    /// Reads a chunk. The returned bytes always match `id`.
    fn get(&self, id: &ChunkId) -> Result<Vec<u8>, StorageError>;

    fn has(&self, id: &ChunkId) -> Result<bool, StorageError>;

    /// Notes that a chunk was used without reading it (a caller that kept it in memory): stores
    /// that evict the least recently used one need it. A hint; nothing by default.
    fn touch(&self, _id: &ChunkId) {}

    /// Deletes a chunk. Returns `true` if it existed.
    fn delete(&self, id: &ChunkId) -> Result<bool, StorageError>;

    /// Lists all chunks (garbage collection, integrity check).
    fn ids(&self) -> Result<Vec<ChunkId>, StorageError>;

    /// Computes the identifier, then stores.
    fn put_bytes(&self, bytes: &[u8]) -> Result<ChunkId, StorageError> {
        let id = ChunkId::of(bytes);
        self.put(id, bytes)?;
        Ok(id)
    }
}

/// Shared test suite: every adapter must satisfy it.
/// To be called from each adapter's tests (`feature = "test-util"` outside this crate).
#[cfg(any(test, feature = "test-util"))]
pub fn conformance_suite(store: &dyn ChunkStore) {
    let data = b"encrypted content".to_vec();
    let id = ChunkId::of(&data);

    assert!(!store.has(&id).unwrap());
    assert!(matches!(store.get(&id), Err(StorageError::NotFound(_))));

    assert!(store.put(id, &data).unwrap(), "first write");
    assert!(!store.put(id, &data).unwrap(), "idempotent write");
    assert!(store.has(&id).unwrap());
    assert_eq!(store.get(&id).unwrap(), data);

    // An identifier that does not match the bytes is rejected.
    let other = ChunkId::of(b"other");
    assert!(matches!(
        store.put(other, &data),
        Err(StorageError::HashMismatch(_))
    ));
    assert!(!store.has(&other).unwrap());

    let id2 = store.put_bytes(b"second").unwrap();
    let mut ids = store.ids().unwrap();
    ids.sort();
    let mut expected = vec![id, id2];
    expected.sort();
    assert_eq!(ids, expected);

    assert!(store.delete(&id).unwrap());
    assert!(!store.delete(&id).unwrap());
    assert!(!store.has(&id).unwrap());
}

//! Contexte **Storage**: conservation locale des chunks chiffrés.
//!
//! Un chunk est une suite d'octets opaque identifiée par son hash ([`ChunkId`]).
//! Le stockage ne sait rien de leur contenu: il vérifie seulement que les octets
//! correspondent à l'identifiant (c'est l'invariant du stockage adressé par contenu).
//!
//! Ce crate ne contient que le **port** ([`ChunkStore`]), les types du domaine ([`ChunkId`],
//! [`StorageError`]) et un adaptateur en mémoire pour les tests ([`MemoryChunkStore`]). Les
//! adaptateurs qui touchent au disque vivent dans `amana-store-fs`: ainsi les crates du domaine
//! qui dépendent de celui-ci n'héritent d'aucune entrée-sortie.

mod memory;

use std::{fmt, str::FromStr};

use amana_crypto::{CryptoError, Hash};
use serde::{Deserialize, Serialize};

pub use memory::MemoryChunkStore;

/// Identifiant d'un chunk: hash BLAKE3 de ses octets (déjà chiffrés).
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

    /// Les octets correspondent-ils à cet identifiant ?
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
    #[error("chunk introuvable: {0}")]
    NotFound(ChunkId),
    #[error("les octets ne correspondent pas à l'identifiant {0}")]
    HashMismatch(ChunkId),
    #[error("chunk corrompu sur le disque: {0}")]
    Corrupted(ChunkId),
    #[error("erreur d'entrée-sortie: {0}")]
    Io(#[from] std::io::Error),
}

/// Port du stockage de chunks.
///
/// Les implémentations sont synchrones et sûres entre threads. Les adaptateurs
/// asynchrones (réseau, S3…) s'appuieront sur le même contrat.
pub trait ChunkStore: Send + Sync {
    /// Enregistre un chunk. Renvoie `true` s'il était absent.
    ///
    /// Échoue avec [`StorageError::HashMismatch`] si `bytes` ne correspond pas à `id`.
    fn put(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, StorageError>;

    /// Lit un chunk. Les octets rendus correspondent toujours à `id`.
    fn get(&self, id: &ChunkId) -> Result<Vec<u8>, StorageError>;

    fn has(&self, id: &ChunkId) -> Result<bool, StorageError>;

    /// Supprime un chunk. Renvoie `true` s'il existait.
    fn delete(&self, id: &ChunkId) -> Result<bool, StorageError>;

    /// Liste tous les chunks (nettoyage, vérification d'intégrité).
    fn ids(&self) -> Result<Vec<ChunkId>, StorageError>;

    /// Calcule l'identifiant puis enregistre.
    fn put_bytes(&self, bytes: &[u8]) -> Result<ChunkId, StorageError> {
        let id = ChunkId::of(bytes);
        self.put(id, bytes)?;
        Ok(id)
    }
}

/// Suite de tests partagée: tout adaptateur doit la satisfaire.
/// À appeler dans les tests de chaque adaptateur (`feature = "test-util"` hors de ce crate).
#[cfg(any(test, feature = "test-util"))]
pub fn conformance_suite(store: &dyn ChunkStore) {
    let data = b"contenu chiffre".to_vec();
    let id = ChunkId::of(&data);

    assert!(!store.has(&id).unwrap());
    assert!(matches!(store.get(&id), Err(StorageError::NotFound(_))));

    assert!(store.put(id, &data).unwrap(), "première écriture");
    assert!(!store.put(id, &data).unwrap(), "écriture idempotente");
    assert!(store.has(&id).unwrap());
    assert_eq!(store.get(&id).unwrap(), data);

    // Un identifiant qui ne correspond pas aux octets est refusé.
    let other = ChunkId::of(b"autre");
    assert!(matches!(
        store.put(other, &data),
        Err(StorageError::HashMismatch(_))
    ));
    assert!(!store.has(&other).unwrap());

    let id2 = store.put_bytes(b"deuxieme").unwrap();
    let mut ids = store.ids().unwrap();
    ids.sort();
    let mut expected = vec![id, id2];
    expected.sort();
    assert_eq!(ids, expected);

    assert!(store.delete(&id).unwrap());
    assert!(!store.delete(&id).unwrap());
    assert!(!store.has(&id).unwrap());
}

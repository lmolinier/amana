use amana_shared_kernel::LockExt;
use std::{collections::HashMap, sync::Mutex};

use amana_crypto::{Hash, Signature};
use amana_identity::{MemberId, MemberIdentity};
use amana_shared_kernel::{canonical, Timestamp};
use amana_storage::ChunkId;
use serde::{Deserialize, Serialize};

use crate::{Epoch, LibraryError, SpaceId};

const CTX_HEAD: &str = "amana/v1/head";

/// Signed content of a head.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadBody {
    pub space: SpaceId,
    /// Key epoch used for the root object.
    pub epoch: Epoch,
    /// Sequence number, from 0 to n.
    pub seq: u64,
    /// Hash of the previous head: forms the history.
    pub prev: Option<Hash>,
    /// Root object (folder) of this version.
    pub root: ChunkId,
    pub author: MemberId,
    pub timestamp: Timestamp,
}

/// Signed pointer to the current version of a space. It is the only mutable object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub body: HeadBody,
    pub signature: Signature,
}

impl Head {
    pub fn sign(author: &MemberIdentity, body: HeadBody) -> Result<Self, LibraryError> {
        let bytes = canonical::encode(&body)?;
        let signature = author.sign(CTX_HEAD, &bytes);
        Ok(Self { body, signature })
    }

    /// Verifies the signature of the declared author.
    pub fn verify(&self) -> Result<(), LibraryError> {
        let bytes = canonical::encode(&self.body)?;
        self.body
            .author
            .verify(CTX_HEAD, &bytes, &self.signature)
            .map_err(|_| LibraryError::InvalidHead)
    }

    /// Identifier of the head (signature included).
    pub fn hash(&self) -> Hash {
        let bytes = canonical::encode(self).expect("a head always serializes");
        Hash::of(&bytes)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HeadStoreError {
    /// The head does not extend the current version (concurrent write).
    #[error("the head does not extend the current version")]
    Conflict,
    #[error("malformed head")]
    Malformed,
    #[error("head store error: {0}")]
    Backend(String),
}

/// Head storage port, per space.
///
/// `append` applies optimistic concurrency: a head is only accepted if it extends exactly
/// the latest one (next sequence number, `prev` equal to the latest's hash).
pub trait HeadStore: Send + Sync {
    fn latest(&self, space: &SpaceId) -> Result<Option<Head>, HeadStoreError>;
    fn append(&self, head: &Head) -> Result<(), HeadStoreError>;
    /// Full history, from oldest to newest.
    fn history(&self, space: &SpaceId) -> Result<Vec<Head>, HeadStoreError>;

    /// The versions after number `after` (all when `None`), oldest first, at most `limit`: what a
    /// peer that has the beginning asks for. A store that can do better than reading the whole
    /// history should.
    fn after(
        &self,
        space: &SpaceId,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Head>, HeadStoreError> {
        Ok(self
            .history(space)?
            .into_iter()
            .filter(|h| after.is_none_or(|s| h.body.seq > s))
            .take(limit)
            .collect())
    }

    fn get(&self, space: &SpaceId, hash: &Hash) -> Result<Option<Head>, HeadStoreError> {
        Ok(self.history(space)?.into_iter().find(|h| h.hash() == *hash))
    }
}

/// In-memory head storage.
#[derive(Debug, Default)]
pub struct MemoryHeadStore {
    spaces: Mutex<HashMap<SpaceId, Vec<Head>>>,
}

impl MemoryHeadStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SpaceId, Vec<Head>>> {
        self.spaces.locked()
    }
}

impl HeadStore for MemoryHeadStore {
    fn latest(&self, space: &SpaceId) -> Result<Option<Head>, HeadStoreError> {
        Ok(self.lock().get(space).and_then(|v| v.last().cloned()))
    }

    fn append(&self, head: &Head) -> Result<(), HeadStoreError> {
        head.verify().map_err(|_| HeadStoreError::Malformed)?;
        let mut spaces = self.lock();
        let chain = spaces.entry(head.body.space).or_default();
        match chain.last() {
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
        chain.push(head.clone());
        Ok(())
    }

    fn history(&self, space: &SpaceId) -> Result<Vec<Head>, HeadStoreError> {
        Ok(self.lock().get(space).cloned().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Space;
    use amana_identity::MemberSeed;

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
    fn chain_is_enforced() {
        let alice = MemberSeed::generate().identity();
        let space = Space::create(&alice).id();
        let store = MemoryHeadStore::new();
        assert!(store.latest(&space).unwrap().is_none());

        let h0 = head(&alice, space, 0, None, b"r0");
        store.append(&h0).unwrap();
        let h1 = head(&alice, space, 1, Some(h0.hash()), b"r1");
        store.append(&h1).unwrap();
        assert_eq!(store.latest(&space).unwrap().unwrap(), h1);
        assert_eq!(store.history(&space).unwrap(), vec![h0.clone(), h1.clone()]);
        assert_eq!(store.get(&space, &h0.hash()).unwrap(), Some(h0));
    }

    #[test]
    fn concurrent_or_forked_writes_conflict() {
        let alice = MemberSeed::generate().identity();
        let space = Space::create(&alice).id();
        let store = MemoryHeadStore::new();
        let h0 = head(&alice, space, 0, None, b"r0");
        store.append(&h0).unwrap();
        // Second head 0: rejected.
        assert!(matches!(
            store.append(&head(&alice, space, 0, None, b"other")),
            Err(HeadStoreError::Conflict)
        ));
        // Sequence gap: rejected.
        assert!(matches!(
            store.append(&head(&alice, space, 2, Some(h0.hash()), b"x")),
            Err(HeadStoreError::Conflict)
        ));
        // Wrong parent: rejected.
        assert!(matches!(
            store.append(&head(&alice, space, 1, Some(Hash::of(b"wrong")), b"x")),
            Err(HeadStoreError::Conflict)
        ));
    }

    #[test]
    fn unsigned_or_altered_heads_are_rejected() {
        let alice = MemberSeed::generate().identity();
        let space = Space::create(&alice).id();
        let store = MemoryHeadStore::new();
        let mut h = head(&alice, space, 0, None, b"r0");
        h.body.root = ChunkId::of(b"other root");
        assert!(matches!(store.append(&h), Err(HeadStoreError::Malformed)));
    }
}

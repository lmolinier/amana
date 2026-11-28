use std::{collections::HashMap, sync::Mutex};

use amana_crypto::{Hash, Signature};
use amana_identity::{MemberId, MemberIdentity};
use amana_shared_kernel::{canonical, Timestamp};
use amana_storage::ChunkId;
use serde::{Deserialize, Serialize};

use crate::{Epoch, LibraryError, SpaceId};

const CTX_HEAD: &str = "amana/v1/head";

/// Contenu signé d'un head.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadBody {
    pub space: SpaceId,
    /// Époque de clé utilisée pour l'objet racine.
    pub epoch: Epoch,
    /// Numéro d'ordre, de 0 à n.
    pub seq: u64,
    /// Hash du head précédent: forme l'historique.
    pub prev: Option<Hash>,
    /// Objet racine (dossier) de cette version.
    pub root: ChunkId,
    pub author: MemberId,
    pub timestamp: Timestamp,
}

/// Pointeur signé vers la version courante d'un espace. C'est le seul objet mutable.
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

    /// Vérifie la signature de l'auteur déclaré.
    pub fn verify(&self) -> Result<(), LibraryError> {
        let bytes = canonical::encode(&self.body)?;
        self.body
            .author
            .verify(CTX_HEAD, &bytes, &self.signature)
            .map_err(|_| LibraryError::InvalidHead)
    }

    /// Identifiant du head (signature comprise).
    pub fn hash(&self) -> Hash {
        let bytes = canonical::encode(self).expect("un head se sérialise toujours");
        Hash::of(&bytes)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HeadStoreError {
    /// Le head ne prolonge pas la version courante (écriture concurrente).
    #[error("le head ne prolonge pas la version courante")]
    Conflict,
    #[error("head mal formé")]
    Malformed,
    #[error("erreur du stockage de heads: {0}")]
    Backend(String),
}

/// Port du stockage de heads, par espace.
///
/// `append` applique la concurrence optimiste: un head n'est accepté que s'il prolonge
/// exactement le dernier (numéro suivant, `prev` égal au hash du dernier).
pub trait HeadStore: Send + Sync {
    fn latest(&self, space: &SpaceId) -> Result<Option<Head>, HeadStoreError>;
    fn append(&self, head: &Head) -> Result<(), HeadStoreError>;
    /// Historique complet, du plus ancien au plus récent.
    fn history(&self, space: &SpaceId) -> Result<Vec<Head>, HeadStoreError>;

    fn get(&self, space: &SpaceId, hash: &Hash) -> Result<Option<Head>, HeadStoreError> {
        Ok(self.history(space)?.into_iter().find(|h| h.hash() == *hash))
    }
}

/// Stockage de heads en mémoire.
#[derive(Debug, Default)]
pub struct MemoryHeadStore {
    spaces: Mutex<HashMap<SpaceId, Vec<Head>>>,
}

impl MemoryHeadStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SpaceId, Vec<Head>>> {
        self.spaces.lock().expect("verrou des heads empoisonné")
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
        // Deuxième head 0: refusé.
        assert!(matches!(
            store.append(&head(&alice, space, 0, None, b"autre")),
            Err(HeadStoreError::Conflict)
        ));
        // Saut de numéro: refusé.
        assert!(matches!(
            store.append(&head(&alice, space, 2, Some(h0.hash()), b"x")),
            Err(HeadStoreError::Conflict)
        ));
        // Mauvais parent: refusé.
        assert!(matches!(
            store.append(&head(&alice, space, 1, Some(Hash::of(b"faux")), b"x")),
            Err(HeadStoreError::Conflict)
        ));
    }

    #[test]
    fn unsigned_or_altered_heads_are_rejected() {
        let alice = MemberSeed::generate().identity();
        let space = Space::create(&alice).id();
        let store = MemoryHeadStore::new();
        let mut h = head(&alice, space, 0, None, b"r0");
        h.body.root = ChunkId::of(b"autre racine");
        assert!(matches!(store.append(&h), Err(HeadStoreError::Malformed)));
    }
}

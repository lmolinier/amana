use std::{
    fs, io,
    path::{Path, PathBuf},
};

use amana_crypto::{random_bytes, Hash};
use amana_library::{Head, HeadStore, HeadStoreError, SpaceId};
use amana_shared_kernel::canonical;

use amana_store_fs::private::{create_new_private, create_private_dir};

/// Stockage des heads sur disque: un fichier par version.
///
/// ```text
/// racine/<id de l'espace en hex>/00000000000000000000.head
///                               /00000000000000000001.head …
/// ```
///
/// L'ajout est **exclusif et atomique**: le head est d'abord écrit dans un fichier
/// temporaire, puis publié par un lien physique vers son nom final. Si deux écrivains
/// visent le même numéro, un seul réussit et l'autre reçoit `Conflict`.
#[derive(Debug, Clone)]
pub struct FsHeadStore {
    root: PathBuf,
}

impl FsHeadStore {
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        create_private_dir(&root)?;
        Ok(Self { root })
    }

    /// Espaces dont on possède au moins un head.
    pub fn list_spaces(&self) -> io::Result<Vec<SpaceId>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if let Some(hash) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<Hash>().ok())
            {
                out.push(SpaceId::from_hash(hash));
            }
        }
        Ok(out)
    }

    fn space_dir(&self, space: &SpaceId) -> PathBuf {
        self.root.join(space.to_string())
    }

    fn head_path(dir: &Path, seq: u64) -> PathBuf {
        dir.join(format!("{seq:020}.head"))
    }

    /// Numéros présents, triés.
    fn sequence_numbers(dir: &Path) -> Result<Vec<u64>, HeadStoreError> {
        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(backend(e)),
        };
        let mut seqs = Vec::new();
        for entry in entries {
            let entry = entry.map_err(backend)?;
            if let Some(seq) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".head"))
                .and_then(|n| n.parse::<u64>().ok())
            {
                seqs.push(seq);
            }
        }
        seqs.sort_unstable();
        Ok(seqs)
    }

    fn read_head(dir: &Path, seq: u64) -> Result<Head, HeadStoreError> {
        let bytes = fs::read(Self::head_path(dir, seq)).map_err(backend)?;
        let head: Head = canonical::decode(&bytes)
            .map_err(|_| HeadStoreError::Backend(format!("head {seq} illisible")))?;
        head.verify()
            .map_err(|_| HeadStoreError::Backend(format!("head {seq}: signature invalide")))?;
        if head.body.seq != seq {
            return Err(HeadStoreError::Backend(format!(
                "head {seq}: numéro incohérent"
            )));
        }
        Ok(head)
    }
}

fn backend(e: io::Error) -> HeadStoreError {
    HeadStoreError::Backend(e.to_string())
}

impl HeadStore for FsHeadStore {
    fn latest(&self, space: &SpaceId) -> Result<Option<Head>, HeadStoreError> {
        let dir = self.space_dir(space);
        match Self::sequence_numbers(&dir)?.last() {
            Some(seq) => Self::read_head(&dir, *seq).map(Some),
            None => Ok(None),
        }
    }

    fn append(&self, head: &Head) -> Result<(), HeadStoreError> {
        head.verify().map_err(|_| HeadStoreError::Malformed)?;
        let dir = self.space_dir(&head.body.space);
        create_private_dir(&dir).map_err(backend)?;

        match Self::sequence_numbers(&dir)?.last() {
            None => {
                if head.body.seq != 0 || head.body.prev.is_some() {
                    return Err(HeadStoreError::Conflict);
                }
            }
            Some(last_seq) => {
                let last = Self::read_head(&dir, *last_seq)?;
                if head.body.seq != last.body.seq + 1 || head.body.prev != Some(last.hash()) {
                    return Err(HeadStoreError::Conflict);
                }
            }
        }

        let bytes = canonical::encode(head)
            .map_err(|_| HeadStoreError::Backend("sérialisation impossible".into()))?;
        let tmp = dir.join(format!(".tmp-{}", hex::encode(random_bytes::<8>())));
        let write = || -> io::Result<()> {
            use std::io::Write;
            let mut file = create_new_private(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()
        };
        write().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            backend(e)
        })?;

        // Publication exclusive: échoue si un autre écrivain a pris ce numéro entre-temps.
        let published = fs::hard_link(&tmp, Self::head_path(&dir, head.body.seq));
        let _ = fs::remove_file(&tmp);
        match published {
            Ok(()) => {
                if let Ok(d) = fs::File::open(&dir) {
                    let _ = d.sync_all();
                }
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(HeadStoreError::Conflict),
            Err(e) => Err(backend(e)),
        }
    }

    fn history(&self, space: &SpaceId) -> Result<Vec<Head>, HeadStoreError> {
        let dir = self.space_dir(space);
        Self::sequence_numbers(&dir)?
            .into_iter()
            .map(|seq| Self::read_head(&dir, seq))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use amana_identity::{MemberIdentity, MemberSeed};
    use amana_library::{Epoch, HeadBody, Space};
    use amana_shared_kernel::Timestamp;
    use amana_storage::ChunkId;

    fn person() -> MemberIdentity {
        MemberSeed::generate().identity()
    }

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
    fn chain_roundtrip_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let h0 = head(&alice, space, 0, None, b"r0");
        let h1 = head(&alice, space, 1, Some(h0.hash()), b"r1");
        {
            let store = FsHeadStore::open(dir.path()).unwrap();
            assert!(store.latest(&space).unwrap().is_none());
            store.append(&h0).unwrap();
            store.append(&h1).unwrap();
        }
        let store = FsHeadStore::open(dir.path()).unwrap();
        assert_eq!(store.latest(&space).unwrap().unwrap(), h1);
        assert_eq!(store.history(&space).unwrap(), vec![h0.clone(), h1]);
        assert_eq!(store.get(&space, &h0.hash()).unwrap(), Some(h0));
        assert_eq!(store.list_spaces().unwrap(), vec![space]);
    }

    #[test]
    fn forks_and_gaps_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let h0 = head(&alice, space, 0, None, b"r0");
        store.append(&h0).unwrap();
        assert!(matches!(
            store.append(&head(&alice, space, 0, None, b"autre")),
            Err(HeadStoreError::Conflict)
        ));
        assert!(matches!(
            store.append(&head(&alice, space, 2, Some(h0.hash()), b"x")),
            Err(HeadStoreError::Conflict)
        ));
        assert!(matches!(
            store.append(&head(&alice, space, 1, Some(Hash::of(b"faux")), b"x")),
            Err(HeadStoreError::Conflict)
        ));
    }

    #[test]
    fn racing_writers_get_exactly_one_winner_per_slot() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let h0 = head(&alice, space, 0, None, b"r0");
        store.append(&h0).unwrap();

        let results: Vec<bool> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|i| {
                    let (store, alice, prev) = (&store, &alice, h0.hash());
                    scope.spawn(move || {
                        let h = head(alice, space, 1, Some(prev), format!("r{i}").as_bytes());
                        store.append(&h).is_ok()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(results.iter().filter(|ok| **ok).count(), 1);
        assert_eq!(store.history(&space).unwrap().len(), 2);
    }

    #[test]
    fn tampered_files_are_detected_on_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        store.append(&head(&alice, space, 0, None, b"r0")).unwrap();
        let path = FsHeadStore::head_path(&store.space_dir(&space), 0);
        let mut bytes = fs::read(&path).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert!(store.latest(&space).is_err());
    }

    #[test]
    fn no_temporary_files_remain() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsHeadStore::open(dir.path()).unwrap();
        let alice = person();
        let space = Space::create(&alice).id();
        let h0 = head(&alice, space, 0, None, b"r0");
        store.append(&h0).unwrap();
        let _ = store.append(&h0); // refusé
        let names: Vec<_> = fs::read_dir(store.space_dir(&space))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }
}

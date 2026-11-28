//! Hébergement: stocker, pour les autres membres, des chunks et des versions qu'on ne peut pas lire.
//!
//! ```text
//! hosted/<membre en hex>/chunks/…   chunks chiffrés confiés par ce membre
//! hosted/<membre en hex>/heads/…    versions signées de ses espaces
//! ```
//!
//! Chaque membre a son propre répertoire et son propre quota: personne ne peut remplir le disque
//! à la place des autres, et un membre retiré se supprime d'un coup.

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use amana_library::{Head, HeadStore, HeadStoreError, SpaceId};
use amana_net::{BackendError, PutProgress};
use amana_storage::{ChunkId, ChunkStore, StorageError};
use amana_store_fs::FsChunkStore;

use amana_store_fs::private::create_private_dir;

use crate::fs_heads::FsHeadStore;

/// Quota d'hébergement par membre, par défaut: 50 Gio.
pub const DEFAULT_HOSTING_QUOTA: u64 = 50 * 1024 * 1024 * 1024;

/// Dépôts de chunks en cours, au plus, par membre.
const MAX_PARTIALS: usize = 32;
/// Un dépôt abandonné depuis plus longtemps que cela est supprimé.
const PARTIAL_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

pub(crate) struct Hosted {
    pub chunks: FsChunkStore,
    pub heads: FsHeadStore,
    /// Dépôts en cours: `<id>.<taille totale>.part`, l'octet suivant étant la taille du fichier.
    partial_dir: PathBuf,
    /// Octets utilisés. Tenu pendant tout dépôt: vérification du quota et écriture sont atomiques.
    used: Mutex<u64>,
}

impl Hosted {
    fn open(dir: PathBuf) -> Result<Self, BackendError> {
        let internal = |e: &dyn std::fmt::Display| BackendError::Internal(e.to_string());
        create_private_dir(&dir).map_err(|e| internal(&e))?;
        let chunks = FsChunkStore::open(dir.join("chunks")).map_err(|e| internal(&e))?;
        let heads = FsHeadStore::open(dir.join("heads")).map_err(|e| internal(&e))?;
        let used = chunks.total_bytes().map_err(|e| internal(&e))?;
        let partial_dir = dir.join("partial");
        create_private_dir(&partial_dir).map_err(|e| internal(&e))?;
        remove_stale_partials(&partial_dir);
        Ok(Self {
            chunks,
            heads,
            partial_dir,
            used: Mutex::new(used),
        })
    }

    fn partial_path(&self, id: &ChunkId, total: u64) -> PathBuf {
        self.partial_dir.join(format!("{id}.{total}.part"))
    }

    /// Dépôts en cours: (chemin, identifiant en hexadécimal, taille totale annoncée).
    fn partials(&self) -> Vec<(PathBuf, String, u64)> {
        let Ok(entries) = fs::read_dir(&self.partial_dir) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let stem = name.strip_suffix(".part")?;
                let (id, total) = stem.split_once('.')?;
                Some((entry.path(), id.to_string(), total.parse().ok()?))
            })
            .collect()
    }

    /// Recalcule le quota depuis le disque (après des suppressions).
    fn recount(&self) -> Result<(), BackendError> {
        let total = self
            .chunks
            .total_bytes()
            .map_err(|e| BackendError::Internal(e.to_string()))?;
        *self.used.lock().expect("verrou du quota") = total;
        Ok(())
    }

    /// Supprime un chunk altéré (le propriétaire le renverra à son prochain audit).
    pub(crate) fn drop_corrupt(&self, id: &ChunkId) -> Result<(), BackendError> {
        let _ = self.chunks.delete(id);
        self.chunks.flush();
        self.recount()
    }

    /// Page triée des chunks hébergés, après `after` exclu.
    pub(crate) fn list(
        &self,
        after: Option<&ChunkId>,
        limit: usize,
    ) -> Result<(Vec<ChunkId>, bool), BackendError> {
        self.chunks
            .ids_after(after, limit)
            .map_err(|e| BackendError::Internal(e.to_string()))
    }

    /// Supprime ces chunks. Renvoie combien existaient.
    pub(crate) fn drop_chunks(&self, ids: &[ChunkId]) -> Result<usize, BackendError> {
        let mut dropped = 0;
        for id in ids {
            if self.chunks.delete(id).unwrap_or(false) {
                dropped += 1;
            }
        }
        self.chunks.flush();
        self.recount()?;
        Ok(dropped)
    }

    /// Preuve de présence d'un chunk hébergé (voir `amana_net::challenge_proof`).
    ///
    /// Le chunk est relu en entier et son hash vérifié: un chunk altéré sur le disque est
    /// supprimé (le quota est recalculé) et déclaré absent, pour que le propriétaire le renvoie.
    pub(crate) fn prove(
        &self,
        id: &ChunkId,
        nonce: &[u8; 32],
        offset: u64,
        len: u32,
    ) -> Result<Option<amana_crypto::Hash>, BackendError> {
        let internal = |e: &dyn std::fmt::Display| BackendError::Internal(e.to_string());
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
            .ok_or_else(|| BackendError::Invalid("fenêtre hors du chunk".into()))?;
        Ok(Some(amana_net::challenge_proof(
            nonce,
            id,
            offset,
            &bytes[offset as usize..end as usize],
        )))
    }

    pub(crate) fn used(&self) -> u64 {
        *self.used.lock().expect("verrou du quota")
    }
}

pub(crate) struct HostingRegistry {
    root: PathBuf,
    quota: AtomicU64,
    owners: Mutex<HashMap<String, Arc<Hosted>>>,
}

/// Supprime les dépôts abandonnés depuis longtemps (le pair n'est jamais revenu).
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
        Ok(Self {
            root,
            quota: AtomicU64::new(quota),
            owners: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn quota(&self) -> u64 {
        self.quota.load(Ordering::SeqCst)
    }

    pub(crate) fn set_quota(&self, quota: u64) {
        self.quota.store(quota, Ordering::SeqCst);
    }

    /// Hébergement d'un membre (créé à la demande). `owner` est l'identifiant hexadécimal.
    pub(crate) fn hosted(&self, owner: &str) -> Result<Arc<Hosted>, BackendError> {
        if !is_member_dir_name(owner) {
            return Err(BackendError::Invalid(
                "identifiant de membre invalide".into(),
            ));
        }
        let mut owners = self.owners.lock().expect("verrou de l'hébergement");
        if let Some(h) = owners.get(owner) {
            return Ok(h.clone());
        }
        let hosted = Arc::new(Hosted::open(self.root.join(owner))?);
        owners.insert(owner.to_string(), hosted.clone());
        Ok(hosted)
    }

    /// Tous les membres hébergés (y compris ceux d'une session précédente).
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

    /// Reçoit un morceau d'un chunk à héberger, avec reprise.
    ///
    /// Les morceaux s'ajoutent dans l'ordre à un fichier de dépôt. Si l'expéditeur propose un
    /// autre `offset` (il reprend après une coupure), on lui dit où l'on en est. Le quota est
    /// réservé dès le premier morceau (les dépôts en cours comptent), et le hash n'est vérifié
    /// qu'une fois le chunk complet: un chunk incomplet ou faux n'est jamais hébergé.
    pub(crate) fn put_chunk_part(
        &self,
        owner: &str,
        id: ChunkId,
        total: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<PutProgress, BackendError> {
        use std::io::Write;
        let internal = |e: &dyn std::fmt::Display| BackendError::Internal(e.to_string());
        let hosted = self.hosted(owner)?;
        let mut used = hosted.used.lock().expect("verrou du quota");

        if hosted.chunks.has(&id).map_err(|e| internal(&e))? {
            return Ok(PutProgress {
                next_offset: total,
                complete: true,
                newly: false,
            });
        }
        if total == 0 {
            return Err(BackendError::Invalid("chunk vide".into()));
        }
        let path = hosted.partial_path(&id, total);
        let id_hex = id.to_string();

        let have = match fs::metadata(&path) {
            Ok(meta) => meta.len(),
            Err(_) => {
                // Nouveau dépôt: un autre dépôt du même chunk avec une autre taille est périmé.
                let partials = hosted.partials();
                for (stale, _, _) in partials.iter().filter(|(_, i, _)| *i == id_hex) {
                    let _ = fs::remove_file(stale);
                }
                let others: Vec<_> = partials.iter().filter(|(_, i, _)| *i != id_hex).collect();
                if others.len() >= MAX_PARTIALS {
                    return Err(BackendError::Invalid("trop de dépôts en cours".into()));
                }
                let reserved: u64 = others.iter().map(|(_, _, t)| *t).sum();
                let quota = self.quota();
                if *used + reserved + total > quota {
                    return Err(BackendError::QuotaExceeded { used: *used, quota });
                }
                0
            }
        };
        if offset != have {
            return Ok(PutProgress {
                next_offset: have,
                complete: false,
                newly: false,
            });
        }
        if have + bytes.len() as u64 > total {
            let _ = fs::remove_file(&path);
            return Err(BackendError::Invalid("dépôt plus grand que annoncé".into()));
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
                .open(&path)
                .and_then(|mut f| f.write_all(bytes))
                .map_err(|e| internal(&e))?;
        } else if !path.exists() {
            // Sonde d'un nouveau dépôt: on réserve la place (fichier vide).
            fs::File::create(&path).map_err(|e| internal(&e))?;
        }
        let now = have + bytes.len() as u64;
        if now < total {
            return Ok(PutProgress {
                next_offset: now,
                complete: false,
                newly: false,
            });
        }

        // Complet: vérification du hash, puis hébergement.
        let content = fs::read(&path).map_err(|e| internal(&e))?;
        let _ = fs::remove_file(&path);
        match hosted.chunks.put(id, &content) {
            Ok(_) => {}
            Err(StorageError::HashMismatch(_)) => {
                return Err(BackendError::Invalid(
                    "les octets ne correspondent pas à l'identifiant".into(),
                ))
            }
            Err(e) => return Err(internal(&e)),
        }
        *used += total;
        Ok(PutProgress {
            next_offset: total,
            complete: true,
            newly: true,
        })
    }

    pub(crate) fn status(&self, owner: &str) -> (u64, u64) {
        let used = self.hosted(owner).map(|h| h.used()).unwrap_or(0);
        (used, self.quota())
    }

    /// Un morceau d'un chunk hébergé, quel qu'en soit le propriétaire.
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

    /// L'hébergement qui détient les versions de cet espace, s'il y en a un.
    pub(crate) fn heads_for(&self, space: &SpaceId) -> Option<Arc<Hosted>> {
        self.all()
            .into_iter()
            .map(|(_, hosted)| hosted)
            .find(|hosted| matches!(hosted.heads.latest(space), Ok(Some(_))))
    }

    /// Héberge des versions déjà connues sans effet; une fourche est un conflit.
    pub(crate) fn put_heads(&self, owner: &str, heads: &[Head]) -> Result<(), BackendError> {
        let hosted = self.hosted(owner)?;
        for head in heads {
            let known = hosted
                .heads
                .get(&head.body.space, &head.hash())
                .map_err(|e| BackendError::Internal(e.to_string()))?
                .is_some();
            if known {
                continue;
            }
            match hosted.heads.append(head) {
                Ok(()) => {}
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

    /// Dépose un chunk entier en un seul morceau. Renvoie `true` s'il était nouveau.
    fn put(hosting: &HostingRegistry, owner: &str, bytes: &[u8]) -> Result<bool, BackendError> {
        let progress =
            hosting.put_chunk_part(owner, ChunkId::of(bytes), bytes.len() as u64, 0, bytes)?;
        assert!(progress.complete);
        Ok(progress.newly)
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
        assert!(!put(&hosting, OWNER, &a).unwrap(), "doublon gratuit");
        assert_eq!(hosting.status(OWNER), (600, 1000));
        assert!(matches!(
            put(&hosting, OWNER, &b),
            Err(BackendError::QuotaExceeded {
                used: 600,
                quota: 1000
            })
        ));
        // Un autre membre a son propre quota.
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
            hosting.put_chunk_part(OWNER, ChunkId::of(b"annonce"), 5, 0, b"autre"),
            Err(BackendError::Invalid(_))
        ));
        assert_eq!(hosting.status(OWNER).0, 0);
    }

    #[test]
    fn member_names_cannot_escape_the_hosting_directory() {
        let (dir, hosting) = registry(1000);
        for bad in ["../evasion", "", "abc", "ab/../..", &"g".repeat(64)] {
            assert!(hosting.hosted(bad).is_err(), "{bad:?}");
        }
        assert!(!dir.path().join("evasion").exists());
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
        assert_eq!(accepted, 6, "10 000 / 1 500 = 6 dépôts au plus");
        assert!(hosting.status(OWNER).0 <= 10_000);
    }

    // ----- Dépôts par morceaux, avec reprise --------------------------------------------------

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
            // Tant que ce n'est pas fini, rien n'est hébergé ni compté.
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
        // Après une coupure, l'expéditeur sonde au début: on lui répond où reprendre.
        let probe = hosting.put_chunk_part(OWNER, id, 20_000, 0, &[]).unwrap();
        assert_eq!((probe.next_offset, probe.complete), (8_000, false));
        // Un morceau mal placé ne corrompt rien: même réponse.
        let wrong = hosting
            .put_chunk_part(OWNER, id, 20_000, 3_000, &data[3_000..4_000])
            .unwrap();
        assert_eq!(wrong.next_offset, 8_000);
        // La reprise à l'endroit indiqué mène au bout.
        let done = hosting
            .put_chunk_part(OWNER, id, 20_000, 8_000, &data[8_000..])
            .unwrap();
        assert!(done.complete && done.newly);
        assert_eq!(hosting.get_chunk(&id).unwrap(), data);
    }

    #[test]
    fn a_wrong_chunk_is_discarded_at_the_end_and_never_hosted() {
        let (_dir, hosting) = registry(1_000_000);
        let id = ChunkId::of(b"le vrai contenu");
        hosting.put_chunk_part(OWNER, id, 10, 0, b"01234").unwrap();
        let err = hosting
            .put_chunk_part(OWNER, id, 10, 5, b"56789")
            .unwrap_err();
        assert!(matches!(err, BackendError::Invalid(_)), "{err:?}");
        assert!(hosting.get_chunk(&id).is_none());
        assert_eq!(hosting.status(OWNER).0, 0);
        // Le dépôt fautif est supprimé: on repart de zéro.
        let again = hosting.put_chunk_part(OWNER, id, 10, 0, &[]).unwrap();
        assert_eq!(again.next_offset, 0);
    }

    #[test]
    fn the_quota_is_reserved_from_the_first_part_and_counts_partial_uploads() {
        let (_dir, hosting) = registry(10_000);
        let a = vec![1u8; 6_000];
        let b = vec![2u8; 6_000];
        // A est à moitié reçu: sa place est réservée.
        hosting
            .put_chunk_part(OWNER, ChunkId::of(&a), 6_000, 0, &a[..1_000])
            .unwrap();
        // B ne tient plus avec A en cours (6 000 + 6 000 > 10 000), même si A n'est pas fini.
        let err = hosting
            .put_chunk_part(OWNER, ChunkId::of(&b), 6_000, 0, &b[..1_000])
            .unwrap_err();
        assert!(matches!(err, BackendError::QuotaExceeded { .. }), "{err:?}");
        // Un énorme chunk est refusé d'emblée, avant d'envoyer quoi que ce soit.
        let err = hosting
            .put_chunk_part(OWNER, ChunkId::of(b"gros"), 50_000, 0, &[])
            .unwrap_err();
        assert!(matches!(err, BackendError::QuotaExceeded { .. }), "{err:?}");
        // Une fois A terminé, B passe si la place restante suffit (ici non: 6 000 utilisés).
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
            .put_chunk_part(OWNER, ChunkId::of(b"un de trop"), 100, 0, &[])
            .unwrap_err();
        assert!(matches!(err, BackendError::Invalid(_)), "{err:?}");
        // Un dépôt déjà en cours peut, lui, continuer.
        let id = ChunkId::of(b"chunk 0");
        assert!(hosting.put_chunk_part(OWNER, id, 100, 0, &[]).is_ok());
    }

    #[test]
    fn oversized_or_empty_uploads_are_refused() {
        let (_dir, hosting) = registry(1_000_000);
        let id = ChunkId::of(b"x");
        assert!(hosting.put_chunk_part(OWNER, id, 0, 0, &[]).is_err());
        // Plus d'octets que la taille annoncée.
        let err = hosting
            .put_chunk_part(OWNER, id, 3, 0, b"trop long")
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
            "le dépôt en cours survit au redémarrage"
        );

        // Un dépôt abandonné depuis plus de 24 h est supprimé à l'ouverture.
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
        assert_eq!(probe.next_offset, 0, "le dépôt périmé a été nettoyé");
    }
}

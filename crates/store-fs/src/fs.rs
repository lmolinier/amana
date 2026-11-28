use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock,
    },
    time::{Duration, SystemTime},
};

use amana_crypto::random_bytes;

use amana_storage::{ChunkId, ChunkStore, StorageError};

use crate::{
    pack::{self, Loc, Packs, RECORD_HEADER},
    private::{create_new_private, create_private_dir},
};

/// Précision par défaut de la date de dernière utilisation.
const DEFAULT_TOUCH_AFTER: Duration = Duration::from_secs(300);

/// Un chunk présent sur le disque, vu sans lire son contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkInfo {
    pub id: ChunkId,
    pub size: u64,
    /// Dernière modification du fichier (date d'arrivée du chunk, ou de sa dernière utilisation).
    /// Pour un chunk rangé en pack: celle du pack, ou de sa dernière utilisation depuis le
    /// démarrage.
    pub modified: Option<std::time::SystemTime>,
}

/// Résultat de la relecture d'un chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    Intact,
    Missing,
    /// Le fichier existe mais son hash ne correspond plus à son nom.
    Corrupted,
}

/// Réglages du regroupement en packs.
#[derive(Debug, Clone)]
pub struct PackOptions {
    /// Seuls les chunks d'au plus cette taille sont regroupés.
    pub max_chunk_bytes: u64,
    /// Un chunk plus récent que cela reste isolé (il est peut-être encore en cours d'usage).
    pub min_age: Duration,
    /// Taille visée d'un pack.
    pub target_pack_bytes: u64,
    /// Un pack dont moins de cette part est vivante est réécrit (0.0–1.0).
    pub compact_below: f64,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            max_chunk_bytes: 128 * 1024,
            min_age: Duration::from_secs(3600),
            target_pack_bytes: 32 * 1024 * 1024,
            compact_below: 0.6,
        }
    }
}

/// Ce qu'une passe de regroupement a fait.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackReport {
    pub chunks_packed: usize,
    pub packs_written: usize,
    /// Octets de chunks passés d'un fichier chacun à un pack.
    pub bytes_packed: u64,
    /// Chunks altérés laissés isolés (la vérification s'en occupera).
    pub skipped_corrupt: usize,
    pub packs_compacted: usize,
    /// Octets rendus au disque par le compactage.
    pub reclaimed_bytes: u64,
}

/// Occupation du stockage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreStats {
    pub loose_chunks: usize,
    pub loose_bytes: u64,
    pub packed_chunks: usize,
    pub packed_bytes: u64,
    pub pack_files: usize,
    /// Octets morts dans les packs (chunks supprimés, pas encore compactés).
    pub dead_bytes: u64,
}

/// Stockage sur disque: un fichier par chunk, rangé par préfixe du hash, plus des **packs** pour
/// les petits chunks (voir `pack`).
///
/// ```text
/// racine/
/// ├─ tmp/                 écritures en cours
/// ├─ packs/               petits chunks regroupés
/// └─ ab/cd/abcd…(64 hex)  chunk isolé
/// ```
///
/// Écriture atomique: fichier temporaire, `fsync`, puis renommage. Un chunk n'est donc
/// jamais visible à moitié écrit, même après une coupure de courant.
#[derive(Debug, Clone)]
pub struct FsChunkStore {
    root: PathBuf,
    /// Un chunk dont la date est plus ancienne que cela est « rafraîchi » quand on le relit.
    touch_after_ms: Arc<AtomicU64>,
    packs: Arc<RwLock<Packs>>,
}

impl FsChunkStore {
    /// Ouvre (et crée si besoin) un stockage dans `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, StorageError> {
        let root = root.into();
        create_private_dir(&root.join("tmp"))?;
        let packs = Packs::open(root.join("packs"))?;
        Ok(Self {
            root,
            touch_after_ms: Arc::new(AtomicU64::new(DEFAULT_TOUCH_AFTER.as_millis() as u64)),
            packs: Arc::new(RwLock::new(packs)),
        })
    }

    fn packs(&self) -> std::sync::RwLockReadGuard<'_, Packs> {
        self.packs.read().expect("verrou des packs")
    }

    fn packs_mut(&self) -> std::sync::RwLockWriteGuard<'_, Packs> {
        self.packs.write().expect("verrou des packs")
    }

    /// Enregistre sur disque l'index des packs dont des chunks ont été supprimés. À appeler après
    /// une série de suppressions; sans effet sur la justesse (un index périmé ne fait que
    /// ressusciter des chunks supprimés, que le nettoyage supprimera de nouveau).
    pub fn flush(&self) {
        self.packs_mut().flush();
    }

    /// Lit un chunk rangé en pack (hash non vérifié ici).
    fn read_packed(&self, id: &ChunkId) -> io::Result<Option<Vec<u8>>> {
        // Un compactage peut remplacer le pack entre la recherche et la lecture: on réessaie.
        for _ in 0..3 {
            let (path, loc) = {
                let packs = self.packs();
                let Some(loc) = packs.entries.get(id).copied() else {
                    return Ok(None);
                };
                let Some(path) = packs.pack_path(loc.pack) else {
                    return Ok(None);
                };
                (path, loc)
            };
            match pack::read_at(&path, loc.offset, loc.len as usize) {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    fn is_packed(&self, id: &ChunkId) -> bool {
        self.packs().entries.contains_key(id)
    }

    /// Précision de la date de dernière utilisation (voir [`FsChunkStore::touch`]).
    pub fn set_touch_granularity(&self, granularity: Duration) {
        self.touch_after_ms
            .store(granularity.as_millis() as u64, Ordering::SeqCst);
    }

    /// Note que ce chunk vient d'être utilisé: sa date de modification devient « maintenant », sauf
    /// si elle est déjà plus récente que la précision réglée (5 minutes par défaut), pour ne pas
    /// écrire à chaque lecture. Cette date sert à évincer le moins récemment utilisé.
    /// Sans effet si le chunk n'existe pas; les erreurs sont ignorées (c'est une indication).
    ///
    /// Un chunk rangé en pack n'a pas de fichier à lui: sa dernière utilisation est tenue en
    /// mémoire (perdue au redémarrage, où l'on retombe sur la date du pack).
    pub fn touch(&self, id: &ChunkId) {
        let path = self.path_of(id);
        let granularity = Duration::from_millis(self.touch_after_ms.load(Ordering::SeqCst));
        if !path.is_file() {
            let mut packs = self.packs_mut();
            if packs.entries.contains_key(id) {
                packs.touched.insert(*id, SystemTime::now());
            }
            return;
        }
        let stale = fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age >= granularity);
        if !stale {
            return;
        }
        if let Ok(file) = File::options().read(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    /// Un morceau d'un chunk: `(taille totale, octets [offset, offset + len))`, sans lire le reste
    /// du fichier. `None` si le chunk n'existe pas.
    ///
    /// L'intégrité n'est pas revérifiée ici (cela obligerait à tout lire à chaque morceau): c'est
    /// le destinataire qui vérifie le hash du chunk complet.
    pub fn read_range(
        &self,
        id: &ChunkId,
        offset: u64,
        len: usize,
    ) -> Result<Option<(u64, Vec<u8>)>, StorageError> {
        let mut file = match File::open(self.path_of(id)) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Rangé en pack: la lecture porte sur un petit chunk, on le lit en entier.
                return Ok(self.read_packed(id)?.map(|bytes| {
                    let total = bytes.len() as u64;
                    let start = offset.min(total) as usize;
                    let end = (start + len).min(bytes.len());
                    (total, bytes[start..end].to_vec())
                }));
            }
            Err(e) => return Err(e.into()),
        };
        let total = file.metadata()?.len();
        let start = offset.min(total);
        let count = (len as u64).min(total - start) as usize;
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = vec![0u8; count];
        file.read_exact(&mut bytes)?;
        Ok(Some((total, bytes)))
    }

    /// Taille cumulée des chunks stockés (octets), pour les quotas d'hébergement. Compte les
    /// octets des chunks, pas ceux des packs (les morts d'un pack n'y comptent pas).
    pub fn total_bytes(&self) -> Result<u64, StorageError> {
        let stats = self.stats()?;
        Ok(stats.loose_bytes + stats.packed_bytes)
    }

    /// Occupation du stockage.
    pub fn stats(&self) -> Result<StoreStats, StorageError> {
        let mut stats = StoreStats::default();
        for info in self.scan_loose()? {
            stats.loose_chunks += 1;
            stats.loose_bytes += info.size;
        }
        let packs = self.packs();
        stats.packed_chunks = packs.entries.len();
        stats.packed_bytes = packs.entries.values().map(|l| l.len as u64).sum();
        stats.pack_files = packs.files.len();
        stats.dead_bytes = packs
            .files
            .values()
            .map(|f| f.file_len.saturating_sub(8 + f.live_len))
            .sum();
        Ok(stats)
    }

    /// Liste les chunks avec leur taille et leur date, triés par identifiant, **sans lire leur
    /// contenu** (seulement les métadonnées).
    pub fn scan(&self) -> Result<Vec<ChunkInfo>, StorageError> {
        let mut out = self.scan_loose()?;
        let loose: HashSet<ChunkId> = out.iter().map(|c| c.id).collect();
        {
            let packs = self.packs();
            for (id, loc) in &packs.entries {
                if loose.contains(id) {
                    continue;
                }
                let pack_date = packs.files.get(&loc.pack).map(|f| f.modified);
                let used = packs.touched.get(id).copied();
                out.push(ChunkInfo {
                    id: *id,
                    size: loc.len as u64,
                    modified: match (pack_date, used) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    },
                });
            }
        }
        out.sort_by_key(|c| c.id);
        Ok(out)
    }

    fn scan_loose(&self) -> Result<Vec<ChunkInfo>, StorageError> {
        let mut out = Vec::new();
        for level1 in read_dirs(&self.root)? {
            if level1
                .file_name()
                .is_some_and(|n| n == "tmp" || n == "packs")
            {
                continue;
            }
            for level2 in read_dirs(&level1)? {
                for entry in fs::read_dir(&level2)? {
                    let entry = entry?;
                    let Some(id) = entry
                        .file_name()
                        .to_str()
                        .and_then(|name| name.parse::<ChunkId>().ok())
                    else {
                        continue;
                    };
                    let meta = entry.metadata()?;
                    out.push(ChunkInfo {
                        id,
                        size: meta.len(),
                        modified: meta.modified().ok(),
                    });
                }
            }
        }
        out.sort_by_key(|c| c.id);
        Ok(out)
    }

    /// Une page d'identifiants triés, strictement après `after` (au plus `limit`), et `true` s'il
    /// en reste. Ne lit que les répertoires nécessaires (les chunks isolés sont rangés par
    /// préfixe du hash): demander les pages l'une après l'autre ne parcourt pas tout à chaque fois.
    pub fn ids_after(
        &self,
        after: Option<&ChunkId>,
        limit: usize,
    ) -> Result<(Vec<ChunkId>, bool), StorageError> {
        let want = limit + 1;
        let loose = self.loose_ids_after(after, want)?;
        let packed: Vec<ChunkId> = {
            use std::ops::Bound::{Excluded, Unbounded};
            let packs = self.packs();
            let lower = after.map_or(Unbounded, Excluded);
            packs
                .entries
                .range((lower, Unbounded))
                .map(|(id, _)| *id)
                .take(want)
                .collect()
        };
        // Fusion de deux listes triées, sans doublon (un chunk peut être isolé ET en pack après
        // une coupure).
        let mut out = Vec::with_capacity(want);
        let (mut a, mut b) = (loose.into_iter().peekable(), packed.into_iter().peekable());
        while out.len() < want {
            let next = match (a.peek(), b.peek()) {
                (Some(x), Some(y)) if x == y => {
                    b.next();
                    a.next()
                }
                (Some(x), Some(y)) if x < y => a.next(),
                (Some(_), Some(_)) => b.next(),
                (Some(_), None) => a.next(),
                (None, Some(_)) => b.next(),
                (None, None) => break,
            };
            out.extend(next);
        }
        let more = out.len() > limit;
        out.truncate(limit);
        Ok((out, more))
    }

    /// Chunks isolés après `after`, par ordre croissant, en ne lisant que les répertoires utiles.
    fn loose_ids_after(
        &self,
        after: Option<&ChunkId>,
        want: usize,
    ) -> Result<Vec<ChunkId>, StorageError> {
        let hex_after = after.map(|a| a.to_string());
        let (p1, p2) = match &hex_after {
            Some(h) => (&h[0..2], &h[2..4]),
            None => ("", ""),
        };
        let sorted_dirs = |dir: &Path| -> io::Result<Vec<(String, PathBuf)>> {
            let mut dirs: Vec<(String, PathBuf)> = fs::read_dir(dir)?
                .filter_map(Result::ok)
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
                .filter(|(n, _)| n.len() == 2 && n.bytes().all(|b| b.is_ascii_hexdigit()))
                .collect();
            dirs.sort();
            Ok(dirs)
        };
        let mut out = Vec::new();
        for (n1, d1) in sorted_dirs(&self.root)? {
            if n1.as_str() < p1 {
                continue;
            }
            for (n2, d2) in sorted_dirs(&d1)? {
                if n1.as_str() == p1 && n2.as_str() < p2 {
                    continue;
                }
                let mut ids: Vec<ChunkId> = fs::read_dir(&d2)?
                    .filter_map(Result::ok)
                    .filter_map(|e| e.file_name().to_str().and_then(|n| n.parse().ok()))
                    .filter(|id| after.is_none_or(|a| id > a))
                    .collect();
                ids.sort();
                out.extend(ids);
                if out.len() >= want {
                    out.truncate(want);
                    return Ok(out);
                }
            }
        }
        Ok(out)
    }

    /// Relit le chunk (isolé ou en pack) et recalcule son hash.
    pub fn verify(&self, id: &ChunkId) -> Result<Integrity, StorageError> {
        match fs::read(self.path_of(id)) {
            Ok(bytes) if id.matches(&bytes) => return Ok(Integrity::Intact),
            Ok(_) => return Ok(Integrity::Corrupted),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        match self.read_packed(id) {
            Ok(Some(bytes)) if id.matches(&bytes) => Ok(Integrity::Intact),
            Ok(Some(_)) => Ok(Integrity::Corrupted),
            Ok(None) => Ok(Integrity::Missing),
            // Un pack tronqué ou illisible: ce chunk-là est perdu.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(Integrity::Corrupted),
            Err(e) => Err(e.into()),
        }
    }

    /// Regroupe les petits chunks isolés en packs, puis compacte les packs trop morts.
    ///
    /// `budget(octets)` est appelé avant chaque lecture de chunk: renvoyer `false` arrête la
    /// passe proprement (ce qui est déjà regroupé le reste).
    pub fn pack(
        &self,
        options: &PackOptions,
        mut budget: impl FnMut(u64) -> bool,
    ) -> Result<PackReport, StorageError> {
        let mut report = PackReport::default();
        let now = SystemTime::now();
        let mut candidates: Vec<ChunkInfo> = self
            .scan_loose()?
            .into_iter()
            .filter(|c| c.size <= options.max_chunk_bytes)
            .filter(|c| {
                c.modified
                    .and_then(|m| now.duration_since(m).ok())
                    .is_some_and(|age| age >= options.min_age)
            })
            .collect();
        candidates.sort_by_key(|c| c.modified);

        let mut batch: Vec<(ChunkId, Vec<u8>)> = Vec::new();
        let mut batch_bytes = 0u64;
        let mut stopped = false;
        let mut candidates = candidates.into_iter().peekable();
        while candidates.peek().is_some() || !batch.is_empty() {
            while let Some(c) = candidates.peek().copied() {
                if batch_bytes >= options.target_pack_bytes {
                    break;
                }
                candidates.next();
                if !budget(c.size) {
                    stopped = true;
                    break;
                }
                match fs::read(self.path_of(&c.id)) {
                    Ok(bytes) if c.id.matches(&bytes) => {
                        batch_bytes += bytes.len() as u64 + RECORD_HEADER;
                        batch.push((c.id, bytes));
                    }
                    Ok(_) => report.skipped_corrupt += 1,
                    Err(_) => {} // supprimé entre-temps
                }
            }
            // Un pack minuscule ne vaut pas la peine (sauf s'il termine un lot plein).
            let worthwhile = batch.len() >= 16 || batch_bytes >= 1024 * 1024;
            if worthwhile {
                let committed = self.commit_batch(std::mem::take(&mut batch), &mut report)?;
                batch_bytes = 0;
                let _ = committed;
            } else {
                batch.clear();
                batch_bytes = 0;
            }
            if stopped {
                break;
            }
        }

        if !stopped {
            self.compact(options, &mut budget, &mut report)?;
        }
        Ok(report)
    }

    /// Écrit un pack, puis range ses chunks dans l'index et supprime les fichiers isolés.
    fn commit_batch(
        &self,
        batch: Vec<(ChunkId, Vec<u8>)>,
        report: &mut PackReport,
    ) -> Result<usize, StorageError> {
        let pack_dir = self.root.join("packs");
        let (name, file_len, placed) = pack::write_pack(&pack_dir, &self.root.join("tmp"), &batch)?;
        // Sous le verrou: un chunk supprimé pendant l'écriture ne doit pas ressusciter.
        let mut packs = self.packs_mut();
        let keep: Vec<(ChunkId, u64, u32)> = placed
            .into_iter()
            .filter(|(id, _, _)| self.path_of(id).is_file() && !packs.entries.contains_key(id))
            .collect();
        if keep.is_empty() {
            let _ = fs::remove_file(pack_dir.join(format!("{name}.pack")));
            return Ok(0);
        }
        packs.add_pack(name, file_len, &keep)?;
        for (id, _, len) in &keep {
            let _ = fs::remove_file(self.path_of(id));
            report.chunks_packed += 1;
            report.bytes_packed += *len as u64;
        }
        drop(packs);
        report.packs_written += 1;
        Ok(keep.len())
    }

    /// Réécrit les packs dont la part vivante est trop faible.
    fn compact(
        &self,
        options: &PackOptions,
        budget: &mut impl FnMut(u64) -> bool,
        report: &mut PackReport,
    ) -> Result<(), StorageError> {
        let victims: Vec<u32> = {
            let packs = self.packs();
            packs
                .files
                .iter()
                .filter(|(_, f)| {
                    let body = f.file_len.saturating_sub(8).max(1);
                    (f.live_len as f64) / (body as f64) < options.compact_below
                })
                .map(|(p, _)| *p)
                .collect()
        };
        for pack_id in victims {
            let (old_path, old_len, live): (PathBuf, u64, Vec<(ChunkId, Loc)>) = {
                let packs = self.packs();
                let Some(path) = packs.pack_path(pack_id) else {
                    continue;
                };
                (
                    path,
                    packs.files[&pack_id].file_len,
                    packs
                        .entries
                        .iter()
                        .filter(|(_, l)| l.pack == pack_id)
                        .map(|(id, l)| (*id, *l))
                        .collect(),
                )
            };
            let mut records = Vec::with_capacity(live.len());
            for (id, loc) in &live {
                if !budget(loc.len as u64) {
                    return Ok(());
                }
                match pack::read_at(&old_path, loc.offset, loc.len as usize) {
                    Ok(bytes) if id.matches(&bytes) => records.push((*id, bytes)),
                    // Altéré dans le pack: on ne le recopie pas (la vérification le déclarera
                    // absent et le réparera).
                    _ => report.skipped_corrupt += 1,
                }
            }
            if records.is_empty() {
                self.packs_mut().drop_pack(pack_id);
                report.packs_compacted += 1;
                report.reclaimed_bytes += old_len;
                continue;
            }
            let pack_dir = self.root.join("packs");
            let (name, file_len, placed) =
                pack::write_pack(&pack_dir, &self.root.join("tmp"), &records)?;
            let mut packs = self.packs_mut();
            // Seuls les chunks encore en place dans l'ancien pack passent dans le nouveau.
            let keep: Vec<(ChunkId, u64, u32)> = placed
                .into_iter()
                .filter(|(id, _, _)| packs.entries.get(id).is_some_and(|l| l.pack == pack_id))
                .collect();
            for (id, _, _) in &keep {
                packs.entries.remove(id);
            }
            if keep.is_empty() {
                let _ = fs::remove_file(pack_dir.join(format!("{name}.pack")));
            } else {
                packs.add_pack(name, file_len, &keep)?;
            }
            packs.drop_pack(pack_id);
            report.packs_compacted += 1;
            report.reclaimed_bytes += old_len.saturating_sub(file_len);
        }
        Ok(())
    }

    fn path_of(&self, id: &ChunkId) -> PathBuf {
        let hex = id.to_string();
        self.root.join(&hex[0..2]).join(&hex[2..4]).join(hex)
    }
}

impl ChunkStore for FsChunkStore {
    fn put(&self, id: ChunkId, bytes: &[u8]) -> Result<bool, StorageError> {
        if !id.matches(bytes) {
            return Err(StorageError::HashMismatch(id));
        }
        let target = self.path_of(&id);
        if target.exists() || self.is_packed(&id) {
            return Ok(false);
        }
        let tmp = self
            .root
            .join("tmp")
            .join(hex::encode(random_bytes::<12>()));
        let write = || -> io::Result<()> {
            let mut file = create_new_private(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            create_private_dir(target.parent().expect("le chemin d'un chunk a un parent"))?;
            fs::rename(&tmp, &target)
        };
        if let Err(e) = write() {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(true)
    }

    fn get(&self, id: &ChunkId) -> Result<Vec<u8>, StorageError> {
        let bytes = match fs::read(self.path_of(id)) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => match self.read_packed(id) {
                Ok(Some(b)) => b,
                Ok(None) => return Err(StorageError::NotFound(*id)),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Err(StorageError::Corrupted(*id))
                }
                Err(e) => return Err(e.into()),
            },
            Err(e) => return Err(e.into()),
        };
        if !id.matches(&bytes) {
            return Err(StorageError::Corrupted(*id));
        }
        Ok(bytes)
    }

    fn has(&self, id: &ChunkId) -> Result<bool, StorageError> {
        Ok(self.path_of(id).is_file() || self.is_packed(id))
    }

    fn delete(&self, id: &ChunkId) -> Result<bool, StorageError> {
        // Sous le verrou des packs: ne se croise pas avec un regroupement en cours.
        let mut packs = self.packs_mut();
        let loose = match fs::remove_file(self.path_of(id)) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        let packed = packs.remove(id);
        Ok(loose || packed)
    }

    fn ids(&self) -> Result<Vec<ChunkId>, StorageError> {
        Ok(self.scan()?.into_iter().map(|c| c.id).collect())
    }
}

fn read_dirs(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            out.push(entry.path());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn satisfies_the_conformance_suite() {
        let dir = tempfile::tempdir().unwrap();
        amana_storage::conformance_suite(&FsChunkStore::open(dir.path()).unwrap());
    }

    #[test]
    fn scan_and_verify_see_damage_without_the_chunk_being_read_by_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let a = store.put_bytes(b"alpha alpha alpha").unwrap();
        let b = store.put_bytes(b"beta beta").unwrap();
        let c = store.put_bytes(b"gamma").unwrap();
        let scan = store.scan().unwrap();
        assert_eq!(scan.len(), 3);
        assert!(scan.windows(2).all(|w| w[0].id < w[1].id), "trié");
        assert_eq!(scan.iter().find(|i| i.id == a).unwrap().size, 17);
        assert!(scan.iter().all(|i| i.modified.is_some()));
        assert_eq!(store.verify(&a).unwrap(), Integrity::Intact);

        // Un octet retourné sur le disque, un fichier supprimé.
        let hex = b.to_string();
        let path = dir.path().join(&hex[0..2]).join(&hex[2..4]).join(&hex);
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 1;
        fs::write(&path, bytes).unwrap();
        store.delete(&c).unwrap();
        assert_eq!(store.verify(&b).unwrap(), Integrity::Corrupted);
        assert_eq!(store.verify(&c).unwrap(), Integrity::Missing);
        assert_eq!(store.scan().unwrap().len(), 2, "le chunk abîmé reste listé");
    }

    #[test]
    fn touch_refreshes_the_date_only_when_it_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let id = store.put_bytes(b"un chunk").unwrap();
        let modified = |s: &FsChunkStore| s.scan().unwrap()[0].modified.unwrap();
        // Vieillit le fichier de 2 heures.
        let past = SystemTime::now() - Duration::from_secs(7200);
        let hex = id.to_string();
        let path = dir.path().join(&hex[0..2]).join(&hex[2..4]).join(&hex);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(past)
            .unwrap();

        store.set_touch_granularity(Duration::from_secs(3600 * 24));
        store.touch(&id); // moins de 24 h d'écart: on n'écrit pas
        assert!(modified(&store) <= past + Duration::from_secs(1));

        store.set_touch_granularity(Duration::from_secs(300));
        store.touch(&id); // 2 h d'écart: rafraîchi
        let fresh = modified(&store);
        assert!(SystemTime::now().duration_since(fresh).unwrap() < Duration::from_secs(60));

        store.touch(&ChunkId::of(b"absent")); // sans effet, sans erreur
        assert_eq!(store.get(&id).unwrap(), b"un chunk");
    }

    #[test]
    fn ranges_are_read_without_loading_the_whole_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let data: Vec<u8> = (0..=255u8).cycle().take(10_000).collect();
        let id = store.put_bytes(&data).unwrap();
        assert_eq!(
            store.read_range(&id, 0, 100).unwrap().unwrap(),
            (10_000, data[..100].to_vec())
        );
        assert_eq!(
            store.read_range(&id, 9_900, 500).unwrap().unwrap().1,
            data[9_900..].to_vec()
        );
        // Au-delà de la fin: morceau vide, pas d'erreur.
        assert_eq!(
            store.read_range(&id, 20_000, 10).unwrap().unwrap(),
            (10_000, vec![])
        );
        assert!(store
            .read_range(&ChunkId::of(b"absent"), 0, 10)
            .unwrap()
            .is_none());
    }

    #[test]
    fn total_bytes_counts_every_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        assert_eq!(store.total_bytes().unwrap(), 0);
        store.put_bytes(&[1u8; 100]).unwrap();
        store.put_bytes(&[2u8; 250]).unwrap();
        store.put_bytes(&[2u8; 250]).unwrap(); // doublon
        assert_eq!(store.total_bytes().unwrap(), 350);
    }

    #[test]
    fn data_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let id = FsChunkStore::open(dir.path())
            .unwrap()
            .put_bytes(b"persistant")
            .unwrap();
        let reopened = FsChunkStore::open(dir.path()).unwrap();
        assert_eq!(reopened.get(&id).unwrap(), b"persistant");
    }

    #[test]
    fn bit_rot_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let id = store.put_bytes(b"intact").unwrap();
        fs::write(store.path_of(&id), b"altere").unwrap();
        assert!(matches!(store.get(&id), Err(StorageError::Corrupted(_))));
    }

    #[test]
    fn no_temporary_files_are_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        store.put_bytes(b"a").unwrap();
        let _ = store.put(ChunkId::of(b"x"), b"y");
        assert_eq!(fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn directories_are_private_too() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("chunks");
        let store = FsChunkStore::open(&root).unwrap();
        let id = store.put_bytes(b"x").unwrap();
        let mut dirs = vec![root.clone(), root.join("tmp")];
        let mut p = store.path_of(&id);
        while p.pop() && p != root {
            dirs.push(p.clone());
        }
        assert!(dirs.len() >= 4);
        for d in dirs {
            let mode = fs::metadata(&d).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{} est ouvert aux autres", d.display());
        }
    }

    #[cfg(unix)]
    #[test]
    fn chunk_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = FsChunkStore::open(dir.path()).unwrap();
        let id = store.put_bytes(b"prive").unwrap();
        let mode = fs::metadata(store.path_of(&id))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }
}

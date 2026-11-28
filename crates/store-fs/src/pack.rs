//! Fichiers pack: regrouper les petits chunks.
//!
//! Un chunk par fichier coûte cher quand les chunks sont petits (dossiers, fins de fichiers,
//! petits fichiers): un inode et au moins un bloc de disque chacun, des millions d'entrées de
//! répertoire. Un **pack** est un fichier qui contient beaucoup de petits chunks à la suite.
//!
//! ```text
//! racine/packs/<nom>.pack   "AMNPACK1", puis des enregistrements: id (32) | longueur u32 | octets
//! racine/packs/<nom>.idx    "AMNPIDX1", nombre u32, puis (id 32 | position u64 | longueur u32)…
//! ```
//!
//! - Le pack est **immuable** une fois écrit. L'index (`.idx`) dit quels enregistrements sont
//!   vivants. S'il manque ou ne colle pas au pack, il est reconstruit en relisant le pack.
//! - Supprimer un chunk d'un pack ne réécrit pas le pack: l'entrée sort de l'index (en mémoire
//!   tout de suite, sur disque au prochain `flush`). L'espace n'est rendu que lorsqu'un pack est
//!   **compacté** (réécrit sans ses morts).
//! - Le hash de chaque chunk est revérifié à chaque lecture, comme pour un chunk isolé: un pack
//!   abîmé ne peut pas rendre de mauvais octets.

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use amana_crypto::random_bytes;

use crate::private::{create_new_private, create_private_dir};

use amana_storage::ChunkId;

const PACK_MAGIC: &[u8; 8] = b"AMNPACK1";
const IDX_MAGIC: &[u8; 8] = b"AMNPIDX1";
/// En-tête d'un enregistrement: identifiant (32) + longueur (4).
pub(crate) const RECORD_HEADER: u64 = 36;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Loc {
    pub(crate) pack: u32,
    /// Position des octets du chunk dans le fichier pack.
    pub(crate) offset: u64,
    pub(crate) len: u32,
}

#[derive(Debug)]
pub(crate) struct PackFile {
    pub(crate) name: String,
    /// Taille du fichier `.pack`.
    pub(crate) file_len: u64,
    /// Octets (en-têtes compris) des enregistrements vivants.
    pub(crate) live_len: u64,
    pub(crate) modified: SystemTime,
    pub(crate) dirty: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Packs {
    pub(crate) dir: PathBuf,
    /// Triés par identifiant: les pages de `ids_after` se lisent sans tout parcourir.
    pub(crate) entries: BTreeMap<ChunkId, Loc>,
    pub(crate) files: HashMap<u32, PackFile>,
    next: u32,
    /// Dernière utilisation des chunks rangés en pack (en mémoire seulement).
    pub(crate) touched: HashMap<ChunkId, SystemTime>,
}

impl Packs {
    pub(crate) fn open(dir: PathBuf) -> io::Result<Self> {
        create_private_dir(&dir)?;
        let mut packs = Packs {
            dir: dir.clone(),
            ..Packs::default()
        };
        let mut names: Vec<String> = fs::read_dir(&dir)?
            .filter_map(Result::ok)
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".pack"))
                    .map(str::to_string)
            })
            .collect();
        names.sort();
        for name in names {
            let pack_path = dir.join(format!("{name}.pack"));
            let file_len = fs::metadata(&pack_path)?.len();
            let records = match read_idx(&dir.join(format!("{name}.idx")), file_len) {
                Some(r) => r,
                None => {
                    let r = scan_pack(&pack_path)?;
                    let _ = write_idx(&dir, &name, &r);
                    r
                }
            };
            packs.register(name, file_len, &records, modified_of(&pack_path));
        }
        // Index sans pack: restes d'un compactage interrompu.
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.flatten() {
                let n = e.file_name();
                let Some(stem) = n.to_str().and_then(|n| n.strip_suffix(".idx")) else {
                    continue;
                };
                if !dir.join(format!("{stem}.pack")).exists() {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        Ok(packs)
    }

    fn register(
        &mut self,
        name: String,
        file_len: u64,
        records: &[(ChunkId, u64, u32)],
        modified: SystemTime,
    ) -> u32 {
        let pack = self.next;
        self.next += 1;
        let mut live_len = 0;
        for (id, offset, len) in records {
            // Un chunk présent dans deux packs (compactage interrompu): le premier gagne.
            if self.entries.contains_key(id) {
                continue;
            }
            self.entries.insert(
                *id,
                Loc {
                    pack,
                    offset: *offset,
                    len: *len,
                },
            );
            live_len += RECORD_HEADER + *len as u64;
        }
        self.files.insert(
            pack,
            PackFile {
                name,
                file_len,
                live_len,
                modified,
                dirty: false,
            },
        );
        pack
    }

    pub(crate) fn pack_path(&self, pack: u32) -> Option<PathBuf> {
        self.files
            .get(&pack)
            .map(|f| self.dir.join(format!("{}.pack", f.name)))
    }

    /// Retire un chunk de l'index (les octets restent dans le pack jusqu'au compactage).
    pub(crate) fn remove(&mut self, id: &ChunkId) -> bool {
        self.touched.remove(id);
        let Some(loc) = self.entries.remove(id) else {
            return false;
        };
        if let Some(f) = self.files.get_mut(&loc.pack) {
            f.live_len = f.live_len.saturating_sub(RECORD_HEADER + loc.len as u64);
            f.dirty = true;
        }
        true
    }

    /// Ajoute un pack écrit, avec les entrées retenues.
    pub(crate) fn add_pack(
        &mut self,
        name: String,
        file_len: u64,
        records: &[(ChunkId, u64, u32)],
    ) -> io::Result<u32> {
        write_idx(&self.dir, &name, records)?;
        let modified = modified_of(&self.dir.join(format!("{name}.pack")));
        Ok(self.register(name, file_len, records, modified))
    }

    /// Enregistre sur disque l'index des packs dont des chunks ont été supprimés.
    pub(crate) fn flush(&mut self) {
        let dirty: Vec<u32> = self
            .files
            .iter()
            .filter(|(_, f)| f.dirty)
            .map(|(p, _)| *p)
            .collect();
        for pack in dirty {
            let records: Vec<(ChunkId, u64, u32)> = self
                .entries
                .iter()
                .filter(|(_, l)| l.pack == pack)
                .map(|(id, l)| (*id, l.offset, l.len))
                .collect();
            let name = self.files[&pack].name.clone();
            if write_idx(&self.dir, &name, &records).is_ok() {
                if let Some(f) = self.files.get_mut(&pack) {
                    f.dirty = false;
                }
            }
        }
    }

    pub(crate) fn drop_pack(&mut self, pack: u32) {
        if let Some(f) = self.files.remove(&pack) {
            let _ = fs::remove_file(self.dir.join(format!("{}.pack", f.name)));
            let _ = fs::remove_file(self.dir.join(format!("{}.idx", f.name)));
        }
    }
}

fn modified_of(path: &Path) -> SystemTime {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or_else(|_| SystemTime::now())
}

/// Un pack écrit: son nom, sa taille, et la position de chaque enregistrement.
pub(crate) type WrittenPack = (String, u64, Vec<(ChunkId, u64, u32)>);

/// Écrit un pack (données seulement) dans `dir`, de façon atomique. Renvoie son nom, sa taille et
/// la position de chaque enregistrement. L'index est écrit séparément (`Packs::add_pack`).
pub(crate) fn write_pack(
    dir: &Path,
    tmp: &Path,
    records: &[(ChunkId, Vec<u8>)],
) -> io::Result<WrittenPack> {
    let name = format!("pk-{}", hex::encode(random_bytes::<8>()));
    let tmp_path = tmp.join(format!("{name}.part"));
    let mut file = create_new_private(&tmp_path)?;
    let result = (|| {
        file.write_all(PACK_MAGIC)?;
        let mut offset = PACK_MAGIC.len() as u64;
        let mut placed = Vec::with_capacity(records.len());
        for (id, bytes) in records {
            file.write_all(id.hash().as_bytes())?;
            file.write_all(&(bytes.len() as u32).to_le_bytes())?;
            file.write_all(bytes)?;
            placed.push((*id, offset + RECORD_HEADER, bytes.len() as u32));
            offset += RECORD_HEADER + bytes.len() as u64;
        }
        file.sync_all()?;
        fs::rename(&tmp_path, dir.join(format!("{name}.pack")))?;
        Ok((name.clone(), offset, placed))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

pub(crate) fn write_idx(dir: &Path, name: &str, records: &[(ChunkId, u64, u32)]) -> io::Result<()> {
    let tmp = dir.join(format!("{name}.idx.tmp"));
    let mut out = Vec::with_capacity(12 + records.len() * 44);
    out.extend_from_slice(IDX_MAGIC);
    out.extend_from_slice(&(records.len() as u32).to_le_bytes());
    for (id, offset, len) in records {
        out.extend_from_slice(id.hash().as_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
    let _ = fs::remove_file(&tmp);
    let mut file = create_new_private(&tmp)?;
    file.write_all(&out)?;
    file.sync_all()?;
    fs::rename(&tmp, dir.join(format!("{name}.idx")))
}

/// Relit un index; `None` s'il manque, est illisible ou sort du pack.
fn read_idx(path: &Path, pack_len: u64) -> Option<Vec<(ChunkId, u64, u32)>> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() < 12 || &bytes[..8] != IDX_MAGIC {
        return None;
    }
    let count = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
    if bytes.len() != 12 + count * 44 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    #[allow(clippy::chunks_exact_to_as_chunks)]
    // taille de pas lisible, enregistrements de 44 octets
    for rec in bytes[12..].chunks_exact(44) {
        let hash = amana_crypto::Hash::from_bytes(rec[..32].try_into().ok()?);
        let offset = u64::from_le_bytes(rec[32..40].try_into().ok()?);
        let len = u32::from_le_bytes(rec[40..44].try_into().ok()?);
        let end = offset.checked_add(len as u64)?;
        if offset < PACK_MAGIC.len() as u64 + RECORD_HEADER || end > pack_len {
            return None;
        }
        out.push((ChunkId::from_hash(hash), offset, len));
    }
    Some(out)
}

/// Reconstruit la liste des enregistrements en relisant le pack (les incomplets sont ignorés).
pub(crate) fn scan_pack(path: &Path) -> io::Result<Vec<(ChunkId, u64, u32)>> {
    let mut file = File::open(path)?;
    let total = file.metadata()?.len();
    let mut magic = [0u8; 8];
    if file.read_exact(&mut magic).is_err() || &magic != PACK_MAGIC {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut offset = PACK_MAGIC.len() as u64;
    while offset + RECORD_HEADER <= total {
        let mut header = [0u8; RECORD_HEADER as usize];
        file.read_exact(&mut header)?;
        let hash = amana_crypto::Hash::from_bytes(header[..32].try_into().expect("32 octets"));
        let len = u32::from_le_bytes(header[32..36].try_into().expect("4 octets"));
        let data = offset + RECORD_HEADER;
        if data + len as u64 > total {
            break;
        }
        out.push((ChunkId::from_hash(hash), data, len));
        offset = data + len as u64;
        file.seek(SeekFrom::Start(offset))?;
    }
    Ok(out)
}

/// Lit `len` octets à `offset` dans un pack.
pub(crate) fn read_at(path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0u8; len];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

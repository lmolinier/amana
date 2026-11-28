//! Couche application de Library: les cas d'usage (ajouter, lire, lister, supprimer…).
//!
//! `Library` orchestre le domaine (espaces, manifests, heads) à travers des ports
//! (`ChunkStore`, `HeadStore`, `Clock`). Il ne contient aucune entrée-sortie propre.

use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    sync::Arc,
};

use amana_crypto::{aead, Hash, Hasher, SymmetricKey};
use amana_identity::{MemberId, MemberIdentity};
use amana_shared_kernel::{canonical, Clock, Timestamp};
use amana_storage::{ChunkId, ChunkStore, StorageError};
use fastcdc::v2020::{
    StreamCDC, AVERAGE_MAX, AVERAGE_MIN, MAXIMUM_MAX, MAXIMUM_MIN, MINIMUM_MAX, MINIMUM_MIN,
};

use crate::{
    manifest::{ChunkRef, Directory, FileRecord, Node},
    Head, HeadBody, HeadStore, LibraryError, Space, SpacePath,
};

const KIND_DIRECTORY: &[u8] = b"amana/v1/directory";
const CHUNK_AAD: &[u8] = b"amana/v1/chunk";

/// Paramètres du découpage par contenu (FastCDC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkingConfig {
    min: usize,
    avg: usize,
    max: usize,
}

impl ChunkingConfig {
    pub fn new(min: usize, avg: usize, max: usize) -> Result<Self, LibraryError> {
        let valid = (MINIMUM_MIN..=MINIMUM_MAX).contains(&min)
            && (AVERAGE_MIN..=AVERAGE_MAX).contains(&avg)
            && (MAXIMUM_MIN..=MAXIMUM_MAX).contains(&max)
            && min <= avg
            && avg <= max;
        if valid {
            Ok(Self { min, avg, max })
        } else {
            Err(LibraryError::InvalidChunking)
        }
    }
}

impl Default for ChunkingConfig {
    /// 256 Kio minimum, 1 Mio en moyenne, 4 Mio maximum.
    fn default() -> Self {
        Self {
            min: 256 * 1024,
            avg: 1024 * 1024,
            max: 4 * 1024 * 1024,
        }
    }
}

/// Résumé d'un fichier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInfo {
    pub size: u64,
    pub content_hash: Hash,
    pub chunk_count: usize,
    pub modified: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

/// Entrée listée dans un dossier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryInfo {
    pub name: String,
    pub kind: EntryKind,
    /// Taille, pour un fichier.
    pub size: Option<u64>,
    pub modified: Option<Timestamp>,
}

/// Une version de l'espace, telle que l'historique la présente.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadInfo {
    /// Identifiant de la version (à passer à `read_file_at`).
    pub version: Hash,
    pub seq: u64,
    pub timestamp: Timestamp,
    pub author: MemberId,
}

/// Service applicatif de la bibliothèque.
pub struct Library {
    chunks: Arc<dyn ChunkStore>,
    heads: Arc<dyn HeadStore>,
    clock: Arc<dyn Clock>,
    chunking: ChunkingConfig,
}

impl Library {
    pub fn new(
        chunks: Arc<dyn ChunkStore>,
        heads: Arc<dyn HeadStore>,
        clock: Arc<dyn Clock>,
        chunking: ChunkingConfig,
    ) -> Self {
        Self {
            chunks,
            heads,
            clock,
            chunking,
        }
    }

    // ----- Écriture -------------------------------------------------------------------

    /// Ajoute ou remplace un fichier. Publie une nouvelle version de l'espace.
    ///
    /// Les blocs identiques à ceux de la version précédente du même fichier ne sont ni
    /// rechiffrés ni renvoyés: une petite modification coûte un ou deux chunks.
    pub fn add_file(
        &self,
        space: &Space,
        author: &MemberIdentity,
        path: &str,
        source: impl Read,
    ) -> Result<FileInfo, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        ensure_owner(space, author)?;

        let latest = self.latest_verified(space)?;
        let root = latest.as_ref().map(|h| h.body.root);
        let previous = match root {
            Some(root) => match self.lookup(space, &root, parsed.components()) {
                Ok(Node::File(record)) => Some(record),
                _ => None,
            },
            None => None,
        };

        let record = self.ingest(source, previous.as_ref())?;
        let info = file_info(&record);
        let new_root = self.set_node(space, root, parsed.components(), Some(Node::File(record)))?;
        self.commit(space, author, latest.as_ref(), new_root)?;
        Ok(info)
    }

    /// Supprime un fichier ou un dossier (avec son contenu). L'ancienne version reste
    /// lisible dans l'historique. Les chunks ne sont pas supprimés (nettoyage ultérieur).
    pub fn remove(
        &self,
        space: &Space,
        author: &MemberIdentity,
        path: &str,
    ) -> Result<(), LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        ensure_owner(space, author)?;

        let latest = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        let new_root = self.set_node(space, Some(latest.body.root), parsed.components(), None)?;
        self.commit(space, author, Some(&latest), new_root)
    }

    /// Re-chiffre tous les dossiers avec la clé courante et publie une nouvelle version.
    ///
    /// À appeler après [`Space::revoke_reader`]. Les dossiers contiennent les clés des
    /// chunks: tant qu'ils restent chiffrés avec l'ancienne époque, un lecteur retiré
    /// (ou un nouveau lecteur sans l'historique) ne s'y retrouve pas. Coût proportionnel au
    /// nombre de dossiers, pas à la taille des données.
    pub fn reseal_tree(&self, space: &Space, author: &MemberIdentity) -> Result<(), LibraryError> {
        ensure_owner(space, author)?;
        let Some(latest) = self.latest_verified(space)? else {
            return Ok(());
        };
        let new_root = self.reseal_dir(space, &latest.body.root)?;
        self.commit(space, author, Some(&latest), new_root)
    }

    fn reseal_dir(&self, space: &Space, id: &ChunkId) -> Result<ChunkId, LibraryError> {
        let mut dir = self.load_dir(space, id)?;
        for node in dir.entries.values_mut() {
            if let Node::Dir(child) = node {
                *child = self.reseal_dir(space, child)?;
            }
        }
        self.store_dir(space, &dir)
    }

    // ----- Lecture --------------------------------------------------------------------

    /// Écrit le contenu d'un fichier (dernière version) dans `out`.
    pub fn read_file(
        &self,
        space: &Space,
        path: &str,
        out: &mut dyn Write,
    ) -> Result<FileInfo, LibraryError> {
        let head = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        self.read_at_root(space, &head.body.root, path, out)
    }

    /// Écrit le contenu d'un fichier tel qu'il était à une version donnée.
    pub fn read_file_at(
        &self,
        space: &Space,
        version: &Hash,
        path: &str,
        out: &mut dyn Write,
    ) -> Result<FileInfo, LibraryError> {
        let head = self
            .heads
            .get(&space.id(), version)?
            .ok_or_else(|| LibraryError::NotFound("version".into()))?;
        self.verify_head(space, &head)?;
        self.read_at_root(space, &head.body.root, path, out)
    }

    /// Liste un dossier (`""` pour la racine). Un espace encore vide est un dossier vide.
    pub fn list(&self, space: &Space, path: &str) -> Result<Vec<EntryInfo>, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        let Some(head) = self.latest_verified(space)? else {
            return if parsed.is_root() {
                Ok(Vec::new())
            } else {
                Err(LibraryError::NotFound(path.to_string()))
            };
        };
        let dir = if parsed.is_root() {
            self.load_dir(space, &head.body.root)?
        } else {
            match self.lookup(space, &head.body.root, parsed.components())? {
                Node::Dir(id) => self.load_dir(space, &id)?,
                Node::File(_) => return Err(LibraryError::NotADirectory(path.to_string())),
            }
        };
        Ok(dir
            .entries
            .iter()
            .map(|(name, node)| match node {
                Node::File(r) => EntryInfo {
                    name: name.clone(),
                    kind: EntryKind::File,
                    size: Some(r.size),
                    modified: Some(r.modified),
                },
                Node::Dir(_) => EntryInfo {
                    name: name.clone(),
                    kind: EntryKind::Directory,
                    size: None,
                    modified: None,
                },
            })
            .collect())
    }

    /// Informations sur un fichier, sans le lire.
    pub fn stat(&self, space: &Space, path: &str) -> Result<FileInfo, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        let head = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        match self.lookup(space, &head.body.root, parsed.components())? {
            Node::File(record) => Ok(file_info(&record)),
            Node::Dir(_) => Err(LibraryError::NotAFile(path.to_string())),
        }
    }

    /// Chunks d'un fichier (dernière version), dans l'ordre. Sert à les précharger en parallèle.
    pub fn file_chunks(&self, space: &Space, path: &str) -> Result<Vec<ChunkId>, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        let head = self
            .latest_verified(space)?
            .ok_or_else(|| LibraryError::NotFound(path.to_string()))?;
        match self.lookup(space, &head.body.root, parsed.components())? {
            Node::File(record) => Ok(record.chunks.iter().map(|c| c.id).collect()),
            Node::Dir(_) => Err(LibraryError::NotAFile(path.to_string())),
        }
    }

    /// Tous les objets (dossiers et chunks de données) atteignables depuis la dernière version,
    /// ou depuis **toutes** les versions (`all_versions`), sans doublon.
    ///
    /// C'est ce que l'on réplique chez un hébergeur ou que l'on télécharge pour garder une copie
    /// locale. Les versions dont les dossiers sont chiffrés avec une époque de clé que l'on ne
    /// possède pas sont comptées par leur seul dossier racine.
    pub fn reachable_chunks(
        &self,
        space: &Space,
        all_versions: bool,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        self.reachable_inner(space, all_versions, false)
    }

    /// Comme [`Library::reachable_chunks`], mais un dossier absent du stockage est traité comme une
    /// feuille au lieu d'être une erreur. Pour un espace lu à la demande, dont le cache local est
    /// incomplet par nature.
    pub fn reachable_chunks_lenient(
        &self,
        space: &Space,
        all_versions: bool,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        self.reachable_inner(space, all_versions, true)
    }

    fn reachable_inner(
        &self,
        space: &Space,
        all_versions: bool,
        lenient: bool,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        let heads: Vec<Head> = if all_versions {
            self.heads.history(&space.id())?
        } else {
            self.latest_verified(space)?.into_iter().collect()
        };
        self.reachable_chunks_of(space, &heads, lenient)
    }

    /// Chunks atteignables depuis ces versions-là seulement (par exemple celles que la politique
    /// de rétention conserve). Voir [`Library::reachable_chunks_lenient`] pour `lenient`.
    pub fn reachable_chunks_of(
        &self,
        space: &Space,
        heads: &[Head],
        lenient: bool,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for head in heads {
            self.verify_head(space, head)?;
            self.collect_reachable(space, &head.body.root, lenient, &mut seen, &mut out)?;
        }
        Ok(out)
    }

    fn collect_reachable(
        &self,
        space: &Space,
        dir_id: &ChunkId,
        lenient: bool,
        seen: &mut HashSet<ChunkId>,
        out: &mut Vec<ChunkId>,
    ) -> Result<(), LibraryError> {
        if !seen.insert(*dir_id) {
            return Ok(());
        }
        out.push(*dir_id);
        let dir = match self.load_dir(space, dir_id) {
            Ok(dir) => dir,
            Err(LibraryError::MissingKey(_)) => return Ok(()),
            Err(LibraryError::Storage(StorageError::NotFound(_))) if lenient => return Ok(()),
            Err(e) => return Err(e),
        };
        for node in dir.entries.values() {
            match node {
                Node::Dir(child) => self.collect_reachable(space, child, lenient, seen, out)?,
                Node::File(record) => {
                    for chunk in &record.chunks {
                        if seen.insert(chunk.id) {
                            out.push(chunk.id);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Historique des versions, de la plus ancienne à la plus récente.
    pub fn history(&self, space: &Space) -> Result<Vec<HeadInfo>, LibraryError> {
        let mut out = Vec::new();
        for head in self.heads.history(&space.id())? {
            self.verify_head(space, &head)?;
            out.push(HeadInfo {
                version: head.hash(),
                seq: head.body.seq,
                timestamp: head.body.timestamp,
                author: head.body.author,
            });
        }
        Ok(out)
    }

    // ----- Détails: fichiers ----------------------------------------------------------

    fn ingest(
        &self,
        source: impl Read,
        previous: Option<&FileRecord>,
    ) -> Result<FileRecord, LibraryError> {
        let mut known: HashMap<Hash, ChunkRef> = previous
            .map(|r| r.chunks.iter().map(|c| (c.plain_hash, c.clone())).collect())
            .unwrap_or_default();
        let mut chunks = Vec::new();
        let mut total: u64 = 0;
        let mut hasher = Hasher::new();

        let cdc = StreamCDC::new(
            source,
            self.chunking.min,
            self.chunking.avg,
            self.chunking.max,
        );
        for item in cdc {
            let data = item
                .map_err(|e| match e {
                    fastcdc::v2020::Error::IoError(io) => LibraryError::Io(io),
                    other => LibraryError::Corrupted(other.to_string()),
                })?
                .data;
            hasher.update(&data);
            total += data.len() as u64;
            let plain_hash = Hash::of(&data);

            if let Some(existing) = known.get(&plain_hash) {
                if self.chunks.has(&existing.id)? {
                    chunks.push(existing.clone());
                    continue;
                }
            }
            let key = SymmetricKey::generate();
            let sealed = aead::seal(&key, &data, CHUNK_AAD);
            let id = ChunkId::of(&sealed);
            self.chunks.put(id, &sealed)?;
            let chunk = ChunkRef {
                id,
                key,
                plain_len: u32::try_from(data.len()).map_err(|_| LibraryError::InvalidChunking)?,
                plain_hash,
            };
            known.insert(plain_hash, chunk.clone());
            chunks.push(chunk);
        }
        Ok(FileRecord {
            size: total,
            modified: self.clock.now(),
            content_hash: hasher.finalize(),
            chunks,
        })
    }

    fn read_at_root(
        &self,
        space: &Space,
        root: &ChunkId,
        path: &str,
        out: &mut dyn Write,
    ) -> Result<FileInfo, LibraryError> {
        let parsed = SpacePath::parse(path)?;
        parsed.require_entry(path)?;
        let record = match self.lookup(space, root, parsed.components())? {
            Node::File(r) => r,
            Node::Dir(_) => return Err(LibraryError::NotAFile(path.to_string())),
        };

        let mut hasher = Hasher::new();
        let mut written: u64 = 0;
        for chunk in &record.chunks {
            let sealed = self.chunks.get(&chunk.id)?;
            let plain = aead::open(&chunk.key, &sealed, CHUNK_AAD)?;
            if plain.len() != chunk.plain_len as usize || Hash::of(&plain) != chunk.plain_hash {
                return Err(LibraryError::Corrupted(format!("chunk {}", chunk.id)));
            }
            hasher.update(&plain);
            out.write_all(&plain)?;
            written += plain.len() as u64;
        }
        if written != record.size || hasher.finalize() != record.content_hash {
            return Err(LibraryError::Corrupted(format!("fichier {path}")));
        }
        Ok(file_info(&record))
    }

    // ----- Détails: arbre de dossiers -------------------------------------------------

    /// Retrouve un nœud depuis un dossier racine.
    fn lookup(
        &self,
        space: &Space,
        root: &ChunkId,
        components: &[String],
    ) -> Result<Node, LibraryError> {
        let mut dir_id = *root;
        let mut walked = String::new();
        for (i, name) in components.iter().enumerate() {
            let dir = self.load_dir(space, &dir_id)?;
            if !walked.is_empty() {
                walked.push('/');
            }
            walked.push_str(name);
            let node = dir
                .entries
                .get(name)
                .cloned()
                .ok_or_else(|| LibraryError::NotFound(walked.clone()))?;
            if i + 1 == components.len() {
                return Ok(node);
            }
            match node {
                Node::Dir(id) => dir_id = id,
                Node::File(_) => return Err(LibraryError::NotADirectory(walked)),
            }
        }
        Ok(Node::Dir(dir_id))
    }

    /// Copie sur écriture: remplace (`Some`) ou retire (`None`) le nœud au bout du chemin,
    /// réécrit les dossiers traversés, et renvoie le nouvel identifiant du dossier de départ.
    fn set_node(
        &self,
        space: &Space,
        dir_id: Option<ChunkId>,
        components: &[String],
        node: Option<Node>,
    ) -> Result<ChunkId, LibraryError> {
        let mut dir = match dir_id {
            Some(id) => self.load_dir(space, &id)?,
            None => Directory::default(),
        };
        let (name, rest) = components
            .split_first()
            .expect("set_node reçoit au moins un composant");

        if rest.is_empty() {
            match node {
                Some(new_node) => {
                    if matches!(dir.entries.get(name), Some(Node::Dir(_))) {
                        return Err(LibraryError::IsADirectory(name.clone()));
                    }
                    dir.entries.insert(name.clone(), new_node);
                }
                None => {
                    if dir.entries.remove(name).is_none() {
                        return Err(LibraryError::NotFound(name.clone()));
                    }
                }
            }
        } else {
            let child = match dir.entries.get(name) {
                Some(Node::Dir(id)) => Some(*id),
                Some(Node::File(_)) => return Err(LibraryError::NotADirectory(name.clone())),
                None if node.is_none() => return Err(LibraryError::NotFound(name.clone())),
                None => None,
            };
            let new_child = self.set_node(space, child, rest, node)?;
            dir.entries.insert(name.clone(), Node::Dir(new_child));
        }
        self.store_dir(space, &dir)
    }

    fn load_dir(&self, space: &Space, id: &ChunkId) -> Result<Directory, LibraryError> {
        let bytes = self.chunks.get(id)?;
        let plain = space.open_object(KIND_DIRECTORY, &bytes)?;
        Ok(canonical::decode(&plain)?)
    }

    fn store_dir(&self, space: &Space, dir: &Directory) -> Result<ChunkId, LibraryError> {
        let plain = canonical::encode(dir)?;
        let sealed = space.seal_object(KIND_DIRECTORY, &plain);
        let id = ChunkId::of(&sealed);
        self.chunks.put(id, &sealed)?;
        Ok(id)
    }

    // ----- Détails: heads -------------------------------------------------------------

    fn verify_head(&self, space: &Space, head: &Head) -> Result<(), LibraryError> {
        if head.body.space != space.id() {
            return Err(LibraryError::WrongSpace);
        }
        head.verify()?;
        if head.body.author != space.owner() {
            return Err(LibraryError::InvalidHead);
        }
        Ok(())
    }

    fn latest_verified(&self, space: &Space) -> Result<Option<Head>, LibraryError> {
        match self.heads.latest(&space.id())? {
            Some(head) => {
                self.verify_head(space, &head)?;
                Ok(Some(head))
            }
            None => Ok(None),
        }
    }

    fn commit(
        &self,
        space: &Space,
        author: &MemberIdentity,
        previous: Option<&Head>,
        root: ChunkId,
    ) -> Result<(), LibraryError> {
        let body = HeadBody {
            space: space.id(),
            epoch: space.current_epoch(),
            seq: previous.map_or(0, |h| h.body.seq + 1),
            prev: previous.map(Head::hash),
            root,
            author: author.id(),
            timestamp: self.clock.now(),
        };
        let head = Head::sign(author, body)?;
        self.heads.append(&head)?;
        Ok(())
    }
}

fn ensure_owner(space: &Space, author: &MemberIdentity) -> Result<(), LibraryError> {
    if space.is_owned_by(&author.id()) {
        Ok(())
    } else {
        Err(LibraryError::NotOwner)
    }
}

fn file_info(record: &FileRecord) -> FileInfo {
    FileInfo {
        size: record.size,
        content_hash: record.content_hash,
        chunk_count: record.chunks.len(),
        modified: record.modified,
    }
}

use std::collections::BTreeMap;

use amana_crypto::{Hash, SymmetricKey};
use amana_shared_kernel::Timestamp;
use amana_storage::ChunkId;
use serde::{Deserialize, Serialize};

/// Référence à un chunk de données: où le trouver et comment le déchiffrer.
///
/// Les `ChunkRef` ne vivent que dans des objets chiffrés par la clé de l'espace: la clé
/// du chunk n'est jamais visible d'un hébergeur.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkRef {
    /// Hash des octets chiffrés (adresse dans le stockage).
    pub id: ChunkId,
    /// Clé de ce chunk uniquement.
    pub key: SymmetricKey,
    /// Taille du clair.
    pub plain_len: u32,
    /// Hash du clair: reconnaît un bloc inchangé d'une version à l'autre et vérifie le
    /// déchiffrement.
    pub plain_hash: Hash,
}

/// Description d'une version d'un fichier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub size: u64,
    pub modified: Timestamp,
    /// Hash du contenu complet.
    pub content_hash: Hash,
    pub chunks: Vec<ChunkRef>,
}

/// Entrée d'un dossier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Node {
    File(FileRecord),
    /// Sous-dossier: identifiant de son objet chiffré.
    Dir(ChunkId),
}

/// Contenu (en clair) d'un dossier.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Directory {
    pub entries: BTreeMap<String, Node>,
}

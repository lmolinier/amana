use std::collections::BTreeMap;

use amana_crypto::{Hash, SymmetricKey};
use amana_shared_kernel::Timestamp;
use amana_storage::ChunkId;
use serde::{Deserialize, Serialize};

/// Reference to a data chunk: where to find it and how to decrypt it.
///
/// `ChunkRef`s only live inside objects encrypted with the space key: the chunk key is
/// never visible to a host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkRef {
    /// Hash of the encrypted bytes (address in storage).
    pub id: ChunkId,
    /// Key for this chunk only.
    pub key: SymmetricKey,
    /// Size of the plaintext.
    pub plain_len: u32,
    /// Hash of the plaintext: recognizes an unchanged block from one version to the next and
    /// verifies decryption.
    pub plain_hash: Hash,
}

/// Description of one version of a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub size: u64,
    pub modified: Timestamp,
    /// Hash of the complete content.
    pub content_hash: Hash,
    pub chunks: Vec<ChunkRef>,
}

/// Entry of a folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Node {
    File(FileRecord),
    /// Subfolder: identifier of its encrypted object.
    Dir(ChunkId),
}

/// Contents (in plaintext) of a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Directory {
    pub entries: BTreeMap<String, Node>,
}

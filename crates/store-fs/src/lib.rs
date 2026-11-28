//! Adaptateur **système de fichiers** du port [`amana_storage::ChunkStore`].
//!
//! Un fichier par chunk rangé par préfixe du hash, plus des **packs** pour les petits chunks.
//! Tout ce qui touche au disque est ici: le domaine (`library`, `community`…) ne dépend que du
//! port, jamais de cet adaptateur. Seul le nœud (`amana-node`) le câble.

mod fs;
mod pack;
pub mod private;

pub use fs::{ChunkInfo, FsChunkStore, Integrity, PackOptions, PackReport, StoreStats};

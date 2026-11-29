//! **Filesystem** adapter for the [`amana_storage::ChunkStore`] port.
//!
//! One file per chunk, filed by hash prefix, plus **packs** for small chunks.
//! Everything that touches the disk is here: the domain (`library`, `community`...) only depends
//! on the port, never on this adapter. Only the node (`amana-node`) wires it up.

mod disk;
mod fs;
mod pack;
pub mod private;

pub use disk::{disk_space, DiskSpace};
pub use fs::{ChunkInfo, FsChunkStore, Integrity, PackOptions, PackReport, StoreStats};

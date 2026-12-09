//! **Library** context: the user's files, versioned, encrypted, shareable.
//!
//! # Principles
//!
//! - **Everything is a chunk.** File data and folders are encrypted objects, identified by
//!   the hash of their encrypted content. Only the [`Head`], a small signed pointer, evolves.
//! - **A [`Space`] is the unit of sharing.** It holds one symmetric key per epoch.
//!   Sharing a space means handing its keys to a member through a [`Grant`] (an HPKE
//!   envelope signed by the owner).
//! - **Folders form an encrypted Merkle tree.** Modifying a file rewrites the path up to
//!   the root (copy-on-write); the rest is reused. Each modification publishes a new `Head`
//!   chained to the previous one: that is the history.
//! - **Each file chunk has its own random key**, stored in the folder that references it.
//!   No convergent encryption: the existence of an identical file at another member does
//!   not leak.
//!
//! # Current limitations
//!
//! - A single writer per space (the owner). Readers receive a `Grant`.
//! - Removing a reader ([`Space::revoke_reader`]) and then calling [`Library::reseal_tree`]
//!   protects everything published afterwards. What the removed reader has already
//!   downloaded, or the chunk keys they have already read, remain theirs.
//! - The owner's space keys are derived from their identity: the 24 words are enough to
//!   recover them ([`Space::recover`]).
//! - No garbage collection of orphan chunks yet, nor a full integrity check (scrub).

mod error;
mod head;
mod manifest;
mod path;
mod service;
mod space;

pub use error::LibraryError;
pub use head::{Head, HeadBody, HeadStore, HeadStoreError, MemoryHeadStore};
pub use manifest::{ChunkRef, Directory, FileRecord, Node};
pub use path::SpacePath;
pub use service::{
    open_chunk, ChunkingConfig, EntryInfo, EntryKind, FileInfo, HeadInfo, Library, ReachableIndex,
};
pub use space::{Epoch, Grant, GrantBody, HistoryAccess, Rotation, Space, SpaceId, SpaceRole};

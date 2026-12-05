//! The network: exchange chunks, versions and the roster between trusted peers.
//!
//! # Principes
//!
//! - **The transport authenticates, the protocol authorizes.** iroh (QUIC) guarantees that the
//!   peer really holds the device key. The handshake ([`Hello`]) then proves which member this
//!   device belongs to and which communities it is in. [`PeerAccess`] derives rights from that.
//! - **No trust in received data.** A chunk is verified by its hash, a version by its author's
//!   signature. A malicious peer can only refuse to answer.
//! - **Rights are rechecked on every request**, so a revocation also cuts open connections.
//! - **Hosts read nothing**: they receive encrypted chunks and signed versions.
//!
//! - **Reads use every peer, each at its own pace** ([`Swarm`]): peers pull chunks from a shared
//!   queue, so the split follows their speeds, and a peer that lies, lacks a chunk or goes away
//!   costs one retry. Its guarantees are tested against real peers in `tests/swarm.rs`.
//!
//! The crate knows nothing about the disk: the node supplies its data through the [`Backend`]
//! trait.

mod access;
mod backend;
mod control;
mod debug;
mod directory;
mod error;
mod limiter;
mod link;
mod proof;
mod server;
mod swarm;
pub mod wire;

pub use access::{AuthError, Hello, PeerAccess};
pub use backend::{Backend, BackendError};
pub use control::{
    ControlClient, ControlHandler, ControlHook, ControlReply, CONTROL_ALPN, MAX_CONTROL_MESSAGE,
};
pub use debug::{summary as summarize_paths, ControlSessionInfo, PathInfo, RelayState};
pub use directory::{DirectoryHandler, DirectoryHook, DIRECTORY_ALPN, MAX_DIRECTORY_MESSAGE};
pub use error::NetError;
pub use iroh::{EndpointAddr, EndpointId};
pub use limiter::{Bandwidth, Limits, Paused, Rate, Throttle};
pub use link::{
    Congestion, Network, NetworkConfig, PartialChunk, PathKind, Peer, RelaySettings, Timeouts,
};
pub use proof::{challenge_proof, challenge_window};
pub use server::handle_request;
pub use swarm::{Fetched, Outcome, Swarm, Verify};
pub use wire::{ErrorKind, PutProgress, Request, Response};

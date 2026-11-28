//! Le réseau: échanger chunks, versions et annuaire entre pairs de confiance.
//!
//! # Principes
//!
//! - **Le transport authentifie, le protocole autorise.** iroh (QUIC) garantit que le pair est
//!   bien celui qui détient la clé d'appareil. La poignée de main ([`Hello`]) prouve ensuite à
//!   quel membre appartient cet appareil et dans quelles communautés il est. [`PeerAccess`]
//!   en tire des droits.
//! - **Aucune confiance dans les données reçues.** Un chunk est vérifié par son hash, une version
//!   par la signature de son auteur. Un pair malveillant ne peut que refuser de répondre.
//! - **Les droits se revérifient à chaque requête**, donc une révocation coupe aussi les
//!   connexions ouvertes.
//! - **Les hébergeurs ne lisent rien**: ils reçoivent des chunks chiffrés et des versions
//!   signées.
//!
//! Le crate ne connaît pas le disque: le nœud fournit ses données par le trait [`Backend`].

mod access;
mod backend;
mod error;
mod limiter;
mod link;
mod proof;
mod server;
pub mod wire;

pub use access::{AuthError, Hello, PeerAccess};
pub use backend::{Backend, BackendError};
pub use error::NetError;
pub use iroh::{EndpointAddr, EndpointId};
pub use limiter::{Bandwidth, Limits, Paused, Rate, Throttle};
pub use link::{
    Congestion, Network, NetworkConfig, PartialChunk, PathKind, Peer, RelaySettings, Timeouts,
};
pub use proof::{challenge_proof, challenge_window};
pub use server::handle_request;
pub use wire::{ErrorKind, PutProgress, Request, Response};

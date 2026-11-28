//! Le **nœud**: assemble identité, communautés, bibliothèque et stockage sur disque.
//!
//! Ce crate est la couche « application + adaptateurs persistants » côté NAS:
//!
//! - [`vault`]: la graine du membre, chiffrée par une phrase secrète (Argon2id).
//! - [`Node`]: façade sur laquelle s'appuient la CLI et le daemon. L'état local (espaces,
//!   communautés) est chiffré au repos avec une clé dérivée de la graine.
//! - [`FsHeadStore`]: versions signées des espaces, sur disque, avec publication exclusive.
//! - [`control`]: protocole de contrôle local (JSON, une requête par ligne) et serveur sur
//!   socket Unix.

mod audit;
mod budget;
mod chain;
mod config_file;
pub mod control;
mod dto;
mod error;
mod fs_heads;
mod hosting;
mod limits;
mod maintenance;
mod netnode;
mod netstore;
mod node;
mod retention;
pub mod schedule;
mod tokens;
pub mod vault;

pub use amana_net::RelaySettings;
pub use amana_net::{Congestion, Timeouts};
pub use audit::{AuditReport, HostAudit, SpaceCopies, DEFAULT_AUDIT_SAMPLE};
pub use dto::RendezvousStatus;
pub use dto::{
    CommunitySummary, EntryDto, FileSummary, HostReport, HostedOwner, HostingInfo, IdentityInfo,
    ImportReport, JoinInfo, JoinStarted, MemberDto, NetInfo, PeerInfo, PullReport, ReaderDto,
    RegrantDto, ShareInfo, SpaceSummary, StatusInfo, SyncReport, TokenInfo, VersionDto,
};
pub use error::NodeError;
pub use fs_heads::FsHeadStore;
pub use hosting::DEFAULT_HOSTING_QUOTA;
pub use limits::{LimitsInfo, TimeSource};
pub use maintenance::{
    GcOptions, GcReport, HostGc, MaintenanceOptions, MaintenanceStatus, PackInfo, PackSummary,
    ScrubStatus, StorageSummary, DEFAULT_GC_GRACE,
};
pub use netnode::NetOptions;
pub use node::Node;
pub use retention::{Change, RetentionInfo, RetentionPolicy, SpaceRetention};
pub use vault::KdfParams;

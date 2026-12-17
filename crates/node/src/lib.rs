//! The **node**: assembles identity, communities, library and on-disk storage.
//!
//! This crate is the "application + persistent adapters" layer on the NAS side:
//!
//! - [`vault`]: the member's seed, encrypted with a passphrase (Argon2id).
//! - [`Node`]: facade used by the CLI and the daemon. Local state (spaces,
//!   communities) is encrypted at rest with a key derived from the seed.
//! - [`FsHeadStore`]: signed space versions on disk, with exclusive publication.
//! - [`control`]: local control protocol (JSON, one request per line) and server on a
//!   Unix socket.

mod accounts;
mod attempts;
mod audit;
mod budget;
mod chain;
mod config_file;
pub mod control;
mod dto;
mod error;
mod fs_heads;
pub mod geo;
mod hooks;
mod hosting;
pub mod index_store;
pub mod jobs;
mod limits;
mod maintenance;
pub mod media;
mod memory;
mod netnode;
mod netstore;
mod node;
mod pairing;
mod quota;
mod retention;
pub mod schedule;
pub mod search;
pub mod sheets;
mod survive;
mod tokens;
pub mod vault;

pub use accounts::{AccountLauncher, ADMIN_ACCOUNT, ENROLLMENT_TTL_SECS};
pub use amana_net::RelaySettings;
pub use amana_net::{Congestion, Timeouts};
pub use amana_remote::{EnrollInfo, IndexStat};
pub use audit::{AuditReport, HostAudit, SpaceCopies, DEFAULT_AUDIT_SAMPLE};
pub use dto::EntryDetail;
pub use dto::{
    AccountInfo, AccountSample, AccountsInfo, CommunitySummary, DiskInfo, EnrollmentInfo, EntryDto,
    EventDto, FileSummary, HostReport, HostedOwner, HostedUsage, HostingInfo, HostingUsage,
    IdentityInfo, ImportReport, JoinInfo, JoinStarted, MemberDto, NetInfo, PairingInfo, PeerInfo,
    PullReport, ReaderDto, ReaderInfo, RegrantDto, RemoteClientInfo, ShareInfo, ShareReport,
    SpaceSummary, StatusInfo, StorageUsage, SyncReport, TokenInfo, UsageInfo, UsageSample,
    VersionDto,
};
pub use dto::{DirectoryStatus, RendezvousStatus};
pub use error::NodeError;
pub use fs_heads::FsHeadStore;
pub use hooks::{FileEvent, Hook};
pub use hosting::DEFAULT_HOSTING_QUOTA;
pub use limits::{LimitsInfo, TimeSource};
pub use maintenance::{
    DeleteSpaceReport, GcOptions, GcReport, HostGc, MaintenanceOptions, MaintenanceStatus,
    PackInfo, PackSummary, ScrubStatus, StorageSummary, DEFAULT_GC_GRACE,
};
pub use memory::{MemoryItem, MemoryReport};
pub use netnode::{BootstrapOptions, NetOptions};
pub use node::Node;
pub use quota::{QuotaPolicy, QuotaUpdate};
pub use retention::{Change, RetentionInfo, RetentionPolicy, SpaceRetention};
pub use vault::KdfParams;

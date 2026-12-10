//! Local control protocol: the CLI (and later the web interface) drive the node.
//!
//! One JSON request per line, one JSON response per line, over a Unix socket located in
//! a private directory (`0700`): only the node's user can connect to it.
//!
//! Files do **not** go through the socket: the client gives a path, and the node
//! reads or writes it itself with its user's rights. This assumes the client and the
//! node share the same file system, which is the case on the NAS (SSH).

use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use amana_crypto::random_bytes;
use amana_store_fs::private::create_private_dir;
use serde::{Deserialize, Serialize};

use crate::{
    dto::{
        CommunitySummary, EntryDto, FileSummary, HostingInfo, IdentityInfo, ImportReport, JoinInfo,
        JoinStarted, MemberDto, NetInfo, PeerInfo, PullReport, ReaderDto, RegrantDto, ShareInfo,
        SpaceSummary, StatusInfo, SyncReport, TokenInfo, VersionDto,
    },
    Node, NodeError,
};

const MAX_LINE_BYTES: u64 = 1 << 20;
const CONNECTION_IDLE: Duration = Duration::from_secs(300);

/// What a client can ask the node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// Public identity of this node (token to give in order to receive a grant).
    Whoami,
    SpaceCreate {
        name: String,
    },
    SpaceList,
    FilesAdd {
        space: String,
        path: String,
        source: PathBuf,
    },
    FilesGet {
        space: String,
        path: String,
        dest: PathBuf,
        #[serde(default)]
        overwrite: bool,
    },
    FilesLs {
        space: String,
        #[serde(default)]
        path: String,
    },
    FilesRm {
        space: String,
        path: String,
    },
    FilesHistory {
        space: String,
    },
    FilesMkdir {
        space: String,
        path: String,
    },
    FilesMv {
        space: String,
        from: String,
        to: String,
    },
    CommunityCreate {
        name: String,
    },
    CommunityList,
    CommunityInvite {
        community: String,
        ttl_secs: u64,
    },
    CommunityJoin {
        invitation: String,
    },
    CommunityInspectJoin {
        request: String,
    },
    CommunityAdmit {
        community: String,
        request: String,
        fingerprint: String,
    },
    CommunityAccept {
        welcome: String,
    },
    CommunityMembers {
        community: String,
    },
    CommunityRemove {
        community: String,
        member: String,
    },
    /// Appoints a member administrator (the founder only).
    CommunityPromote {
        community: String,
        member: String,
    },
    /// Makes an administrator an ordinary member again (the founder only).
    CommunityDemote {
        community: String,
        member: String,
    },
    /// Leaves a community: it disappears from this node.
    CommunityLeave {
        community: String,
    },
    CommunityExport {
        community: String,
    },
    CommunityImport {
        community: String,
        roster: String,
    },
    SpaceShare {
        space: String,
        member: String,
        #[serde(default)]
        history: bool,
    },
    SpaceAccept {
        grant: String,
        #[serde(default)]
        name: Option<String>,
    },
    SpaceReaders {
        space: String,
    },
    SpaceRevoke {
        space: String,
        member: String,
    },
    /// Deletes one of our spaces and all its data, here and at the hosts (`confirm` repeats the
    /// name).
    SpaceDelete {
        space: String,
        confirm: String,
    },
    /// Forgets a space shared with us (never one of our own).
    SpaceForget {
        space: String,
    },
    /// Downloads a complete local copy of a shared space.
    SpacePull {
        space: String,
    },
    /// Authorizes a client device key to use the remote control channel.
    RemoteAuthorize {
        device: String,
        label: String,
    },
    RemoteRevoke {
        device: String,
    },
    RemoteList,
    /// Removes only the secret with which a device unlocks its account (the device stays).
    RemoteUnlockKeyRevoke {
        device: String,
    },
    /// A single-use code to connect one of the administrator's own devices (the phone app).
    RemotePair {
        #[serde(default)]
        ttl_secs: Option<u64>,
    },
    NetInfo,
    PeerAdd {
        ticket: String,
        /// Addresses to use instead of those in the ticket (port forwarding).
        #[serde(default)]
        via: Vec<std::net::SocketAddr>,
    },
    /// Looks up a member in the rendezvous service and connects to them.
    PeerAddMember {
        member: String,
    },
    PeerRemove {
        peer: String,
    },
    /// Synchronizes now: rosters, versions of shared spaces, replication.
    NetSync,
    HostingInfo,
    /// Audits the hosts of our spaces (presence challenges) and repairs what is missing.
    Audit {
        #[serde(default)]
        sample: Option<usize>,
    },
    /// State of the integrity check; with `now`, starts it first and waits for it to finish.
    Verify {
        #[serde(default)]
        now: bool,
    },
    /// Asks the hooks (thumbnails, plugins) to look at every file again.
    Rescan,
    /// What the background work (thumbnails, indexes) is doing.
    Jobs,
    /// Pauses the background work of one kind (`thumbnails`, `places`…), or all of it.
    JobsPause {
        #[serde(default)]
        kind: Option<String>,
    },
    /// Lifts a pause.
    JobsResume {
        #[serde(default)]
        kind: Option<String>,
    },
    /// Where each index stands in each space: pictures, records made, records that say something.
    IndexStatus,
    /// What the node keeps in memory.
    Memory,
    /// Forgets the records of a kind of index and makes them again.
    JobsRebuild {
        kind: String,
    },
    /// Deletes orphan chunks (local, and on hosts if `hosted`).
    Gc {
        #[serde(default)]
        dry_run: bool,
        #[serde(default)]
        hosted: bool,
        /// Grace period in hours (default: 1).
        #[serde(default)]
        grace_hours: Option<u64>,
    },
    /// Groups small chunks into packs (with `stats_only`: only measure).
    Pack {
        #[serde(default)]
        stats_only: bool,
    },
    /// Retention policy for versions and cache.
    RetentionGet,
    RetentionSet {
        policy: crate::retention::RetentionPolicy,
    },
    /// Changes some retention settings, leaving the others.
    RetentionUpdate {
        versions: crate::retention::Change<u32>,
        days: crate::retention::Change<u32>,
        cache_max_bytes: crate::retention::Change<u64>,
    },
    /// Rate limits and time windows in force.
    LimitsGet,
    /// Replaces the rate policy.
    /// Changes some default limits, leaving the others.
    LimitsSetDefaults {
        #[serde(default)]
        up: Option<crate::schedule::RateSpec>,
        #[serde(default)]
        down: Option<crate::schedule::RateSpec>,
        #[serde(default)]
        disk: Option<crate::schedule::RateSpec>,
    },
    LimitsAddRule {
        rule: crate::schedule::Rule,
    },
    LimitsRemoveRule {
        name: String,
    },
    LimitsClear,
    LimitsSet {
        policy: crate::schedule::BandwidthPolicy,
    },
    /// Reserves an account for a family member and returns its enrollment token.
    AccountCreate {
        name: String,
        #[serde(default)]
        ttl_secs: Option<u64>,
        #[serde(default)]
        community: Option<String>,
    },
    /// The accounts of this daemon, their usage and the limits they share.
    AccountList,
    /// Deletes an account and all its data (`confirm` repeats the name).
    AccountRemove {
        name: String,
        confirm: String,
    },
    /// Stops an account and forgets its key until its owner unlocks it again.
    AccountLock {
        name: String,
    },
    /// Reads or changes the quotas of an account.
    AccountQuota {
        name: String,
        #[serde(default)]
        update: Option<crate::quota::QuotaUpdate>,
    },
    /// Shares a space (read-only) with accounts of this daemon. `owner` is `admin` or, for a
    /// space under the administrator's care, the account that owns it.
    AccountShare {
        owner: String,
        space: String,
        with: Vec<String>,
        #[serde(default)]
        history: bool,
    },
    AccountUnshare {
        owner: String,
        space: String,
        from: Vec<String>,
    },
    AccountReaders {
        owner: String,
        space: String,
    },
    /// Disk usage and quotas.
    Usage,
    QuotaGet,
    /// Changes some quotas, leaving the others.
    QuotaUpdate {
        update: crate::quota::QuotaUpdate,
    },
    /// Cleanly stops the daemon.
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Pack(crate::maintenance::PackInfo),
    Retention(crate::retention::RetentionInfo),
    Maintenance(crate::maintenance::MaintenanceStatus),
    Jobs(crate::jobs::JobsView),
    /// Where each index stands.
    IndexStatus {
        stats: Vec<crate::IndexStat>,
    },
    Memory {
        report: crate::MemoryReport,
    },
    Gc(crate::maintenance::GcReport),
    SpaceDeleted(crate::maintenance::DeleteSpaceReport),
    Audit(crate::audit::AuditReport),
    Limits(crate::limits::LimitsInfo),
    Status(StatusInfo),
    RemoteClient(crate::dto::RemoteClientInfo),
    RemoteClients {
        clients: Vec<crate::dto::RemoteClientInfo>,
    },
    Space(SpaceSummary),
    Spaces {
        spaces: Vec<SpaceSummary>,
    },
    File(FileSummary),
    Entries {
        entries: Vec<EntryDto>,
    },
    History {
        versions: Vec<VersionDto>,
    },
    Community(CommunitySummary),
    Communities {
        communities: Vec<CommunitySummary>,
    },
    Identity(IdentityInfo),
    /// A token to hand over (invitation, certificate, roster update...).
    Token(TokenInfo),
    JoinStarted(JoinStarted),
    JoinInfo(JoinInfo),
    Members {
        members: Vec<MemberDto>,
    },
    Imported(ImportReport),
    Share(ShareInfo),
    Readers {
        readers: Vec<ReaderDto>,
    },
    Regrants {
        regrants: Vec<RegrantDto>,
    },
    Net(NetInfo),
    Peer(PeerInfo),
    Sync(SyncReport),
    Pulled(PullReport),
    Hosting(HostingInfo),
    Usage(crate::dto::UsageInfo),
    Enrollment(crate::dto::EnrollmentInfo),
    Shared(crate::dto::ShareReport),
    AccountReaders {
        readers: Vec<crate::dto::ReaderInfo>,
    },
    Accounts(crate::dto::AccountsInfo),
    Quota(crate::quota::QuotaPolicy),
    Pairing(crate::dto::PairingInfo),
    Done,
    Stopping,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Response {
    Ok { reply: Reply },
    Error { code: String, message: String },
}

impl Response {
    fn error(code: &str, message: impl Into<String>) -> Self {
        Response::Error {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

impl From<NodeError> for Response {
    fn from(e: NodeError) -> Self {
        Response::error(e.code(), e.to_string())
    }
}

/// Runs a request on the node.
pub fn handle(node: &Node, request: Request) -> Response {
    match execute(node, request) {
        Ok(reply) => Response::Ok { reply },
        Err(e) => e.into(),
    }
}

fn execute(node: &Node, request: Request) -> Result<Reply, NodeError> {
    Ok(match request {
        Request::Status => Reply::Status(node.status()),
        Request::SpaceCreate { name } => Reply::Space(node.create_space(&name)?),
        Request::SpaceList => Reply::Spaces {
            spaces: node.spaces(),
        },
        Request::FilesAdd {
            space,
            path,
            source,
        } => {
            let file = fs::File::open(&source)
                .map_err(|e| NodeError::Invalid(format!("{}: {e}", source.display())))?;
            if !file.metadata()?.is_file() {
                return Err(NodeError::Invalid(format!(
                    "{} is not a file",
                    source.display()
                )));
            }
            Reply::File(node.add_file(&space, &path, BufReader::new(file))?)
        }
        Request::FilesGet {
            space,
            path,
            dest,
            overwrite,
        } => Reply::File(write_to_path(&dest, overwrite, |out| {
            node.read_file(&space, &path, out)
        })?),
        Request::FilesLs { space, path } => Reply::Entries {
            entries: node.list(&space, &path)?,
        },
        Request::FilesRm { space, path } => {
            node.remove(&space, &path)?;
            Reply::Done
        }
        Request::FilesMkdir { space, path } => {
            node.make_dir(&space, &path)?;
            Reply::Done
        }
        Request::FilesMv { space, from, to } => {
            node.rename(&space, &from, &to)?;
            Reply::Done
        }
        Request::FilesHistory { space } => Reply::History {
            versions: node.history(&space)?,
        },
        Request::CommunityCreate { name } => Reply::Community(node.found_community(&name)?),
        Request::CommunityList => Reply::Communities {
            communities: node.communities(),
        },
        Request::Whoami => Reply::Identity(node.identity_info()?),
        Request::CommunityInvite {
            community,
            ttl_secs,
        } => Reply::Token(node.community_invite(&community, ttl_secs)?),
        Request::CommunityJoin { invitation } => {
            Reply::JoinStarted(node.community_join(&invitation)?)
        }
        Request::CommunityInspectJoin { request } => {
            Reply::JoinInfo(node.community_inspect_join(&request)?)
        }
        Request::CommunityAdmit {
            community,
            request,
            fingerprint,
        } => Reply::Token(node.community_admit(&community, &request, &fingerprint)?),
        Request::CommunityAccept { welcome } => Reply::Community(node.community_accept(&welcome)?),
        Request::CommunityMembers { community } => Reply::Members {
            members: node.community_members(&community)?,
        },
        Request::CommunityPromote { community, member } => {
            Reply::Token(node.community_promote(&community, &member)?)
        }
        Request::CommunityDemote { community, member } => {
            Reply::Token(node.community_demote(&community, &member)?)
        }
        Request::CommunityRemove { community, member } => {
            Reply::Token(node.community_remove(&community, &member)?)
        }
        Request::CommunityLeave { community } => {
            node.community_leave(&community)?;
            Reply::Done
        }
        Request::SpaceDelete { space, confirm } => {
            Reply::SpaceDeleted(node.delete_space(&space, &confirm)?)
        }
        Request::SpaceForget { space } => {
            node.forget_shared_space(&space)?;
            Reply::Done
        }
        Request::CommunityExport { community } => Reply::Token(node.community_export(&community)?),
        Request::CommunityImport { community, roster } => {
            Reply::Imported(node.community_import(&community, &roster)?)
        }
        Request::SpaceShare {
            space,
            member,
            history,
        } => Reply::Share(node.share_space(&space, &member, history)?),
        Request::SpaceAccept { grant, name } => {
            Reply::Space(node.accept_grant(&grant, name.as_deref())?)
        }
        Request::SpaceReaders { space } => Reply::Readers {
            readers: node.space_readers(&space)?,
        },
        Request::SpaceRevoke { space, member } => Reply::Regrants {
            regrants: node.revoke_reader(&space, &member)?,
        },
        Request::SpacePull { space } => Reply::Pulled(node.pull_space(&space)?),
        Request::RemoteAuthorize { device, label } => {
            Reply::RemoteClient(node.remote_authorize(&device, &label)?)
        }
        Request::RemoteRevoke { device } => {
            node.remote_revoke(&device)?;
            Reply::Done
        }
        Request::RemoteUnlockKeyRevoke { device } => {
            node.remote_unlock_key_revoke(&device)?;
            Reply::Done
        }
        Request::RemoteList => Reply::RemoteClients {
            clients: node.remote_clients(),
        },
        Request::RemotePair { ttl_secs } => {
            Reply::Pairing(node.pair_create(crate::accounts::ADMIN_ACCOUNT, ttl_secs)?)
        }
        Request::NetInfo => Reply::Net(node.net_info()?),
        Request::PeerAdd { ticket, via } => Reply::Peer(node.peer_add_via(&ticket, &via)?),
        Request::PeerAddMember { member } => Reply::Peer(node.peer_add_member(&member)?),
        Request::PeerRemove { peer } => {
            node.peer_remove(&peer)?;
            Reply::Done
        }
        Request::NetSync => Reply::Sync(node.sync_now()?),
        Request::HostingInfo => Reply::Hosting(node.hosting_info()),
        Request::Audit { sample } => {
            Reply::Audit(node.audit_now(sample.unwrap_or(crate::audit::DEFAULT_AUDIT_SAMPLE))?)
        }
        Request::Verify { now } => {
            if now {
                node.scrub_now()?;
            }
            Reply::Maintenance(node.maintenance_status())
        }
        Request::Rescan => {
            node.rescan()?;
            Reply::Done
        }
        Request::Jobs => Reply::Jobs(node.jobs_status()),
        Request::JobsPause { kind } => Reply::Jobs(node.jobs_pause(kind.as_deref())),
        Request::JobsResume { kind } => Reply::Jobs(node.jobs_resume(kind.as_deref())),
        Request::IndexStatus => Reply::IndexStatus {
            stats: node.index_status(true),
        },
        Request::Memory => Reply::Memory {
            report: node.memory(),
        },
        Request::JobsRebuild { kind } => {
            node.index_rebuild(&kind)?;
            Reply::Jobs(node.jobs_status())
        }
        Request::Gc {
            dry_run,
            hosted,
            grace_hours,
        } => Reply::Gc(
            node.gc_now(crate::GcOptions {
                dry_run,
                hosted,
                grace: grace_hours
                    .map(|h| std::time::Duration::from_secs(h * 3600))
                    .unwrap_or(crate::DEFAULT_GC_GRACE),
            })?,
        ),
        Request::Pack { stats_only } => Reply::Pack(node.pack_now(stats_only)?),
        Request::RetentionGet => Reply::Retention(node.retention_info()?),
        Request::RetentionUpdate {
            versions,
            days,
            cache_max_bytes,
        } => Reply::Retention(node.retention_update(versions, days, cache_max_bytes)?),
        Request::RetentionSet { policy } => Reply::Retention(node.retention_set(policy)?),
        Request::LimitsGet => Reply::Limits(node.limits_info()),
        Request::LimitsSetDefaults { up, down, disk } => {
            Reply::Limits(node.limits_set_defaults(up, down, disk)?)
        }
        Request::LimitsAddRule { rule } => Reply::Limits(node.limits_add_rule(rule)?),
        Request::LimitsRemoveRule { name } => Reply::Limits(node.limits_remove_rule(&name)?),
        Request::LimitsClear => Reply::Limits(node.limits_clear()?),
        Request::LimitsSet { policy } => Reply::Limits(node.limits_set(policy)?),
        Request::AccountCreate {
            name,
            ttl_secs,
            community,
        } => Reply::Enrollment(node.account_create(&name, ttl_secs, community.as_deref())?),
        Request::AccountList => Reply::Accounts(node.accounts_info()?),
        Request::AccountShare {
            owner,
            space,
            with,
            history,
        } => Reply::Shared(node.account_share(&owner, &space, &with, history)?),
        Request::AccountUnshare { owner, space, from } => {
            Reply::Shared(node.account_unshare(&owner, &space, &from)?)
        }
        Request::AccountReaders { owner, space } => Reply::AccountReaders {
            readers: node.account_readers(&owner, &space)?,
        },
        Request::AccountRemove { name, confirm } => {
            node.account_remove(&name, &confirm)?;
            Reply::Done
        }
        Request::AccountLock { name } => {
            node.account_lock(&name)?;
            Reply::Done
        }
        Request::AccountQuota { name, update } => Reply::Quota(node.account_quota(&name, update)?),
        Request::Usage => Reply::Usage(node.usage()),
        Request::QuotaGet => Reply::Quota(node.quota_policy()),
        Request::QuotaUpdate { update } => Reply::Quota(node.quota_update(update)?),
        Request::Stop => Reply::Stopping,
    })
}

/// Writes to a neighboring temporary file, then publishes it: never a half-written file.
/// Without `overwrite`, does not replace an existing file (exclusive publication).
fn write_to_path<T>(
    dest: &Path,
    overwrite: bool,
    produce: impl FnOnce(&mut dyn Write) -> Result<T, NodeError>,
) -> Result<T, NodeError> {
    let name = dest
        .file_name()
        .ok_or_else(|| NodeError::Invalid("invalid destination".into()))?
        .to_string_lossy()
        .into_owned();
    if !overwrite && dest.exists() {
        return Err(NodeError::Invalid(format!(
            "{} already exists (use --force to replace it)",
            dest.display()
        )));
    }
    let tmp = dest.with_file_name(format!(
        ".{name}.amana-{}",
        hex::encode(random_bytes::<6>())
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| NodeError::Invalid(format!("{}: {e}", dest.display())))?;

    let result = (|| {
        let value = produce(&mut file)?;
        file.sync_all()?;
        if overwrite {
            fs::rename(&tmp, dest)?;
        } else {
            match fs::hard_link(&tmp, dest) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(NodeError::Invalid(format!(
                        "{} already exists",
                        dest.display()
                    )))
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(value)
    })();
    let _ = fs::remove_file(&tmp);
    result
}

// ----- Server ------------------------------------------------------------------------

/// Prepares the daemon's socket: private directory, cleanup of an abandoned socket.
///
/// Refuses if a daemon is already answering on this socket.
pub fn bind_socket(path: &Path) -> io::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "a daemon is already answering on this socket",
            ));
        }
        fs::remove_file(path)?;
    }
    UnixListener::bind(path)
}

/// Most connections served at once on the control socket.
const MAX_CONNECTIONS: usize = 128;

/// Serves requests until `shutdown` becomes `true` (or a client sends `Stop`).
pub fn serve(node: Arc<Node>, listener: UnixListener, shutdown: Arc<AtomicBool>) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let open = Arc::new(AtomicUsize::new(0));
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                // Each connection has a thread: beyond a reasonable number, the newcomer is
                // turned away (a client tries again) instead of starting yet another.
                if open.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                    continue;
                }
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(CONNECTION_IDLE))?;
                let (node, shutdown) = (node.clone(), shutdown.clone());
                open.fetch_add(1, Ordering::SeqCst);
                let open = open.clone();
                thread::spawn(move || {
                    let _ = serve_connection(&node, stream, &shutdown);
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn serve_connection(node: &Node, stream: UnixStream, shutdown: &AtomicBool) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    loop {
        let mut line = Vec::new();
        let read = reader
            .by_ref()
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(());
        }
        let too_big = line.len() as u64 > MAX_LINE_BYTES;
        let response = if too_big {
            Response::error("invalid", "request too large")
        } else {
            match serde_json::from_slice::<Request>(&line) {
                Ok(Request::Stop) => {
                    shutdown.store(true, Ordering::SeqCst);
                    Response::Ok {
                        reply: Reply::Stopping,
                    }
                }
                Ok(request) => handle(node, request),
                Err(e) => Response::error("invalid", format!("unreadable request: {e}")),
            }
        };
        let mut out = serde_json::to_vec(&response).map_err(io::Error::other)?;
        out.push(b'\n');
        writer.write_all(&out)?;
        writer.flush()?;
        if too_big {
            return Ok(());
        }
    }
}

// ----- Client -------------------------------------------------------------------------

/// Sends a request to the daemon and waits for its response.
pub fn call(socket: &Path, request: &Request) -> io::Result<Response> {
    let mut stream = UnixStream::connect(socket)?;
    let mut out = serde_json::to_vec(request).map_err(io::Error::other)?;
    out.push(b'\n');
    stream.write_all(&out)?;
    stream.flush()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if line.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the daemon closed the connection without answering",
        ));
    }
    serde_json::from_str(&line).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KdfParams;

    struct Daemon {
        socket: PathBuf,
        shutdown: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
        _dir: tempfile::TempDir,
    }

    impl Daemon {
        fn start() -> Self {
            // /tmp: Unix socket paths are limited to about 100 bytes.
            let dir = tempfile::Builder::new()
                .prefix("amana-t")
                .tempdir_in("/tmp")
                .unwrap();
            let (node, _) = Node::init(
                dir.path(),
                "correct horse battery",
                KdfParams::INSECURE_FAST,
            )
            .unwrap();
            let socket = dir.path().join("run/amanad.sock");
            let listener = bind_socket(&socket).unwrap();
            let shutdown = Arc::new(AtomicBool::new(false));
            let handle = {
                let (node, shutdown) = (Arc::new(node), shutdown.clone());
                thread::spawn(move || serve(node, listener, shutdown).unwrap())
            };
            Self {
                socket,
                shutdown,
                handle: Some(handle),
                _dir: dir,
            }
        }

        fn ask(&self, request: Request) -> Response {
            call(&self.socket, &request).unwrap()
        }

        fn ok(&self, request: Request) -> Reply {
            match self.ask(request) {
                Response::Ok { reply } => reply,
                Response::Error { code, message } => panic!("{code}: {message}"),
            }
        }

        fn err(&self, request: Request) -> String {
            match self.ask(request) {
                Response::Error { code, .. } => code,
                Response::Ok { reply } => panic!("unexpected success: {reply:?}"),
            }
        }
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::SeqCst);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    #[test]
    fn full_session_over_the_socket() {
        let d = Daemon::start();
        let work = tempfile::tempdir().unwrap();

        assert!(matches!(d.ok(Request::Status), Reply::Status(s) if s.spaces == 0));
        let Reply::Space(space) = d.ok(Request::SpaceCreate {
            name: "docs".into(),
        }) else {
            panic!()
        };
        assert!(space.owned);
        assert!(matches!(d.ok(Request::SpaceList), Reply::Spaces { spaces } if spaces.len() == 1));

        let local = work.path().join("note.txt");
        fs::write(&local, "hello, big world").unwrap();
        let Reply::File(added) = d.ok(Request::FilesAdd {
            space: "docs".into(),
            path: "notes/note.txt".into(),
            source: local.clone(),
        }) else {
            panic!()
        };
        assert_eq!(added.size, 16);

        let Reply::Entries { entries } = d.ok(Request::FilesLs {
            space: "docs".into(),
            path: "notes".into(),
        }) else {
            panic!()
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "note.txt");

        let out = work.path().join("copy.txt");
        let get = |overwrite| Request::FilesGet {
            space: "docs".into(),
            path: "notes/note.txt".into(),
            dest: out.clone(),
            overwrite,
        };
        d.ok(get(false));
        assert_eq!(fs::read_to_string(&out).unwrap(), "hello, big world");
        assert_eq!(d.err(get(false)), "invalid"); // does not replace without --force
        d.ok(get(true));

        let Reply::History { versions } = d.ok(Request::FilesHistory {
            space: "docs".into(),
        }) else {
            panic!()
        };
        assert_eq!(versions.len(), 1);

        d.ok(Request::FilesRm {
            space: "docs".into(),
            path: "notes/note.txt".into(),
        });
        assert_eq!(
            d.err(Request::FilesGet {
                space: "docs".into(),
                path: "notes/note.txt".into(),
                dest: work.path().join("other.txt"),
                overwrite: false,
            }),
            "not_found"
        );
        // Folders and renames through the same channel.
        d.ok(Request::FilesMkdir {
            space: "docs".into(),
            path: "empty/dir".into(),
        });
        d.ok(Request::FilesMv {
            space: "docs".into(),
            from: "empty".into(),
            to: "renamed".into(),
        });
        let Reply::Entries { entries } = d.ok(Request::FilesLs {
            space: "docs".into(),
            path: "renamed".into(),
        }) else {
            panic!()
        };
        assert_eq!(entries[0].name, "dir");
        assert_eq!(
            d.err(Request::FilesMkdir {
                space: "docs".into(),
                path: "renamed".into(),
            }),
            "exists"
        );
        assert_eq!(
            d.err(Request::FilesMv {
                space: "docs".into(),
                from: "renamed".into(),
                to: "renamed/in".into(),
            }),
            "invalid"
        );
        // No temporary file left behind by a failed read.
        let leftovers: Vec<_> = fs::read_dir(work.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn errors_are_reported_with_stable_codes() {
        let d = Daemon::start();
        assert_eq!(
            d.err(Request::FilesLs {
                space: "absent".into(),
                path: String::new()
            }),
            "not_found"
        );
        d.ok(Request::SpaceCreate { name: "a".into() });
        assert_eq!(d.err(Request::SpaceCreate { name: "a".into() }), "exists");
        assert_eq!(d.err(Request::SpaceCreate { name: "  ".into() }), "invalid");
        assert_eq!(
            d.err(Request::FilesAdd {
                space: "a".into(),
                path: "x".into(),
                source: PathBuf::from("/does-not-exist"),
            }),
            "invalid"
        );
        assert_eq!(
            d.err(Request::FilesAdd {
                space: "a".into(),
                path: "x".into(),
                source: PathBuf::from("/tmp"),
            }),
            "invalid"
        );
        assert_eq!(
            d.err(Request::FilesAdd {
                space: "a".into(),
                path: "../escape".into(),
                source: PathBuf::from("/etc/hostname"),
            }),
            "invalid"
        );
    }

    #[test]
    fn communities_can_be_created_and_listed() {
        let d = Daemon::start();
        let Reply::Community(c) = d.ok(Request::CommunityCreate {
            name: "Family".into(),
        }) else {
            panic!()
        };
        assert_eq!((c.members, c.my_role.as_str()), (1, "admin"));
        assert_eq!(
            d.err(Request::CommunityCreate {
                name: "Family".into()
            }),
            "exists"
        );
        assert!(matches!(
            d.ok(Request::CommunityList),
            Reply::Communities { communities } if communities.len() == 1
        ));
    }

    #[test]
    fn spaces_are_deleted_and_communities_left_over_the_socket() {
        let d = Daemon::start();
        d.ok(Request::SpaceCreate {
            name: "docs".into(),
        });
        // The name must be repeated; a wrong one deletes nothing.
        assert_eq!(
            d.err(Request::SpaceDelete {
                space: "docs".into(),
                confirm: "x".into()
            }),
            "invalid"
        );
        // One of our own spaces is not "forgotten".
        assert_eq!(
            d.err(Request::SpaceForget {
                space: "docs".into()
            }),
            "invalid"
        );
        let Reply::SpaceDeleted(report) = d.ok(Request::SpaceDelete {
            space: "docs".into(),
            confirm: "docs".into(),
        }) else {
            panic!()
        };
        assert_eq!(report.space, "docs");
        assert_eq!(
            d.err(Request::SpaceDelete {
                space: "docs".into(),
                confirm: "docs".into()
            }),
            "not_found"
        );

        d.ok(Request::CommunityCreate {
            name: "Family".into(),
        });
        assert!(matches!(
            d.ok(Request::CommunityLeave {
                community: "Family".into()
            }),
            Reply::Done
        ));
        assert_eq!(
            d.err(Request::CommunityLeave {
                community: "Family".into()
            }),
            "not_found"
        );
        // No hook runs in this daemon.
        assert_eq!(d.err(Request::Rescan), "invalid");
    }

    #[test]
    fn garbage_input_gets_an_error_not_a_crash() {
        let d = Daemon::start();
        let mut stream = UnixStream::connect(&d.socket).unwrap();
        stream.write_all(b"this is not json\n").unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.contains("\"status\":\"error\""), "{line}");
        // The daemon still answers afterwards.
        assert!(matches!(d.ok(Request::Status), Reply::Status(_)));
    }

    #[test]
    fn oversized_requests_are_refused() {
        let d = Daemon::start();
        let mut stream = UnixStream::connect(&d.socket).unwrap();
        let big = vec![b'a'; (MAX_LINE_BYTES as usize) + 10];
        let _ = stream.write_all(&big);
        let mut line = String::new();
        let _ = BufReader::new(stream).read_line(&mut line);
        assert!(line.contains("too large"), "{line}");
        assert!(matches!(d.ok(Request::Status), Reply::Status(_)));
    }

    #[test]
    fn stop_shuts_the_server_down_and_stale_sockets_are_cleaned() {
        let mut d = Daemon::start();
        assert!(matches!(d.ok(Request::Stop), Reply::Stopping));
        d.handle.take().unwrap().join().unwrap();
        // The socket file remains, but nobody is listening anymore: it can be replaced.
        assert!(d.socket.exists());
        assert!(call(&d.socket, &Request::Status).is_err());
        assert!(bind_socket(&d.socket).is_ok());
    }

    #[test]
    fn a_second_daemon_cannot_take_over_a_live_socket() {
        let d = Daemon::start();
        let err = bind_socket(&d.socket).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
    }

    #[test]
    fn new_requests_have_stable_names_and_sensible_defaults() {
        let share: Request =
            serde_json::from_str(r#"{"cmd":"space_share","space":"s","member":"m"}"#).unwrap();
        assert_eq!(
            share,
            Request::SpaceShare {
                space: "s".into(),
                member: "m".into(),
                history: false
            }
        );
        let accept: Request =
            serde_json::from_str(r#"{"cmd":"space_accept","grant":"g"}"#).unwrap();
        assert_eq!(
            accept,
            Request::SpaceAccept {
                grant: "g".into(),
                name: None
            }
        );
        for (request, name) in [
            (Request::Whoami, "whoami"),
            (
                Request::CommunityJoin {
                    invitation: "i".into(),
                },
                "community_join",
            ),
            (
                Request::CommunityAccept {
                    welcome: "w".into(),
                },
                "community_accept",
            ),
            (
                Request::SpaceRevoke {
                    space: "s".into(),
                    member: "m".into(),
                },
                "space_revoke",
            ),
            (Request::SpaceForget { space: "s".into() }, "space_forget"),
            (
                Request::SpaceDelete {
                    space: "s".into(),
                    confirm: "s".into(),
                },
                "space_delete",
            ),
            (
                Request::CommunityLeave {
                    community: "c".into(),
                },
                "community_leave",
            ),
            (Request::Rescan, "rescan"),
            (Request::Jobs, "jobs"),
            (Request::IndexStatus, "index_status"),
            (Request::Memory, "memory"),
        ] {
            let json = serde_json::to_value(&request).unwrap();
            assert_eq!(json["cmd"], name);
            assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);
        }
    }

    #[test]
    fn requests_have_a_stable_wire_format() {
        let json = serde_json::to_string(&Request::SpaceCreate { name: "x".into() }).unwrap();
        assert_eq!(json, r#"{"cmd":"space_create","name":"x"}"#);
        let parsed: Request = serde_json::from_str(r#"{"cmd":"files_ls","space":"s"}"#).unwrap();
        assert_eq!(
            parsed,
            Request::FilesLs {
                space: "s".into(),
                path: String::new()
            }
        );
    }

    #[test]
    fn the_memory_report_can_be_written_and_read_back() {
        let reply = Reply::Memory {
            report: crate::MemoryReport {
                resident: Some(1 << 20),
                items: vec![crate::MemoryItem {
                    what: "reachable chunks".into(),
                    count: 3,
                    bytes: 96,
                }],
            },
        };
        let json = serde_json::to_value(&reply).unwrap();
        assert_eq!(json["type"], "memory");
        assert_eq!(serde_json::from_value::<Reply>(json).unwrap(), reply);
    }

    #[test]
    fn a_reply_that_carries_a_list_can_be_written_and_read_back() {
        // The replies are tagged: a variant must be a struct, not a bare list, or it cannot be
        // written at all (and the daemon would close the connection without a word).
        let reply = Reply::IndexStatus {
            stats: vec![crate::IndexStat {
                account: "46b6b901".into(),
                kind: "places".into(),
                space: "photos".into(),
                enabled: true,
                pictures: 10,
                done: 7,
                with_data: 2,
            }],
        };
        let json = serde_json::to_value(&reply).unwrap();
        assert_eq!(json["type"], "index_status");
        assert_eq!(serde_json::from_value::<Reply>(json).unwrap(), reply);
    }
}

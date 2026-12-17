//! Thin client of an Amana node.
//!
//! Two things happen over the network:
//!
//! - **Commands** (list, create, upload, delete…) go to the node through its authenticated
//!   *control channel*. The node only accepts device keys its owner authorized.
//! - **Reads** go to the swarm. The node returns the list of chunks of the file (with their
//!   keys) and a short-lived device certificate; the client then connects to every peer the
//!   node trusts, downloads the chunks from whichever peers have them, and decrypts and verifies
//!   them locally. The node never relays the content of a file it is asked to read.
//!
//! The client never holds a space key, a seed or a community secret.

mod backend;
mod download;
mod key;
mod ranges;

use amana_shared_kernel::LockExt;
use std::{
    io::{Read, Write},
    sync::{Arc, Mutex},
    time::Duration,
};

use amana_net::{ControlClient, EndpointAddr, NetError, Network, NetworkConfig};
pub use amana_remote::{
    EnrollInfo, EnrollToken, IndexStat, JobInfo, JobState, JobsView, PairToken, ReaderInfo,
    RelayInfo, ShareReport, UsageInfo,
};
use amana_remote::{
    EntryDto, FileSummary, PutFile, RemoteReply, RemoteRequest, RemoteResponse, Session,
    SpaceSummary, StatusInfo, TreeEntryDto, VersionDto,
};
use tokio::runtime::Runtime;

pub use amana_net::{PathInfo, PathKind, RelaySettings, RelayState};
use backend::ClientBackend;
pub use download::{DownloadReport, PeerShare};
pub use key::ClientKey;
pub use ranges::RangeProgress;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("network: {0}")]
    Net(#[from] NetError),
    /// The node understood the request and refused or failed it.
    #[error("{0}")]
    Remote(String),
    #[error("{0}")]
    Invalid(String),
    #[error("input/output: {0}")]
    Io(#[from] std::io::Error),
    /// The node accepted the connection, then dropped the request: the usual sign of a key that is
    /// not (or no longer) authorized. A network failure mid-request looks the same.
    #[error(
        "the node closed the connection: is this client's key authorized? \
         (`amana remote authorize <key>` on the node)"
    )]
    Refused,
}

/// What a connection attempt found out: see [`Client::diagnose`].
#[derive(Clone, Debug)]
pub struct Diagnosis {
    /// The node the ticket points to.
    pub node_device: String,
    /// Direct addresses in the ticket.
    pub node_addresses: Vec<String>,
    /// Relay URLs in the ticket.
    pub node_relays: Vec<String>,
    /// The relay this client was given (none: it can only connect directly).
    pub own_relay: Option<String>,
    pub relay_states: Vec<RelayState>,
    pub paths: Vec<PathInfo>,
    pub reached: bool,
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

/// Options of a connection.
#[derive(Clone, Debug, Default)]
pub struct ClientOptions {
    /// Relay to reach nodes that are not directly reachable.
    pub relay: Option<RelaySettings>,
}

/// Decodes the `amana-peer:` ticket that `amana net info` prints.
pub fn decode_ticket(ticket: &str) -> Result<EndpointAddr, ClientError> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let token: String = ticket.split_whitespace().collect();
    let body = token
        .strip_prefix("amana-peer:")
        .ok_or_else(|| ClientError::Invalid("expected an `amana-peer:` ticket".into()))?;
    let bytes = URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| ClientError::Invalid("unreadable ticket (incomplete copy?)".into()))?;
    amana_shared_kernel::canonical::decode(&bytes)
        .map_err(|_| ClientError::Invalid("unreadable ticket (incomplete copy?)".into()))
}

/// A connection to a node. All methods are blocking.
pub struct Client {
    runtime: Runtime,
    network: Network,
    backend: Arc<ClientBackend>,
    node: EndpointAddr,
    control: Mutex<Option<ControlClient>>,
    /// The session of the last download: the node's answer is the same for every file of a
    /// gallery (hundreds of thumbnails), so it is asked for once in a while, not for each file.
    session: Mutex<Option<(std::time::Instant, Session)>>,
    /// The peers downloads come from, connected once for all the files.
    peers: Arc<download::Peers>,
    /// The relay this client was given, to show in a diagnosis.
    relay: Option<String>,
    /// The file being read by ranges (a video that plays), and the chunks of it read last.
    ranges: Arc<Mutex<Option<ranges::Open>>>,
    /// How many files have been opened for ranges: tells one opening from the next.
    range_opens: std::sync::atomic::AtomicU64,
}

/// How long a session is reused for downloads.
const SESSION_REUSE: Duration = Duration::from_secs(600);

impl Client {
    /// Prepares a client for the node at `ticket`. The connection is made on the first call.
    pub fn new(ticket: &str, key: &ClientKey, options: ClientOptions) -> Result<Self, ClientError> {
        let node = decode_ticket(ticket)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()?;
        let backend = Arc::new(ClientBackend::new(key.device_id()));
        let mut config = NetworkConfig::new(key.seed());
        config.listen = vec![std::net::SocketAddr::from(([0, 0, 0, 0], 0))];
        config.portmap = false;
        let relay = options.relay.as_ref().map(|r| r.url.clone());
        config.relay = options.relay;
        let network = runtime.block_on(Network::start(config, backend.clone()))?;
        Ok(Self {
            runtime,
            network,
            backend,
            node,
            control: Mutex::new(None),
            session: Mutex::new(None),
            peers: Arc::default(),
            relay,
            ranges: Arc::default(),
            range_opens: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// Like [`Client::new`], and reaches the node at once.
    pub fn connect(
        ticket: &str,
        key: &ClientKey,
        options: ClientOptions,
    ) -> Result<Self, ClientError> {
        let client = Self::new(ticket, key, options)?;
        client.status()?;
        Ok(client)
    }

    /// Tries to reach the node and reports everything known about the attempt, whether it worked
    /// or not: where the ticket points, the relay this client uses and how it answers, and the
    /// paths of the connection (direct address or relay). To find out *why* a node is not reached.
    pub fn diagnose(&self) -> Diagnosis {
        let started = std::time::Instant::now();
        let result = self.status();
        let elapsed_ms = started.elapsed().as_millis() as u64;
        // The relay link is made in the background: give it a moment before reading its state.
        if result.is_err() {
            std::thread::sleep(Duration::from_millis(500));
        }
        let paths = self
            .control
            .locked()
            .as_ref()
            .map(ControlClient::paths)
            .unwrap_or_default();
        Diagnosis {
            node_device: self.node.id.to_string(),
            node_addresses: self.node.ip_addrs().map(|a| a.to_string()).collect(),
            node_relays: self.node.relay_urls().map(|u| u.to_string()).collect(),
            own_relay: self.relay.clone(),
            relay_states: self.network.relay_status(),
            paths,
            reached: result.is_ok(),
            error: result.err().map(|e| e.to_string()),
            elapsed_ms,
        }
    }

    /// The device changed network (Wi-Fi to mobile data, or the reverse). Its addresses are looked
    /// at again, and the connection with the node, which went through the network that is gone, is
    /// closed (the calls under way fail at once): the next call makes it again, over the one that is there now.
    pub fn network_changed(&self) {
        // Closed, not only forgotten: a call under way (an upload, a download) holds the old
        // connection and would wait for its silence to time out; closed, it fails at once, and
        // the caller's retry goes over the new network.
        if let Some(old) = self.control.locked().take() {
            old.close();
        }
        self.peers.close_all();
        *self.session.locked() = None;
        self.runtime.block_on(self.network.network_changed());
    }

    /// The paths of the current connection, empty before the first call.
    pub fn paths(&self) -> Vec<PathInfo> {
        self.control
            .locked()
            .as_ref()
            .map(ControlClient::paths)
            .unwrap_or_default()
    }

    fn control(&self) -> Result<ControlClient, ClientError> {
        let mut slot = self.control.locked();
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        let c = self
            .runtime
            .block_on(self.network.connect_control(self.node.clone()))?;
        *slot = Some(c.clone());
        Ok(c)
    }

    fn call(
        &self,
        request: &RemoteRequest,
        upload: Option<Box<dyn Read + Send>>,
    ) -> Result<RemoteReply, ClientError> {
        let bytes = amana_remote::encode(request);
        let control = self.control()?;
        let response = match self.runtime.block_on(control.call(&bytes, upload, None)) {
            Ok(r) => r,
            Err(e) => {
                // The connection may be dead: reconnect at the next call.
                *self.control.locked() = None;
                return Err(refine(e));
            }
        };
        match amana_remote::decode::<RemoteResponse>(&response)
            .map_err(|e| ClientError::Invalid(e.to_string()))?
        {
            RemoteResponse::Ok(reply) => Ok(reply),
            // A key the node does not know used to be turned away at the connection, which the
            // callers know as `Refused` (and what to do about it): it is now answered here.
            RemoteResponse::Err(message) if message == NOT_AUTHORIZED => Err(ClientError::Refused),
            RemoteResponse::Err(message) => Err(ClientError::Remote(message)),
        }
    }

    /// First contact of a new account: the single-use code from the administrator's token, and
    /// the passphrase chosen. The reply (with the recovery phrase) is shown to this client
    /// only. Authorizes this client's key for the new account.
    pub fn enroll(&self, code: &str, passphrase: &str) -> Result<EnrollInfo, ClientError> {
        let request = RemoteRequest::Enroll {
            code: code.to_string(),
            passphrase: passphrase.to_string(),
        };
        match self.call(&request, None)? {
            RemoteReply::Enrolled(info) => Ok(info),
            other => unexpected(other),
        }
    }

    /// Connects this device to the account that issued the pairing code (from the `amana-pair:`
    /// token). Authorizes this client's key for that account, and returns the account's name.
    pub fn pair(&self, code: &str, label: &str) -> Result<String, ClientError> {
        let request = RemoteRequest::Pair {
            code: code.to_string(),
            label: label.to_string(),
        };
        match self.call(&request, None)? {
            RemoteReply::Paired(account) => Ok(account),
            other => unexpected(other),
        }
    }

    /// Unlocks this key's account after the daemon restarted.
    pub fn unlock(&self, passphrase: &str) -> Result<(), ClientError> {
        let request = RemoteRequest::Unlock {
            passphrase: passphrase.to_string(),
        };
        match self.call(&request, None)? {
            RemoteReply::Done => Ok(()),
            other => unexpected(other),
        }
    }

    /// Connects this device to an account with its name and passphrase, instead of a pairing
    /// code. Authorizes this client's key for that account, and returns the account's name.
    pub fn login(
        &self,
        account: &str,
        passphrase: &str,
        label: &str,
    ) -> Result<String, ClientError> {
        let request = RemoteRequest::Login {
            account: account.to_string(),
            passphrase: passphrase.to_string(),
            label: label.to_string(),
        };
        match self.call(&request, None)? {
            RemoteReply::Paired(account) => Ok(account),
            other => unexpected(other),
        }
    }

    /// Gives the node a secret of this device (64 hexadecimal characters), with which it can
    /// unlock the account for this device alone after a restart. Gone when the device is removed
    /// from the node.
    pub fn set_device_secret(&self, secret: &str) -> Result<(), ClientError> {
        let request = RemoteRequest::DeviceSlot {
            secret: secret.to_string(),
        };
        match self.call(&request, None)? {
            RemoteReply::Done => Ok(()),
            other => unexpected(other),
        }
    }

    /// Leaves the account: the node forgets this device and its unlock secret. The key can no
    /// longer be used without logging in again.
    pub fn logout(&self) -> Result<(), ClientError> {
        match self.call(&RemoteRequest::Logout, None)? {
            RemoteReply::Done => Ok(()),
            other => unexpected(other),
        }
    }

    /// Unlocks this key's account after a restart with the secret given to
    /// [`Client::set_device_secret`]. Succeeds when the account is already unlocked.
    pub fn unlock_with_secret(&self, secret: &str) -> Result<(), ClientError> {
        let request = RemoteRequest::UnlockWithSecret {
            secret: secret.to_string(),
        };
        match self.call(&request, None)? {
            RemoteReply::Done => Ok(()),
            other => unexpected(other),
        }
    }

    /// Shares one of my spaces (read-only) with accounts of the daemon (`all`: everybody).
    pub fn share(
        &self,
        space: &str,
        accounts: &[String],
        history: bool,
    ) -> Result<ShareReport, ClientError> {
        let request = RemoteRequest::SpaceShare {
            space: space.to_string(),
            accounts: accounts.to_vec(),
            history,
        };
        match self.call(&request, None)? {
            RemoteReply::Shared(report) => Ok(report),
            other => unexpected(other),
        }
    }

    /// Stops sharing one of my spaces with these accounts.
    pub fn unshare(&self, space: &str, accounts: &[String]) -> Result<ShareReport, ClientError> {
        let request = RemoteRequest::SpaceUnshare {
            space: space.to_string(),
            accounts: accounts.to_vec(),
        };
        match self.call(&request, None)? {
            RemoteReply::Shared(report) => Ok(report),
            other => unexpected(other),
        }
    }

    pub fn readers(&self, space: &str) -> Result<Vec<ReaderInfo>, ClientError> {
        let request = RemoteRequest::SpaceReaders {
            space: space.to_string(),
        };
        match self.call(&request, None)? {
            RemoteReply::Readers(readers) => Ok(readers),
            other => unexpected(other),
        }
    }

    /// Places one of my spaces under the administrator's care, or takes it back.
    pub fn manage(&self, space: &str, managed: bool) -> Result<(), ClientError> {
        let request = RemoteRequest::SpaceManage {
            space: space.to_string(),
            managed,
        };
        match self.call(&request, None)? {
            RemoteReply::Done => Ok(()),
            other => unexpected(other),
        }
    }

    /// Disk and quota picture of the account.
    pub fn usage(&self) -> Result<UsageInfo, ClientError> {
        match self.call(&RemoteRequest::Usage, None)? {
            RemoteReply::Usage(u) => Ok(u),
            other => unexpected(other),
        }
    }

    /// How to reach the node through its relay, when it has one (devices authorized on the node
    /// itself only).
    pub fn relay_info(&self) -> Result<Option<RelayInfo>, ClientError> {
        match self.call(&RemoteRequest::RelayInfo, None)? {
            RemoteReply::Relay(info) => Ok(info),
            other => unexpected(other),
        }
    }

    pub fn status(&self) -> Result<StatusInfo, ClientError> {
        match self.call(&RemoteRequest::Status, None)? {
            RemoteReply::Status(s) => Ok(s),
            other => unexpected(other),
        }
    }

    pub fn spaces(&self) -> Result<Vec<SpaceSummary>, ClientError> {
        match self.call(&RemoteRequest::SpaceList, None)? {
            RemoteReply::Spaces(s) => Ok(s),
            other => unexpected(other),
        }
    }

    pub fn space_create(&self, name: &str) -> Result<SpaceSummary, ClientError> {
        match self.call(&RemoteRequest::SpaceCreate { name: name.into() }, None)? {
            RemoteReply::Space(s) => Ok(s),
            other => unexpected(other),
        }
    }

    pub fn ls(&self, space: &str, path: &str) -> Result<Vec<EntryDto>, ClientError> {
        let request = RemoteRequest::FilesLs {
            space: space.into(),
            path: path.into(),
        };
        match self.call(&request, None)? {
            RemoteReply::Entries(e) => Ok(e),
            other => unexpected(other),
        }
    }

    /// Every file of the space, in every folder, with the hash of its content.
    pub fn tree(&self, space: &str) -> Result<Vec<TreeEntryDto>, ClientError> {
        match self.call(
            &RemoteRequest::FilesTree {
                space: space.into(),
            },
            None,
        )? {
            RemoteReply::Tree(t) => Ok(t),
            other => unexpected(other),
        }
    }

    /// Every picture of the space (any folder but the node's own `.thumbnails` and `.albums`), a
    /// page at a time: a gallery of tens of thousands does not fit in one message. A node that
    /// does not know the request (an older one) is asked for its whole tree instead.
    pub fn pictures(&self, space: &str) -> Result<Vec<TreeEntryDto>, ClientError> {
        self.pictures_in_pages(space, 3000)
    }

    /// The `count` pictures modified last, newest first: the node picks them, instead of sending
    /// the whole list for a screen that shows a few.
    pub fn pictures_recent(
        &self,
        space: &str,
        count: u32,
    ) -> Result<Vec<TreeEntryDto>, ClientError> {
        match self.call(
            &RemoteRequest::FilesPicturesRecent {
                space: space.into(),
                count,
            },
            None,
        )? {
            RemoteReply::Pictures { entries, .. } => Ok(entries),
            other => unexpected(other),
        }
    }

    /// [`Client::pictures`] with the size of a page given (for tests).
    #[doc(hidden)]
    pub fn pictures_in_pages(
        &self,
        space: &str,
        page: u32,
    ) -> Result<Vec<TreeEntryDto>, ClientError> {
        let mut all = Vec::new();
        let mut after = String::new();
        loop {
            let reply = self.call(
                &RemoteRequest::FilesPictures {
                    space: space.into(),
                    after: after.clone(),
                    limit: page,
                },
                None,
            );
            match reply {
                Ok(RemoteReply::Pictures { entries, next }) => {
                    all.extend(entries);
                    match next {
                        Some(n) => after = n,
                        None => return Ok(all),
                    }
                }
                Ok(other) => return unexpected(other),
                Err(ClientError::Remote(_)) if all.is_empty() => {
                    const PICTURES: [&str; 6] = ["jpg", "jpeg", "png", "gif", "webp", "bmp"];
                    return Ok(self
                        .tree(space)?
                        .into_iter()
                        .filter(|e| {
                            let first = e.path.split('/').next().unwrap_or("");
                            let ext = e.path.rsplit_once('.').map_or("", |(_, x)| x);
                            first != ".thumbnails"
                                && first != ".albums"
                                && PICTURES.iter().any(|p| ext.eq_ignore_ascii_case(p))
                        })
                        .collect());
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Every record of one kind of index of the space (`places`…) as (hash of the picture, body),
    /// a page at a time. A node that does not know the request gives a `ClientError::Remote`.
    pub fn index_records(
        &self,
        space: &str,
        kind: &str,
    ) -> Result<Vec<(String, Vec<u8>)>, ClientError> {
        let mut all = Vec::new();
        let mut after = 0;
        loop {
            match self.call(
                &RemoteRequest::IndexRecords {
                    space: space.into(),
                    kind: kind.into(),
                    after,
                    limit: 2000,
                },
                None,
            )? {
                RemoteReply::IndexRecords { records, next } => {
                    all.extend(records);
                    match next {
                        Some(n) => after = n,
                        None => return Ok(all),
                    }
                }
                other => return unexpected(other),
            }
        }
    }

    /// The pictures of a space that answer a search (a date, a place, a folder, a camera…), as the
    /// hashes of their content. A node that does not know the request gives a `ClientError::Remote`.
    pub fn search(&self, space: &str, query: &str) -> Result<Vec<String>, ClientError> {
        let mut all = Vec::new();
        let mut after = 0;
        loop {
            match self.call(
                &RemoteRequest::Search {
                    space: space.into(),
                    query: query.into(),
                    after,
                    limit: 5000,
                },
                None,
            )? {
                RemoteReply::SearchHits { hashes, next } => {
                    all.extend(hashes);
                    match next {
                        Some(n) => after = n,
                        None => return Ok(all),
                    }
                }
                other => return unexpected(other),
            }
        }
    }

    /// What the background work of the account (of every account, for the administrator) is doing.
    pub fn jobs(&self) -> Result<JobsView, ClientError> {
        self.jobs_call(RemoteRequest::Jobs)
    }

    /// Pauses a kind of background work (`thumbnails`, `places`…), or all of it (administrator).
    pub fn jobs_pause(&self, kind: Option<&str>) -> Result<JobsView, ClientError> {
        self.jobs_call(RemoteRequest::JobsPause {
            kind: kind.map(str::to_string),
        })
    }

    /// Lifts a pause (administrator).
    pub fn jobs_resume(&self, kind: Option<&str>) -> Result<JobsView, ClientError> {
        self.jobs_call(RemoteRequest::JobsResume {
            kind: kind.map(str::to_string),
        })
    }

    /// Looks for the work that is waiting (thumbnails, indexes) and does it now (administrator).
    pub fn jobs_run(&self) -> Result<JobsView, ClientError> {
        self.jobs_call(RemoteRequest::JobsRun)
    }

    /// Forgets the records of a kind of index and makes them again (administrator).
    pub fn jobs_rebuild(&self, kind: &str) -> Result<JobsView, ClientError> {
        self.jobs_call(RemoteRequest::JobsRebuild { kind: kind.into() })
    }

    /// Where each index stands in each space (of every account, for the administrator).
    pub fn index_status(&self) -> Result<Vec<IndexStat>, ClientError> {
        match self.call(&RemoteRequest::IndexStatus, None)? {
            RemoteReply::IndexStatus(stats) => Ok(stats),
            other => unexpected(other),
        }
    }

    fn jobs_call(&self, request: RemoteRequest) -> Result<JobsView, ClientError> {
        match self.call(&request, None)? {
            RemoteReply::Jobs(view) => Ok(view),
            other => unexpected(other),
        }
    }

    /// The thumbnails of several pictures at once (see [`RemoteRequest::FilesThumbnails`]): the
    /// ones found as (hash, JPEG), and the hashes that have none. Hashes in neither were left
    /// for a next call. A node that does not know the request gives a `ClientError::Remote`.
    #[allow(clippy::type_complexity)]
    pub fn thumbnails(
        &self,
        space: &str,
        hashes: &[String],
        size: u16,
    ) -> Result<(Vec<(String, Vec<u8>)>, Vec<String>), ClientError> {
        let reply = self.call(
            &RemoteRequest::FilesThumbnails {
                space: space.into(),
                hashes: hashes.to_vec(),
                size,
            },
            None,
        )?;
        match reply {
            RemoteReply::Thumbnails { found, missing } => Ok((found, missing)),
            other => unexpected(other),
        }
    }

    /// The description of a picture (JSON), `None` when the node has none (or does not know the request).
    pub fn picture_meta(&self, space: &str, hash: &str) -> Result<Option<Vec<u8>>, ClientError> {
        let request = RemoteRequest::FilesPictureMeta {
            space: space.into(),
            hash: hash.into(),
        };
        match self.call(&request, None)? {
            RemoteReply::PictureMeta(b) => Ok(Some(b).filter(|b| !b.is_empty())),
            other => unexpected(other),
        }
    }

    pub fn rm(&self, space: &str, path: &str) -> Result<(), ClientError> {
        let request = RemoteRequest::FilesRm {
            space: space.into(),
            path: path.into(),
        };
        match self.call(&request, None)? {
            RemoteReply::Done => Ok(()),
            other => unexpected(other),
        }
    }

    pub fn mkdir(&self, space: &str, path: &str) -> Result<(), ClientError> {
        let request = RemoteRequest::FilesMkdir {
            space: space.into(),
            path: path.into(),
        };
        match self.call(&request, None)? {
            RemoteReply::Done => Ok(()),
            other => unexpected(other),
        }
    }

    /// Renames or moves a file or a folder. Nothing is replaced: `to` must not exist.
    pub fn mv(&self, space: &str, from: &str, to: &str) -> Result<(), ClientError> {
        let request = RemoteRequest::FilesMv {
            space: space.into(),
            from: from.into(),
            to: to.into(),
        };
        match self.call(&request, None)? {
            RemoteReply::Done => Ok(()),
            other => unexpected(other),
        }
    }

    /// Number of the newest version of a space, `None` if it has none.
    pub fn latest_seq(&self, space: &str) -> Result<Option<u64>, ClientError> {
        match self.call(
            &RemoteRequest::FilesLatest {
                space: space.into(),
            },
            None,
        )? {
            RemoteReply::Latest(seq) => Ok(seq),
            other => unexpected(other),
        }
    }

    pub fn history(&self, space: &str) -> Result<Vec<VersionDto>, ClientError> {
        match self.call(
            &RemoteRequest::FilesHistory {
                space: space.into(),
            },
            None,
        )? {
            RemoteReply::History(h) => Ok(h),
            other => unexpected(other),
        }
    }

    /// Uploads a file: its content streams to the node, which chunks, encrypts and stores it.
    pub fn put(
        &self,
        space: &str,
        path: &str,
        content: impl Read + Send + 'static,
    ) -> Result<FileSummary, ClientError> {
        let request = RemoteRequest::FilesPut {
            space: space.into(),
            path: path.into(),
        };
        match self.call(&request, Some(Box::new(content)))? {
            RemoteReply::File(f) => Ok(f),
            other => unexpected(other),
        }
    }

    /// Uploads several files in **one** version of the space (see [`RemoteRequest::FilesPutMany`]):
    /// each is `(path, size, content)`, and its content must be exactly `size` bytes. All or
    /// nothing: if a content is shorter (the file changed since its size was read) or fails, the
    /// call fails and no version is published.
    pub fn put_many(
        &self,
        space: &str,
        files: Vec<(String, u64, Box<dyn Read + Send>)>,
    ) -> Result<Vec<FileSummary>, ClientError> {
        let request = RemoteRequest::FilesPutMany {
            space: space.into(),
            files: files
                .iter()
                .map(|(path, size, _)| PutFile {
                    path: path.clone(),
                    size: *size,
                })
                .collect(),
        };
        let body = OneAfterTheOther {
            parts: files
                .into_iter()
                .map(|(path, size, content)| Part {
                    path,
                    left: size,
                    content,
                })
                .collect(),
        };
        match self.call(&request, Some(Box::new(body)))? {
            RemoteReply::Files(f) => Ok(f),
            other => unexpected(other),
        }
    }

    /// Downloads a file from **every peer that has its chunks**, writing it to `out`.
    ///
    /// The file is verified (every chunk, then size and hash of the whole) as it is written;
    /// on error, `out` may hold a partial file and the caller must discard it.
    pub fn get(
        &self,
        space: &str,
        path: &str,
        out: &mut dyn Write,
    ) -> Result<DownloadReport, ClientError> {
        let record = match self.call(
            &RemoteRequest::FilesPlan {
                space: space.into(),
                path: path.into(),
            },
            None,
        )? {
            RemoteReply::Plan(r) => r,
            other => return unexpected(other),
        };
        let session = self.session()?;
        let done = self.runtime.block_on(download::download(
            &self.network,
            &session,
            &record,
            out,
            DownloadOptions::default(),
            &self.peers,
        ));
        if done.is_err() {
            // Its peers or its certificate may be the reason: ask again next time.
            *self.session.locked() = None;
            self.peers.clear();
        }
        done
    }

    /// The session for a download: the last one while it is recent (its certificate lasts an
    /// hour), else a new one from the node.
    fn session(&self) -> Result<Session, ClientError> {
        if let Some((at, session)) = &*self.session.locked() {
            if at.elapsed() < SESSION_REUSE {
                return Ok(session.clone());
            }
        }
        let session: Session = match self.call(&RemoteRequest::Session, None)? {
            RemoteReply::Session(s) => s,
            other => return unexpected(other),
        };
        self.backend.install(&session);
        *self.session.locked() = Some((std::time::Instant::now(), session.clone()));
        Ok(session)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let network = self.network.clone();
        self.runtime.block_on(async move {
            let _ = tokio::time::timeout(Duration::from_secs(2), network.shutdown()).await;
        });
    }
}

/// Parameters of a swarm download.
#[derive(Clone, Copy, Debug)]
pub struct DownloadOptions {
    /// Chunks downloaded at the same time.
    pub parallelism: usize,
    /// Maximum wait to connect to one peer.
    pub connect_timeout: Duration,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            parallelism: 8,
            connect_timeout: Duration::from_secs(15),
        }
    }
}

fn unexpected<T>(reply: RemoteReply) -> Result<T, ClientError> {
    Err(ClientError::Invalid(format!(
        "unexpected answer from the node: {reply:?}"
    )))
}

/// What the node answers to a key it does not know (`NodeError::NotAuthorized`'s message).
const NOT_AUTHORIZED: &str = "not authorized";

/// A refused control request looks like a closed connection: say what to do about it.
fn refine(e: NetError) -> ClientError {
    match e {
        NetError::Connect(_) | NetError::Io(_) | NetError::Protocol(_) => ClientError::Refused,
        other => ClientError::Net(other),
    }
}

/// One file of a batch upload: `left` bytes of `content` are still to be read.
struct Part {
    path: String,
    left: u64,
    content: Box<dyn Read + Send>,
}

/// The contents of the files of a batch upload, one after the other, each cut at the size that was
/// announced to the node. A content that ends before its size is an error: the node would
/// otherwise take the start of the next file for the end of this one.
struct OneAfterTheOther {
    parts: std::collections::VecDeque<Part>,
}

impl Read for OneAfterTheOther {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while let Some(part) = self.parts.front_mut() {
            if part.left == 0 {
                self.parts.pop_front();
                continue;
            }
            let ask = buf
                .len()
                .min(usize::try_from(part.left).unwrap_or(usize::MAX));
            let n = part.content.read(&mut buf[..ask])?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    format!("{} is shorter than when it was listed", part.path),
                ));
            }
            part.left -= n as u64;
            return Ok(n);
        }
        Ok(0)
    }
}

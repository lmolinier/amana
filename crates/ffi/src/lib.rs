//! Swift-facing surface of the Amana client (UniFFI).
//!
//! Everything is blocking: Swift calls it from a background queue. Transfers go through file
//! paths, because that is what a File Provider extension is handed and expects.

use std::{
    fs::File,
    io::Read,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use amana_client::{
    Client, ClientError, ClientKey, ClientOptions, EnrollToken, PairToken, RelayInfo, RelaySettings,
};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum AmanaError {
    /// The node does not know this device key: it must be authorized (`amana remote authorize`).
    #[error("{0}")]
    NotAuthorized(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    AlreadyExists(String),
    #[error("{0}")]
    Network(String),
    #[error("{0}")]
    Other(String),
}

impl From<ClientError> for AmanaError {
    fn from(e: ClientError) -> Self {
        let text = e.to_string();
        match e {
            ClientError::Refused => Self::NotAuthorized(text),
            ClientError::Net(_) => Self::Network(text),
            // The node's errors travel as text. Their wording is fixed, with what varies (a
            // name, a path) at the end: only the *start* of the message is looked at, so that a
            // file called `locked.txt` is not mistaken for a refusal.
            ClientError::Remote(_) => classify(&text),
            ClientError::Invalid(_) | ClientError::Io(_) => Self::Other(text),
        }
    }
}

fn classify(text: &str) -> AmanaError {
    let lower = text.to_lowercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| lower.starts_with(p));
    let owner_must_unlock =
        lower.starts_with("the account ") && lower.contains(" is locked: its owner");
    if lower.starts_with("not authorized") || owner_must_unlock {
        AmanaError::NotAuthorized(text.into())
    } else if starts(&[
        "already exists:",
        "a space with this name already exists:",
        "a directory already exists",
    ]) {
        AmanaError::AlreadyExists(text.into())
    } else if starts(&["not found:", "unknown space:", "unknown account:"]) {
        AmanaError::NotFound(text.into())
    } else {
        AmanaError::Other(text.into())
    }
}

impl From<std::io::Error> for AmanaError {
    fn from(e: std::io::Error) -> Self {
        Self::Other(e.to_string())
    }
}

/// How far a file read by ranges is buffered (see [`AmanaClient::range_progress`]).
#[derive(uniffi::Record)]
pub struct RangeProgress {
    /// The size of the file.
    pub size: u64,
    /// The bytes the network has brought since the file was opened.
    pub fetched: u64,
    /// Whether chunks are being fetched ahead now.
    pub fetching: bool,
    /// Where the parts held start, and where they end (the two lists have the same length).
    pub held_starts: Vec<u64>,
    pub held_ends: Vec<u64>,
}

#[derive(uniffi::Record)]
pub struct SpaceInfo {
    pub name: String,
    pub id: String,
    pub owned: bool,
}

#[derive(uniffi::Record)]
pub struct EntryInfo {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Unix seconds; 0 if unknown.
    pub modified: u64,
}

/// A thumbnail, by the hash of the picture's content.
#[derive(uniffi::Record)]
pub struct ThumbData {
    pub hash: String,
    pub jpeg: Vec<u8>,
}

/// The answer to a request for thumbnails: those found, and the hashes that have none (yet).
#[derive(uniffi::Record)]
pub struct ThumbBatch {
    pub found: Vec<ThumbData>,
    pub missing: Vec<String>,
}

/// What an index says of a picture, by the hash of its content.
#[derive(uniffi::Record)]
pub struct IndexRecord {
    pub hash: String,
    pub body: Vec<u8>,
}

/// A face of a person: the picture it is in (the hash of its content), where, as fractions of the
/// upright picture, and the key that names it in the corrections.
#[derive(uniffi::Record)]
pub struct PersonFace {
    pub picture: String,
    pub key: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub score: f32,
}

/// A person found in a space: the faces that are the same, the surest first, and the name somebody
/// gave it.
#[derive(uniffi::Record)]
pub struct Person {
    pub name: Option<String>,
    pub faces: Vec<PersonFace>,
}

/// One piece of background work of the node, in one space.
#[derive(uniffi::Record)]
pub struct JobDto {
    pub account: String,
    /// `thumbnails`, `places`, `facts`, `geo`…
    pub kind: String,
    pub space: String,
    /// `running`, `paused`, `idle` or `failed`.
    pub state: String,
    pub done: u64,
    pub failed: u64,
    pub total: u64,
    pub error: Option<String>,
    /// Unix seconds.
    pub started: u64,
    pub finished: u64,
}

/// Where one kind of index stands in one space.
#[derive(uniffi::Record)]
pub struct IndexDto {
    pub account: String,
    pub kind: String,
    pub space: String,
    pub enabled: bool,
    /// Pictures that have a thumbnail.
    pub pictures: u64,
    /// Pictures that have their record.
    pub done: u64,
    /// Of those, the records that say something (a position, a place, a date…).
    pub with_data: u64,
}

/// What the background work of the node is doing, and what is paused.
#[derive(uniffi::Record)]
pub struct JobsDto {
    pub paused_all: bool,
    pub paused: Vec<String>,
    pub jobs: Vec<JobDto>,
}

fn jobs_dto(view: amana_client::JobsView) -> JobsDto {
    use amana_client::JobState;
    JobsDto {
        paused_all: view.paused_all,
        paused: view.paused,
        jobs: view
            .jobs
            .into_iter()
            .map(|j| JobDto {
                account: j.account,
                kind: j.kind,
                space: j.space,
                state: match j.state {
                    JobState::Running => "running",
                    JobState::Paused => "paused",
                    JobState::Idle => "idle",
                    JobState::Failed => "failed",
                }
                .to_string(),
                done: j.done,
                failed: j.failed,
                total: j.total,
                error: j.error,
                started: j.started,
                finished: j.finished,
            })
            .collect(),
    }
}

/// A file of a space, found in any folder.
#[derive(uniffi::Record)]
pub struct TreeEntry {
    pub path: String,
    pub size: u64,
    pub modified: u64,
    pub content_hash: String,
}

#[derive(uniffi::Record)]
pub struct VersionInfo {
    pub seq: u64,
    pub timestamp: u64,
    pub author: String,
}

#[derive(uniffi::Record)]
pub struct FileInfo {
    pub size: u64,
    pub modified: u64,
    pub content_hash: String,
}

/// The hash of the content of a local file, written as the hashes of the node's files are
/// (`content_hash`): what tells whether a file of this phone is the same as one of the node.
/// The file is read in pieces; a big video does not go through memory.
#[uniffi::export]
pub fn hash_file(path: String) -> Result<String, AmanaError> {
    let mut file = File::open(path)?;
    let mut hasher = amana_crypto::Hasher::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher.finalize().to_string())
}

/// A new device key: 32 secret bytes. The app keeps them sealed by the phone's secure hardware
/// (never in a plain file) and gives them back to each call below, which keeps nothing on disk.
#[uniffi::export]
pub fn generate_device_key() -> Vec<u8> {
    ClientKey::generate().to_bytes().to_vec()
}

/// The public key of a device key. Authorize it on the node with
/// `amana remote authorize <public_key>`.
#[uniffi::export]
pub fn device_public_key(key: Vec<u8>) -> Result<String, AmanaError> {
    let key = ClientKey::from_bytes(&key)?;
    Ok(key.device_id().to_string())
}

/// What a successful pairing leaves the app: where to connect from now on, and for which account.
#[derive(uniffi::Record)]
pub struct Paired {
    /// The node's `amana-peer:` ticket, to keep: it carries the node's key, which the app then
    /// requires on every connection.
    pub ticket: String,
    pub account: String,
}

/// Connects this device to an account with the `amana-pair:` token the account's owner got from
/// the web page or `amana remote pair`. The device key (created if needed) is authorized for
/// that account; nothing needs to be typed on the node.
#[uniffi::export]
pub fn pair(token: String, key: Vec<u8>, label: String) -> Result<Paired, AmanaError> {
    let token = PairToken::parse(&token).ok_or_else(|| {
        AmanaError::Other("this is not a pairing code (it starts with amana-pair:)".into())
    })?;
    let key = ClientKey::from_bytes(&key)?;
    let client = Client::new(&token.ticket, &key, ClientOptions::default())?;
    let account = client.pair(&token.code, &label)?;
    Ok(Paired {
        ticket: token.ticket,
        account,
    })
}

/// Connects this device to an account with its name and passphrase, instead of a code: `ticket`
/// is the node's address (`amana-peer:…`, as `amana net info` prints it). The device key (created
/// if needed) is authorized for that account.
#[uniffi::export]
pub fn login(
    ticket: String,
    key: Vec<u8>,
    account: String,
    passphrase: String,
    label: String,
) -> Result<Paired, AmanaError> {
    let key = ClientKey::from_bytes(&key)?;
    let client = Client::new(&ticket, &key, ClientOptions::default())?;
    let account = client.login(account.trim(), &passphrase, &label)?;
    Ok(Paired {
        ticket: ticket.split_whitespace().collect(),
        account,
    })
}

/// Unlocks the account of this device with its passphrase, after the node restarted. Unlike
/// [`AmanaClient::connect`], it works while the account is locked.
#[uniffi::export]
pub fn unlock_account(
    ticket: String,
    key: Vec<u8>,
    relay: Option<RelayConfig>,
    passphrase: String,
) -> Result<(), AmanaError> {
    let key = ClientKey::from_bytes(&key)?;
    let options = ClientOptions {
        relay: relay.map(Into::into),
    };
    let client = Client::new(&ticket, &key, options)?;
    Ok(client.unlock(&passphrase)?)
}

/// The `amana-enroll:` token behind what was scanned or pasted: that token itself, or the
/// invitation link of the web page. `None` when it is neither.
#[uniffi::export]
pub fn invitation_token(text: String) -> Option<String> {
    EnrollToken::from_invitation(&text).map(|t| t.encode())
}

/// What a new account's owner is given, once.
#[derive(uniffi::Record)]
pub struct Enrolled {
    pub ticket: String,
    pub account: String,
    /// The 24 words that recover the account: shown once, the node keeps no copy.
    pub recovery_phrase: String,
}

/// Creates the account the invitation (`amana-enroll:` token) was issued for, with the passphrase
/// the person chose, and authorizes this device's key for it.
#[uniffi::export]
pub fn enroll(token: String, key: Vec<u8>, passphrase: String) -> Result<Enrolled, AmanaError> {
    let token = EnrollToken::parse(&token)
        .ok_or_else(|| AmanaError::Other("this is not an invitation".into()))?;
    let key = ClientKey::from_bytes(&key)?;
    let client = Client::new(&token.ticket, &key, ClientOptions::default())?;
    let info = client.enroll(&token.code, &passphrase)?;
    Ok(Enrolled {
        ticket: token.ticket,
        account: info.account,
        recovery_phrase: info.recovery_phrase,
    })
}

/// How to reach the node through its relay, for when no direct path exists (mobile data). The
/// app keeps it after a first connection on the home network, and gives it back at each connect.
#[derive(uniffi::Record)]
pub struct RelayConfig {
    pub url: String,
    pub quic_port: Option<u16>,
    pub auth_token: Option<String>,
    /// PEM certificates to trust besides the system's (a private relay).
    pub ca_pem: Option<Vec<u8>>,
}

impl From<RelayInfo> for RelayConfig {
    fn from(r: RelayInfo) -> Self {
        Self {
            url: r.url,
            quic_port: r.quic_port,
            auth_token: r.auth_token,
            ca_pem: r.ca_pem,
        }
    }
}

impl From<RelayConfig> for RelaySettings {
    fn from(r: RelayConfig) -> Self {
        let mut settings = RelaySettings::new(r.url);
        settings.quic_port = r.quic_port;
        settings.auth_token = r.auth_token;
        settings.extra_ca_pem = r.ca_pem;
        settings
    }
}

/// One path of a connection.
#[derive(uniffi::Record)]
pub struct PathReport {
    pub selected: bool,
    /// `direct` or `relay`.
    pub kind: String,
    /// `ip:port`, or the relay's URL.
    pub addr: String,
    pub rtt_ms: u64,
}

#[derive(uniffi::Record)]
pub struct RelayReport {
    pub url: String,
    pub connected: bool,
    pub error: Option<String>,
    /// The relay refused this device: why (wrong or missing token).
    pub denied: Option<String>,
}

/// Everything a connection attempt found out, for the app's diagnostic screen.
#[derive(uniffi::Record)]
pub struct Diagnosis {
    pub node_device: String,
    /// Direct addresses in the ticket.
    pub node_addresses: Vec<String>,
    /// Relay URLs in the ticket.
    pub node_relays: Vec<String>,
    /// The relay the app used (none: direct only).
    pub own_relay: Option<String>,
    pub relays: Vec<RelayReport>,
    pub paths: Vec<PathReport>,
    pub reached: bool,
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

fn path_report(p: amana_client::PathInfo) -> PathReport {
    PathReport {
        selected: p.selected,
        kind: match p.kind {
            amana_client::PathKind::Direct => "direct",
            amana_client::PathKind::Relay => "relay",
            amana_client::PathKind::Unknown => "other",
        }
        .into(),
        addr: p.addr,
        rtt_ms: p.rtt.as_millis() as u64,
    }
}

/// The IP addresses a node's ticket announces (its own network addresses, private and public),
/// without connecting: the app compares them with the network the phone is on to tell whether the
/// node is at home. Empty when the ticket cannot be read.
#[uniffi::export]
pub fn ticket_addresses(ticket: String) -> Vec<String> {
    amana_client::decode_ticket(&ticket)
        .map(|node| node.ip_addrs().map(|a| a.ip().to_string()).collect())
        .unwrap_or_default()
}

/// Tries to reach the node and says what happened, instead of failing: the ticket's addresses,
/// the relay used and how it answered, the path taken. Never raises: an unreachable node is the
/// very thing it is there to explain.
#[uniffi::export]
pub fn diagnose(ticket: String, key: Vec<u8>, relay: Option<RelayConfig>) -> Diagnosis {
    let failed = |message: String| Diagnosis {
        node_device: String::new(),
        node_addresses: vec![],
        node_relays: vec![],
        own_relay: None,
        relays: vec![],
        paths: vec![],
        reached: false,
        error: Some(message),
        elapsed_ms: 0,
    };
    let key = match ClientKey::from_bytes(&key) {
        Ok(key) => key,
        Err(e) => return failed(e.to_string()),
    };
    let options = ClientOptions {
        relay: relay.map(Into::into),
    };
    match Client::new(&ticket, &key, options) {
        Err(e) => failed(e.to_string()),
        Ok(client) => {
            let d = client.diagnose();
            Diagnosis {
                node_device: d.node_device,
                node_addresses: d.node_addresses,
                node_relays: d.node_relays,
                own_relay: d.own_relay,
                relays: d
                    .relay_states
                    .into_iter()
                    .map(|r| RelayReport {
                        url: r.url,
                        connected: r.connected,
                        error: r.error,
                        denied: r.denied,
                    })
                    .collect(),
                paths: d.paths.into_iter().map(path_report).collect(),
                reached: d.reached,
                error: d.error,
                elapsed_ms: d.elapsed_ms,
            }
        }
    }
}

#[derive(uniffi::Object)]
pub struct AmanaClient {
    inner: Client,
    /// Bytes of uploaded files handed to the connection so far, by all the uploads at once.
    sent: Arc<AtomicU64>,
}

/// A file of [`AmanaClient::upload_many`]: where it goes in the space, and where it is read from.
#[derive(uniffi::Record)]
pub struct UploadItem {
    pub path: String,
    pub source: String,
}

/// A file that counts the bytes read from it.
struct Counting {
    file: File,
    sent: Arc<AtomicU64>,
}

impl Read for Counting {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(buf)?;
        self.sent.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

#[uniffi::export]
impl AmanaClient {
    /// Connects to the node behind `ticket` (`amana-peer:…`) with the device `key` (see [`generate_device_key`]).
    #[uniffi::constructor]
    pub fn connect(
        ticket: String,
        key: Vec<u8>,
        relay: Option<RelayConfig>,
    ) -> Result<Arc<Self>, AmanaError> {
        let key = ClientKey::from_bytes(&key)?;
        let options = ClientOptions {
            relay: relay.map(Into::into),
        };
        let inner = Client::connect(&ticket, &key, options)?;
        Ok(Arc::new(Self {
            inner,
            sent: Arc::default(),
        }))
    }

    /// Like [`AmanaClient::connect`], and first unlocks the account with the secret this device
    /// gave the node (see [`AmanaClient::set_device_secret`]) if there is one: the account may
    /// be locked after a restart of the node, which `connect` alone would report as an error. A
    /// secret the node refuses (the device was removed, an older node) is left to `connect`'s
    /// own answer.
    #[uniffi::constructor]
    pub fn connect_unlocking(
        ticket: String,
        key: Vec<u8>,
        relay: Option<RelayConfig>,
        device_secret: Option<String>,
    ) -> Result<Arc<Self>, AmanaError> {
        let key = ClientKey::from_bytes(&key)?;
        let options = ClientOptions {
            relay: relay.map(Into::into),
        };
        let inner = Client::new(&ticket, &key, options)?;
        if let Some(secret) = device_secret {
            match inner.unlock_with_secret(&secret) {
                Ok(()) | Err(ClientError::Remote(_) | ClientError::Refused) => {}
                Err(e) => return Err(e.into()),
            }
        }
        inner.status()?;
        Ok(Arc::new(Self {
            inner,
            sent: Arc::default(),
        }))
    }

    /// Gives the node a secret of this device (64 hexadecimal characters), with which it unlocks
    /// the account for this device alone after a restart. The node forgets it when the device is
    /// removed from it.
    pub fn set_device_secret(&self, secret: String) -> Result<(), AmanaError> {
        Ok(self.inner.set_device_secret(&secret)?)
    }

    /// Leaves the account: the node forgets this device and its unlock secret.
    pub fn logout(&self) -> Result<(), AmanaError> {
        Ok(self.inner.logout()?)
    }

    /// The phone changed network (Wi-Fi, mobile data): the connection is made again over the new one.
    pub fn network_changed(&self) {
        self.inner.network_changed()
    }

    /// The paths of the connection with the node: the selected one is in use (a direct address,
    /// or the relay).
    pub fn paths(&self) -> Vec<PathReport> {
        self.inner.paths().into_iter().map(path_report).collect()
    }

    /// The relay of the node, if it has one and this device may use it. Asked while connected
    /// directly, so that the app can still reach the node later from another network.
    pub fn relay_info(&self) -> Result<Option<RelayConfig>, AmanaError> {
        Ok(self.inner.relay_info()?.map(Into::into))
    }

    /// Unlocks the account of this device after the node restarted.
    pub fn unlock(&self, passphrase: String) -> Result<(), AmanaError> {
        Ok(self.inner.unlock(&passphrase)?)
    }

    pub fn spaces(&self) -> Result<Vec<SpaceInfo>, AmanaError> {
        Ok(self
            .inner
            .spaces()?
            .into_iter()
            .map(|s| SpaceInfo {
                name: s.name,
                id: s.id,
                owned: s.owned,
            })
            .collect())
    }

    pub fn create_space(&self, name: String) -> Result<SpaceInfo, AmanaError> {
        let s = self.inner.space_create(&name)?;
        Ok(SpaceInfo {
            name: s.name,
            id: s.id,
            owned: s.owned,
        })
    }

    /// The entries directly under `path` (`""` for the root of the space).
    pub fn list(&self, space: String, path: String) -> Result<Vec<EntryInfo>, AmanaError> {
        Ok(self
            .inner
            .ls(&space, &path)?
            .into_iter()
            .map(|e| EntryInfo {
                is_dir: e.kind == "dir",
                name: e.name,
                size: e.size.unwrap_or(0),
                modified: e.modified.unwrap_or(0),
            })
            .collect())
    }

    /// Every file of the space, in every folder, with the hash of its content: what the photo
    /// gallery needs to find the thumbnails.
    pub fn tree(&self, space: String) -> Result<Vec<TreeEntry>, AmanaError> {
        Ok(self
            .inner
            .tree(&space)?
            .into_iter()
            .map(|e| TreeEntry {
                path: e.path,
                size: e.size,
                modified: e.modified,
                content_hash: e.content_hash,
            })
            .collect())
    }

    /// Every picture of the space, in every folder but the node's own `.thumbnails` and `.albums`,
    /// with the hash of its content: the photo gallery's list, read a page at a time.
    pub fn pictures(&self, space: String) -> Result<Vec<TreeEntry>, AmanaError> {
        Ok(self
            .inner
            .pictures(&space)?
            .into_iter()
            .map(|e| TreeEntry {
                path: e.path,
                size: e.size,
                modified: e.modified,
                content_hash: e.content_hash,
            })
            .collect())
    }

    /// The `count` pictures of the space modified last, newest first: for a screen that shows a
    /// few, without the whole list.
    pub fn pictures_recent(&self, space: String, count: u32) -> Result<Vec<TreeEntry>, AmanaError> {
        Ok(self
            .inner
            .pictures_recent(&space, count)?
            .into_iter()
            .map(|e| TreeEntry {
                path: e.path,
                size: e.size,
                modified: e.modified,
                content_hash: e.content_hash,
            })
            .collect())
    }

    /// Every record of one kind of index of the space (`places`…): what the node computed.
    pub fn index_records(
        &self,
        space: String,
        kind: String,
    ) -> Result<Vec<IndexRecord>, AmanaError> {
        Ok(self
            .inner
            .index_records(&space, &kind)?
            .into_iter()
            .map(|(hash, body)| IndexRecord { hash, body })
            .collect())
    }

    /// The persons of a space, from its `faces` index and what was corrected on it
    /// (`.index/_user/faces/`): the persons with a name and the `limit` biggest of the others, the
    /// biggest first; one is a group of at least `min_faces` faces, or has a name. Empty when the
    /// node has no such index (it is off, or the node is older).
    pub fn people(
        &self,
        space: String,
        min_faces: u32,
        limit: u32,
    ) -> Result<Vec<Person>, AmanaError> {
        let records = self.inner.index_records(&space, "faces")?;
        let corrections = self.face_corrections(&space)?;
        Ok(
            amana_faces::people(&records, &corrections, min_faces as usize, limit as usize)
                .into_iter()
                .map(|person| Person {
                    name: person.name,
                    faces: person
                        .faces
                        .into_iter()
                        .map(|a| PersonFace {
                            key: a.key(),
                            picture: a.picture,
                            x: a.bbox[0],
                            y: a.bbox[1],
                            width: a.bbox[2],
                            height: a.bbox[3],
                            score: a.score,
                        })
                        .collect(),
                })
                .collect(),
        )
    }

    /// Gives a name to the person `face` (a key of [`PersonFace`]) is in; an empty name takes it away.
    pub fn people_name(&self, space: String, face: String, name: String) -> Result<(), AmanaError> {
        self.correct(
            &space,
            "name",
            serde_json::json!({"face": face, "name": name}),
        )
    }

    /// Makes one person of the persons `a` and `b` are in.
    pub fn people_merge(&self, space: String, a: String, b: String) -> Result<(), AmanaError> {
        self.correct(&space, "merge", serde_json::json!({"a": a, "b": b}))
    }

    /// Puts `face` in the person `to` is in, or in nobody's when `to` is `None` (a mistake of the
    /// detector, or a face one does not want to see).
    pub fn people_move(
        &self,
        space: String,
        face: String,
        to: Option<String>,
    ) -> Result<(), AmanaError> {
        self.correct(&space, "move", serde_json::json!({"face": face, "to": to}))
    }

    /// What the background work of the node is doing (all of it for the administrator).
    pub fn jobs(&self) -> Result<JobsDto, AmanaError> {
        Ok(jobs_dto(self.inner.jobs()?))
    }

    /// Pauses a kind of background work, or all of it when `kind` is empty (administrator).
    pub fn jobs_pause(&self, kind: Option<String>) -> Result<JobsDto, AmanaError> {
        Ok(jobs_dto(self.inner.jobs_pause(kind.as_deref())?))
    }

    /// Looks for the work that is waiting and does it now (administrator).
    pub fn jobs_run(&self) -> Result<JobsDto, AmanaError> {
        Ok(jobs_dto(self.inner.jobs_run()?))
    }

    /// Forgets the records of a kind of index and makes them again (administrator).
    pub fn jobs_rebuild(&self, kind: String) -> Result<JobsDto, AmanaError> {
        Ok(jobs_dto(self.inner.jobs_rebuild(&kind)?))
    }

    /// Where each index stands in each space.
    pub fn index_status(&self) -> Result<Vec<IndexDto>, AmanaError> {
        Ok(self
            .inner
            .index_status()?
            .into_iter()
            .map(|s| IndexDto {
                account: s.account,
                kind: s.kind,
                space: s.space,
                enabled: s.enabled,
                pictures: s.pictures,
                done: s.done,
                with_data: s.with_data,
            })
            .collect())
    }

    /// Lifts a pause, for a kind or for all of it (administrator).
    pub fn jobs_resume(&self, kind: Option<String>) -> Result<JobsDto, AmanaError> {
        Ok(jobs_dto(self.inner.jobs_resume(kind.as_deref())?))
    }

    /// The pictures of the space that answer a search (a date, a place, a folder, a camera…): the
    /// hashes of their content.
    pub fn search(&self, space: String, query: String) -> Result<Vec<String>, AmanaError> {
        Ok(self.inner.search(&space, &query)?)
    }

    /// The thumbnails of several pictures in one round trip, at most `size` pixels on a side (0:
    /// as the node stores them). Hashes in neither list were left for a next call.
    pub fn thumbnails(
        &self,
        space: String,
        hashes: Vec<String>,
        size: u16,
    ) -> Result<ThumbBatch, AmanaError> {
        let (found, missing) = self.inner.thumbnails(&space, &hashes, size)?;
        Ok(ThumbBatch {
            found: found
                .into_iter()
                .map(|(hash, jpeg)| ThumbData { hash, jpeg })
                .collect(),
            missing,
        })
    }

    /// The description of a picture (JSON: `taken`, `camera`, `gps`…) as the node made it, `None`
    /// when it has none.
    pub fn picture_meta(&self, space: String, hash: String) -> Result<Option<Vec<u8>>, AmanaError> {
        Ok(self.inner.picture_meta(&space, &hash)?)
    }

    /// Number of the latest version of the space, `None` if it has none: the sync anchor the
    /// Finder asks about to know whether something changed.
    pub fn latest_seq(&self, space: String) -> Result<Option<u64>, AmanaError> {
        Ok(self.inner.latest_seq(&space)?)
    }

    pub fn history(&self, space: String) -> Result<Vec<VersionInfo>, AmanaError> {
        Ok(self
            .inner
            .history(&space)?
            .into_iter()
            .map(|v| VersionInfo {
                seq: v.seq,
                timestamp: v.timestamp,
                author: v.author,
            })
            .collect())
    }

    /// Bytes of files sent so far, counted as they leave for the node: the uploads in progress
    /// are included, partly sent.
    pub fn bytes_sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }

    /// Uploads the local file `source` as `path` in the space.
    pub fn upload(
        &self,
        space: String,
        path: String,
        source: String,
    ) -> Result<FileInfo, AmanaError> {
        let file = Counting {
            file: File::open(source)?,
            sent: self.sent.clone(),
        };
        let f = self.inner.put(&space, &path, file)?;
        Ok(FileInfo {
            size: f.size,
            modified: f.modified,
            content_hash: f.content_hash,
        })
    }

    /// Uploads several local files in **one** version of the space: each item is put at its
    /// `path` from its local `source`. All or nothing: if a file cannot be read, or has changed
    /// since it was listed, nothing is published and the call fails (upload the files one by one
    /// to find which). The files are opened first, so one that is gone fails before anything is sent.
    pub fn upload_many(
        &self,
        space: String,
        items: Vec<UploadItem>,
    ) -> Result<Vec<FileInfo>, AmanaError> {
        let mut files: Vec<(String, u64, Box<dyn std::io::Read + Send>)> =
            Vec::with_capacity(items.len());
        for item in items {
            let file = File::open(&item.source)?;
            let size = file.metadata()?.len();
            let content = Counting {
                file,
                sent: self.sent.clone(),
            };
            files.push((item.path, size, Box::new(content)));
        }
        Ok(self
            .inner
            .put_many(&space, files)?
            .into_iter()
            .map(|f| FileInfo {
                size: f.size,
                modified: f.modified,
                content_hash: f.content_hash,
            })
            .collect())
    }

    /// Downloads `path` from the swarm to the local file `destination` (verified as written; the
    /// partial file is removed on error).
    pub fn download(
        &self,
        space: String,
        path: String,
        destination: String,
    ) -> Result<FileInfo, AmanaError> {
        let mut out = File::create(&destination)?;
        match self.inner.get(&space, &path, &mut out) {
            Ok(r) => Ok(FileInfo {
                size: r.size,
                modified: r.modified,
                content_hash: r.content_hash,
            }),
            Err(e) => {
                drop(out);
                let _ = std::fs::remove_file(&destination);
                Err(e.into())
            }
        }
    }

    /// Opens a file to be read by ranges (see [`AmanaClient::read_range`]) and gives its size.
    pub fn open_range(&self, space: String, path: String) -> Result<u64, AmanaError> {
        Ok(self.inner.open_range(&space, &path)?)
    }

    /// How far the file being read by ranges is buffered, or nothing if it is not that one.
    pub fn range_progress(&self, space: String, path: String) -> Option<RangeProgress> {
        let p = self.inner.range_progress(&space, &path)?;
        Some(RangeProgress {
            size: p.size,
            fetched: p.fetched,
            fetching: p.fetching,
            held_starts: p.held.iter().map(|(a, _)| *a).collect(),
            held_ends: p.held.iter().map(|(_, b)| *b).collect(),
        })
    }

    /// Reads up to `len` bytes of a file from `offset`, fetching only the chunks that hold them
    /// (a player's reads: a video starts at once and can jump). Less at the end, nothing past it.
    pub fn read_range(
        &self,
        space: String,
        path: String,
        offset: u64,
        len: u32,
    ) -> Result<Vec<u8>, AmanaError> {
        Ok(self.inner.read_range(&space, &path, offset, len as usize)?)
    }

    /// Creates an empty folder (and the folders above it).
    pub fn make_dir(&self, space: String, path: String) -> Result<(), AmanaError> {
        Ok(self.inner.mkdir(&space, &path)?)
    }

    /// Renames or moves a file or a folder inside a space. Nothing is replaced.
    pub fn rename(&self, space: String, from: String, to: String) -> Result<(), AmanaError> {
        Ok(self.inner.mv(&space, &from, &to)?)
    }

    pub fn delete(&self, space: String, path: String) -> Result<(), AmanaError> {
        Ok(self.inner.rm(&space, &path)?)
    }
}

impl AmanaClient {
    /// The corrections made on the faces of a space, as they are in its files.
    fn face_corrections(&self, space: &str) -> Result<Vec<amana_faces::Correction>, AmanaError> {
        let entries = match self.inner.ls(space, amana_faces::DIR) {
            Ok(entries) => entries,
            Err(e) => {
                return match AmanaError::from(e) {
                    AmanaError::NotFound(_) => Ok(Vec::new()),
                    other => Err(other),
                }
            }
        };
        let mut found = Vec::new();
        for entry in entries
            .iter()
            .filter(|e| e.kind != "dir" && e.name.ends_with(".json"))
        {
            let mut bytes = Vec::new();
            self.inner.get(
                space,
                &format!("{}/{}", amana_faces::DIR, entry.name),
                &mut bytes,
            )?;
            // A file that is not a correction (or of a later version) is left out, not an error.
            if let Ok(c) = serde_json::from_slice::<amana_faces::Correction>(&bytes) {
                found.push(c);
            }
        }
        Ok(found)
    }

    /// Records a correction of the faces: a small file of its own, so that two devices correcting
    /// at once never overwrite each other.
    fn correct(&self, space: &str, op: &str, args: serde_json::Value) -> Result<(), AmanaError> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let salt = now.subsec_nanos()
            ^ N.fetch_add(1, Ordering::Relaxed).rotate_left(16)
            ^ std::process::id();
        let c = amana_faces::Correction::new(now.as_millis() as u64, salt, op, args);
        let json = serde_json::to_vec(&c).map_err(|e| AmanaError::Other(e.to_string()))?;
        self.inner.put(
            space,
            &amana_faces::Correction::path(&c.id),
            std::io::Cursor::new(json),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(e: ClientError) -> &'static str {
        match AmanaError::from(e) {
            AmanaError::NotAuthorized(_) => "not_authorized",
            AmanaError::NotFound(_) => "not_found",
            AmanaError::AlreadyExists(_) => "already_exists",
            AmanaError::Network(_) => "network",
            AmanaError::Other(_) => "other",
        }
    }

    fn remote(text: &str) -> &'static str {
        kind(ClientError::Remote(text.into()))
    }

    /// The apps branch on these kinds: the node's wording must keep landing on the same one.
    #[test]
    fn the_nodes_messages_keep_their_kind() {
        assert_eq!(kind(ClientError::Refused), "not_authorized");
        assert_eq!(remote("not authorized"), "not_authorized");
        assert_eq!(
            remote("the account alice is locked: its owner must unlock it (`amana remote unlock`)"),
            "not_authorized"
        );
        assert_eq!(remote("not found: docs/a.txt"), "not_found");
        assert_eq!(remote("unknown space: photos"), "not_found");
        assert_eq!(remote("already exists: docs/a.txt"), "already_exists");
        assert_eq!(
            remote("a space with this name already exists: docs"),
            "already_exists"
        );
        assert_eq!(
            remote("storage quota exceeded (1 bytes used out of 1)"),
            "other"
        );
    }

    /// A name in the message must not change its meaning.
    #[test]
    fn a_name_in_the_message_does_not_change_its_kind() {
        assert_eq!(remote("not found: locked.txt"), "not_found");
        assert_eq!(remote("invalid path: not found/authorized"), "other");
        assert_eq!(remote("already exists: not found"), "already_exists");
    }
}

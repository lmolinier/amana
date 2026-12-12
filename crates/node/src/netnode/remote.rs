//! Remote control channel: what a thin client (`amana --remote`) may ask this node.
//!
//! A client is a **device key** the owner authorized explicitly (`amana remote authorize`).
//! This allowlist is independent of communities: being a community member gives no access to the
//! control channel. The vocabulary ([`RemoteRequest`]) is minimal and returns no space key.
//!
//! Reading does not go through the node. The node hands the client a short-lived device
//! certificate (see [`Node::remote_session`]) and the list of peers it trusts; the client then
//! joins the swarm as one more device of this member and downloads chunks from every peer that
//! has them, decrypting locally with the per-chunk keys of the file it asked for.

use amana_shared_kernel::LockExt;
use std::io::Read;

use amana_net::{ControlHandler, ControlReply};
use amana_remote::{
    PlanPeer, RemoteReply, RemoteRequest, RemoteResponse, Session, MAX_REMOTE_LABEL,
};

use super::*;

/// The thumbnails found (content hash, JPEG bytes) and the hashes that have none.
type ThumbsFound = (Vec<(String, Vec<u8>)>, Vec<String>);
/// A page of an index: (picture, body) and where the next page starts.
type IndexPage = (Vec<(String, Vec<u8>)>, Option<u64>);
/// A page of search hits (content hashes) and where the next page starts.
type SearchPage = (Vec<String>, Option<u64>);
use crate::{accounts::Accounts, dto::RemoteClientInfo};

/// Lifetime of the device certificate handed to a client. A revoked client keeps this much
/// access to **peers** (they only check the certificate): the control channel itself is cut at
/// once.
pub(crate) const SESSION_TTL_SECS: u64 = 3600;

fn check_label(label: &str) -> Result<&str, NodeError> {
    let label = label.trim();
    if label.is_empty()
        || label.chars().count() > MAX_REMOTE_LABEL
        || label.chars().any(char::is_control)
    {
        return Err(NodeError::Invalid(format!(
            "invalid label (1 to {MAX_REMOTE_LABEL} characters, no control characters)"
        )));
    }
    Ok(label)
}

const REMOTE_CLIENTS_FILE: &str = "remote-clients.json";

pub(crate) struct RemoteHandler {
    pub(crate) node: Weak<Node>,
}

impl ControlHandler for RemoteHandler {
    /// Any key may open the control channel: it can then do nothing but what `route` allows a
    /// stranger (use a pairing code, an enrollment code, or log in with an account's passphrase).
    /// Guesses are limited per key and per account, not by keeping strangers out.
    fn authorize(&self, _device: &DeviceId) -> bool {
        self.node.upgrade().is_some()
    }

    fn handle(
        &self,
        device: &DeviceId,
        request: &[u8],
        upload: &mut dyn Read,
    ) -> Result<ControlReply, String> {
        let node = self.node.upgrade().ok_or("the node is stopped")?;
        let request: RemoteRequest = amana_remote::decode(request).map_err(|e| e.to_string())?;
        let outcome = route(&node, device, request, upload);
        let response = match outcome {
            Ok(reply) => RemoteResponse::Ok(reply),
            Err(e) => RemoteResponse::Err(e.to_string()),
        };
        Ok(ControlReply {
            response: amana_remote::encode(&response),
            download: None,
        })
    }
}

/// Sends the request to the node that must answer it.
///
/// A key authorized on this node is served by it. Otherwise, on a daemon with accounts, the key
/// belongs to an account (served by that account's node, or only allowed to unlock it while it
/// is locked) or it is a new person enrolling with a single-use code.
fn route(
    node: &Arc<Node>,
    device: &DeviceId,
    request: RemoteRequest,
    upload: &mut dyn Read,
) -> Result<RemoteReply, NodeError> {
    if let RemoteRequest::Pair { code, label } = request {
        return on_plain_thread(|| node.pair_redeem(&device.to_string(), &code, &label))
            .map(RemoteReply::Paired);
    }
    if let RemoteRequest::Login {
        account,
        passphrase,
        label,
    } = request
    {
        return on_plain_thread(|| {
            node.remote_login(&device.to_string(), &account, &passphrase, &label)
        })
        .map(RemoteReply::Paired);
    }
    if node.remote_is_authorized(device) {
        if matches!(request, RemoteRequest::RelayInfo) {
            return Ok(RemoteReply::Relay(node.relay_info()));
        }
        return serve(node, node.accounts(), "admin", device, request, upload);
    }
    let Some(accounts) = node.accounts().cloned() else {
        return Err(NodeError::NotAuthorized);
    };
    if let RemoteRequest::Enroll { code, passphrase } = request {
        return on_plain_thread(|| accounts.enroll(Some(device), &code, &passphrase))
            .map(RemoteReply::Enrolled);
    }
    let Some(name) = accounts.account_of(device) else {
        return Err(NodeError::NotAuthorized);
    };
    match (accounts.node(&name), request) {
        (Some(account), request) => {
            serve(&account, Some(&accounts), &name, device, request, upload)
        }
        (None, RemoteRequest::Unlock { passphrase }) => {
            on_plain_thread(|| accounts.unlock(&name, &passphrase).map(|_| ()))
                .map(|()| RemoteReply::Done)
        }
        (None, RemoteRequest::UnlockWithSecret { secret }) => {
            let secret = parse_secret(&secret)?;
            on_plain_thread(|| {
                accounts
                    .unlock_with_secret(&name, device, &secret)
                    .map(|_| ())
            })
            .map(|()| RemoteReply::Done)
        }
        (None, _) => Err(NodeError::AccountLocked(name)),
    }
}

/// Runs `work` on a plain thread: node operations that reach the network must not run inside
/// the runtime's blocking pool, where the control handler is called.
fn on_plain_thread<T: Send>(
    work: impl FnOnce() -> Result<T, NodeError> + Send,
) -> Result<T, NodeError> {
    std::thread::scope(|scope| {
        scope
            .spawn(work)
            .join()
            .unwrap_or_else(|_| Err(NodeError::Invalid("internal error".into())))
    })
}

/// Serves a request for `owner`'s account, handled by its `node`.
fn serve(
    node: &Arc<Node>,
    accounts: Option<&Arc<Accounts>>,
    owner: &str,
    device: &DeviceId,
    request: RemoteRequest,
    upload: &mut dyn Read,
) -> Result<RemoteReply, NodeError> {
    let family =
        || accounts.ok_or_else(|| NodeError::Invalid("this daemon has no family accounts".into()));
    match request {
        // Sharing between accounts: always on the caller's own spaces.
        RemoteRequest::SpaceShare {
            space,
            accounts: with,
            history,
        } => on_plain_thread(|| family()?.share(owner, &space, &with, history, false))
            .map(RemoteReply::Shared),
        RemoteRequest::SpaceUnshare {
            space,
            accounts: from,
        } => on_plain_thread(|| family()?.unshare(owner, &space, &from, false))
            .map(RemoteReply::Shared),
        RemoteRequest::SpaceReaders { space } => {
            on_plain_thread(|| family()?.readers(owner, &space, false)).map(RemoteReply::Readers)
        }
        RemoteRequest::SpaceManage { space, managed } => {
            on_plain_thread(|| family()?.set_managed(owner, &space, managed))
                .map(|()| RemoteReply::Done)
        }
        // The upload reader is not `Send`: write on this thread. Only owned spaces accept
        // writes, so no network round trip is involved.
        RemoteRequest::FilesPut { space, path } => {
            node.add_file(&space, &path, upload).map(RemoteReply::File)
        }
        RemoteRequest::FilesPutMany { space, files } => node
            .add_files_from(
                &space,
                files.into_iter().map(|f| (f.path, f.size)).collect(),
                upload,
            )
            .map(RemoteReply::Files),
        // The background work is the daemon's: every account sees its own, the administrator
        // sees and controls all of it.
        RemoteRequest::Jobs => Ok(RemoteReply::Jobs(
            node.jobs_view(owner == crate::ADMIN_ACCOUNT),
        )),
        RemoteRequest::IndexStatus => {
            let all = owner == crate::ADMIN_ACCOUNT;
            on_plain_thread(|| Ok(node.index_status(all))).map(RemoteReply::IndexStatus)
        }
        RemoteRequest::JobsPause { .. }
        | RemoteRequest::JobsResume { .. }
        | RemoteRequest::JobsRun
        | RemoteRequest::JobsRebuild { .. }
            if owner != crate::ADMIN_ACCOUNT =>
        {
            Err(NodeError::Invalid(
                "only the administrator controls the background work".into(),
            ))
        }
        RemoteRequest::JobsRun => {
            node.rescan()?;
            Ok(RemoteReply::Jobs(node.jobs_view(true)))
        }
        RemoteRequest::JobsRebuild { kind } => {
            on_plain_thread(|| node.index_rebuild(&kind))?;
            Ok(RemoteReply::Jobs(node.jobs_view(true)))
        }
        RemoteRequest::JobsPause { kind } => {
            node.jobs_pause(kind.as_deref());
            Ok(RemoteReply::Jobs(node.jobs_view(true)))
        }
        RemoteRequest::JobsResume { kind } => {
            node.jobs_resume(kind.as_deref());
            Ok(RemoteReply::Jobs(node.jobs_view(true)))
        }
        other => {
            let device = *device;
            // Reads of shared spaces fetch from peers, which must not happen inside the
            // runtime's blocking pool: use a plain thread.
            on_plain_thread(|| node.remote_execute(&device, other))
        }
    }
}

impl Node {
    /// The relay of this node, for a device authorized on it.
    fn relay_info(&self) -> Option<amana_remote::RelayInfo> {
        let net = self.net()?;
        let relay = net.relay.as_ref()?;
        Some(amana_remote::RelayInfo {
            url: relay.url.clone(),
            quic_port: relay.quic_port,
            auth_token: relay.auth_token.clone(),
            ca_pem: relay.extra_ca_pem.clone(),
        })
    }

    fn remote_execute(
        &self,
        device: &DeviceId,
        request: RemoteRequest,
    ) -> Result<RemoteReply, NodeError> {
        Ok(match request {
            RemoteRequest::Status => RemoteReply::Status(self.status()),
            RemoteRequest::SpaceList => RemoteReply::Spaces(self.spaces()),
            RemoteRequest::SpaceCreate { name } => RemoteReply::Space(self.create_space(&name)?),
            RemoteRequest::FilesLs { space, path } => {
                RemoteReply::Entries(self.list(&space, &path)?)
            }
            RemoteRequest::FilesRm { space, path } => {
                self.remove(&space, &path)?;
                RemoteReply::Done
            }
            RemoteRequest::FilesMkdir { space, path } => {
                self.make_dir(&space, &path)?;
                RemoteReply::Done
            }
            RemoteRequest::FilesMv { space, from, to } => {
                self.rename(&space, &from, &to)?;
                RemoteReply::Done
            }
            RemoteRequest::FilesTree { space } => RemoteReply::Tree(self.tree(&space)?),
            RemoteRequest::FilesPictures {
                space,
                after,
                limit,
            } => {
                let (entries, next) = self.pictures_page(&space, &after, limit)?;
                RemoteReply::Pictures { entries, next }
            }
            RemoteRequest::FilesPicturesRecent { space, count } => {
                let mut all = self.picture_list(&space, false)?.as_ref().clone();
                all.sort_by(|a, b| {
                    b.modified
                        .cmp(&a.modified)
                        .then_with(|| b.path.cmp(&a.path))
                });
                all.truncate((count as usize).clamp(1, 100));
                RemoteReply::Pictures {
                    entries: all,
                    next: None,
                }
            }
            RemoteRequest::FilesThumbnails {
                space,
                hashes,
                size,
            } => {
                let (found, missing) = self.thumbnails(&space, &hashes, size)?;
                RemoteReply::Thumbnails { found, missing }
            }
            RemoteRequest::FilesPictureMeta { space, hash } => {
                self.space(&space)?;
                let stem: String = hash.chars().filter(char::is_ascii_alphanumeric).collect();
                RemoteReply::PictureMeta(
                    crate::sheets::meta(self, &space, &stem).unwrap_or_default(),
                )
            }
            RemoteRequest::IndexRecords {
                space,
                kind,
                after,
                limit,
            } => {
                let (records, next) = self.index_page(&space, &kind, after, limit)?;
                RemoteReply::IndexRecords { records, next }
            }
            RemoteRequest::Search {
                space,
                query,
                after,
                limit,
            } => {
                let (hashes, next) = self.search_page(&space, &query, after, limit)?;
                RemoteReply::SearchHits { hashes, next }
            }
            RemoteRequest::FilesHistory { space } => RemoteReply::History(self.history(&space)?),
            RemoteRequest::FilesLatest { space } => RemoteReply::Latest(self.latest_seq(&space)?),
            RemoteRequest::FilesPlan { space, path } => {
                RemoteReply::Plan(self.file_record(&space, &path)?)
            }
            RemoteRequest::Session => RemoteReply::Session(self.remote_session(device)?),
            RemoteRequest::Usage => RemoteReply::Usage(self.usage()),
            RemoteRequest::FilesPut { .. } | RemoteRequest::FilesPutMany { .. } => {
                return Err(NodeError::Invalid("upload without a body".into()))
            }
            RemoteRequest::SpaceShare { .. }
            | RemoteRequest::SpaceUnshare { .. }
            | RemoteRequest::SpaceReaders { .. }
            | RemoteRequest::SpaceManage { .. }
            | RemoteRequest::Jobs
            | RemoteRequest::IndexStatus
            | RemoteRequest::JobsRun
            | RemoteRequest::JobsRebuild { .. }
            | RemoteRequest::JobsPause { .. }
            | RemoteRequest::JobsResume { .. } => {
                return Err(NodeError::Invalid("internal routing error".into()))
            }
            RemoteRequest::RelayInfo => {
                return Err(NodeError::NotAuthorized);
            }
            RemoteRequest::DeviceSlot { secret } => {
                self.device_slot_set(device, &parse_secret(&secret)?)?;
                RemoteReply::Done
            }
            RemoteRequest::Logout => {
                self.remote_revoke(&device.to_string())?;
                RemoteReply::Done
            }
            // Already unlocked: what the device wanted.
            RemoteRequest::UnlockWithSecret { .. } => RemoteReply::Done,
            RemoteRequest::Enroll { .. }
            | RemoteRequest::Unlock { .. }
            | RemoteRequest::Login { .. }
            | RemoteRequest::Pair { .. } => {
                return Err(NodeError::Invalid(
                    "not applicable: this account is already enrolled and unlocked".into(),
                ))
            }
        })
    }

    /// Every file of a space, in every folder.
    fn tree(&self, space: &str) -> Result<Vec<amana_remote::TreeEntryDto>, NodeError> {
        let mut found = Vec::new();
        let mut folders = vec![String::new()];
        while let Some(dir) = folders.pop() {
            for entry in self.list_detailed(space, &dir)? {
                let path = if dir.is_empty() {
                    entry.name
                } else {
                    format!("{dir}/{}", entry.name)
                };
                if entry.is_dir {
                    folders.push(path);
                } else if let Some(content_hash) = entry.content_hash {
                    found.push(amana_remote::TreeEntryDto {
                        path,
                        size: entry.size.unwrap_or(0),
                        modified: entry.modified.unwrap_or(0),
                        content_hash,
                    });
                }
            }
        }
        found.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(found)
    }

    /// A page of the records of an index: `after` records are skipped, at most `limit` (and about
    /// 2 MiB) are sent. The kind names a folder: nothing else is read through it.
    fn index_page(
        &self,
        space: &str,
        kind: &str,
        after: u64,
        limit: u32,
    ) -> Result<IndexPage, NodeError> {
        const BUDGET: usize = 2 * 1024 * 1024;
        self.space(space)?;
        if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(NodeError::Invalid("index kind".into()));
        }
        let limit = (limit as usize).clamp(1, 5000);
        let store = crate::index_store::Store::new(self, space, kind);
        let mut records = Vec::new();
        let (mut seen, mut bytes, mut more) = (0u64, 0usize, false);
        store.each(|_, stem, body| {
            seen += 1;
            if seen <= after {
                return;
            }
            if more || records.len() >= limit || bytes + body.len() > BUDGET {
                more = true;
                return;
            }
            bytes += body.len();
            records.push((stem.to_string(), body.to_vec()));
        });
        let next = more.then_some(after + records.len() as u64);
        Ok((records, next))
    }

    /// The thumbnails of several pictures at once. They are read by a few threads together (on a
    /// network disk each file is a round trip), shrunk if a smaller size is asked for, and the
    /// reply stops when it is full: what is left out is not mentioned, the client asks again.
    fn thumbnails(
        &self,
        space: &str,
        hashes: &[String],
        size: u16,
    ) -> Result<ThumbsFound, NodeError> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        const MAX_HASHES: usize = 96;
        const BUDGET: usize = 3 * 1024 * 1024;
        const WORKERS: usize = 8;

        self.space(space)?;
        let side = if size == 0 {
            0
        } else {
            u32::from(size).clamp(16, 512)
        };
        let stems: Vec<String> = hashes
            .iter()
            .take(MAX_HASHES)
            .map(|h| h.chars().filter(char::is_ascii_alphanumeric).collect())
            .collect();
        let next = AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<Vec<u8>>>> =
            stems.iter().map(|_| Default::default()).collect();
        std::thread::scope(|scope| {
            for _ in 0..WORKERS.min(stems.len()) {
                scope.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= stems.len() {
                        break;
                    }
                    let bytes = self.thumbnail_bytes(space, &stems[i], side);
                    *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = bytes;
                });
            }
        });
        let (mut found, mut missing, mut total) = (Vec::new(), Vec::new(), 0usize);
        for (i, slot) in slots.into_iter().enumerate() {
            let bytes = slot.into_inner().unwrap_or_else(|e| e.into_inner());
            match bytes {
                Some(b) => {
                    if total + b.len() > BUDGET && !found.is_empty() {
                        break;
                    }
                    total += b.len();
                    found.push((hashes[i].clone(), b));
                }
                None => missing.push(hashes[i].clone()),
            }
        }
        Ok((found, missing))
    }

    /// One thumbnail at `side` pixels (0: as stored), from what was made before if possible.
    fn thumbnail_bytes(&self, space: &str, stem: &str, side: u32) -> Option<Vec<u8>> {
        type Key = (String, String, String, u32);
        type Made = (std::collections::HashMap<Key, Arc<Vec<u8>>>, usize);
        static MADE: std::sync::LazyLock<std::sync::Mutex<Made>> =
            std::sync::LazyLock::new(Default::default);
        // 8% of the memory objective of the process (24 MB without one).
        let keep_bytes =
            amana_shared_kernel::memory::share(8, 8 << 20, 256 << 20, 24 << 20) as usize;

        if stem.is_empty() {
            return None;
        }
        let key = (
            self.identity.id().to_string(),
            space.to_string(),
            stem.to_string(),
            side,
        );
        if let Some(hit) = MADE.lock().unwrap_or_else(|e| e.into_inner()).0.get(&key) {
            return Some(hit.as_ref().clone());
        }
        // The sheets first; the files of a space that was not moved to them yet after.
        let mut stored = crate::sheets::thumbnail(self, space, stem).unwrap_or_default();
        let found = !stored.is_empty() || {
            let shard = stem.get(..2).unwrap_or("_");
            self.read_file(
                space,
                &format!(".thumbnails/{shard}/{stem}.jpg"),
                &mut stored,
            )
            .is_ok()
                || {
                    stored.clear();
                    self.read_file(space, &format!(".thumbnails/{stem}.jpg"), &mut stored)
                        .is_ok()
                }
        };
        if !found || stored.is_empty() {
            return None;
        }
        if side == 0 || side >= crate::sheets::SIDE {
            return Some(stored);
        }
        let small = crate::sheets::shrink_jpeg(&stored, side).unwrap_or(stored);
        let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
        if made.1 + small.len() > keep_bytes {
            made.0.clear();
            made.1 = 0;
        }
        made.1 += small.len();
        made.0.insert(key, Arc::new(small.clone()));
        Some(small)
    }

    /// A page of the pictures of a space, by path. The whole list is made once (the folders are
    /// walked, the node's own `.thumbnails` and `.albums` left out: they hold two files for each
    /// picture) and kept for a short while, so that the pages of one gallery do not each walk
    /// the space again.
    fn pictures_page(
        &self,
        space: &str,
        after: &str,
        limit: u32,
    ) -> Result<(Vec<amana_remote::TreeEntryDto>, Option<String>), NodeError> {
        // The first page is a fresh list; the next ones are cut from it.
        let all = self.picture_list(space, !after.is_empty())?;
        let start = all.partition_point(|e| e.path.as_str() <= after);
        let limit = (limit as usize).clamp(1, 20_000);
        let page: Vec<_> = all[start..].iter().take(limit).cloned().collect();
        let next = (start + page.len() < all.len())
            .then(|| page.last().map(|e| e.path.clone()))
            .flatten();
        Ok((page, next))
    }

    /// Every picture of the space, by path; the list of the last minute is reused when `reuse`.
    fn picture_list(
        &self,
        space: &str,
        reuse: bool,
    ) -> Result<Arc<Vec<amana_remote::TreeEntryDto>>, NodeError> {
        type Key = (String, String);
        type Listing = (std::time::Instant, Arc<Vec<amana_remote::TreeEntryDto>>);
        static KEPT: std::sync::LazyLock<std::sync::Mutex<HashMap<Key, Listing>>> =
            std::sync::LazyLock::new(Default::default);
        const KEEP: Duration = Duration::from_secs(60);

        let key = (self.identity.id().to_string(), space.to_string());
        let kept = {
            let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
            kept.get(&key)
                .filter(|(at, _)| reuse && at.elapsed() < KEEP)
                .map(|(_, all)| all.clone())
        };
        if let Some(all) = kept {
            return Ok(all);
        }
        let mut found = Vec::new();
        let mut folders = vec![String::new()];
        while let Some(dir) = folders.pop() {
            for entry in self.list_detailed(space, &dir)? {
                let path = if dir.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{dir}/{}", entry.name)
                };
                if entry.is_dir {
                    if path != ".thumbnails"
                        && path != ".sheets"
                        && path != ".index"
                        && path != ".albums"
                    {
                        folders.push(path);
                    }
                } else if let Some(content_hash) = entry.content_hash {
                    if crate::media::is_media(&entry.name) {
                        found.push(amana_remote::TreeEntryDto {
                            path,
                            size: entry.size.unwrap_or(0),
                            modified: entry.modified.unwrap_or(0),
                            content_hash,
                        });
                    }
                }
            }
        }
        found.sort_by(|a, b| a.path.cmp(&b.path));
        let all = Arc::new(found);
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        kept.retain(|_, (at, _)| at.elapsed() < KEEP);
        kept.insert(key, (std::time::Instant::now(), all.clone()));
        Ok(all)
    }

    /// The pictures that answer a search (see [`crate::search`]): their content hashes, a page of
    /// them. What is known of a picture comes from the `facts` and `geo` indexes of the space.
    fn search_page(
        &self,
        space: &str,
        query: &str,
        after: u64,
        limit: u32,
    ) -> Result<SearchPage, NodeError> {
        use crate::{
            geo,
            index_store::Store,
            search::{self, Doc},
        };
        self.space(space)?;
        let clauses = search::parse(query);
        if clauses.is_empty() {
            return Ok((Vec::new(), None));
        }
        let stem = |h: &str| {
            h.chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>()
        };
        // stem → (taken, camera and lens)
        let mut facts: HashMap<String, (String, String)> = HashMap::new();
        Store::new(self, space, "facts").each(|_, stem, body| {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
                let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("");
                facts.insert(
                    stem.to_string(),
                    (
                        text("t").to_string(),
                        search::fold(&format!("{} {}", text("c"), text("l"))),
                    ),
                );
            }
        });
        // stem → the names of the place; one text for all the pictures of a same place.
        let mut places: HashMap<String, Arc<str>> = HashMap::new();
        let mut texts: HashMap<Vec<u8>, Arc<str>> = HashMap::new();
        Store::new(self, space, "geo").each(|_, stem, body| {
            let text = texts.entry(body.to_vec()).or_insert_with(|| {
                let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
                let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("");
                let cc = text("k");
                let mut names = String::new();
                for city in [text("c"), text("m")].into_iter().filter(|c| !c.is_empty()) {
                    names.push_str(&format!(
                        "{} {} ",
                        search::fold(city),
                        geo::aliases(city, cc)
                    ));
                }
                if let Some((en, fr)) = geo::country(cc) {
                    names.push_str(&format!("{} {}", search::fold(en), search::fold(fr)));
                }
                Arc::from(names)
            });
            places.insert(stem.to_string(), text.clone());
        });

        let all = self.picture_list(space, true)?;
        let mut hits = Vec::new();
        for e in all.iter() {
            let s = stem(&e.content_hash);
            let fact = facts.get(&s);
            let doc = Doc {
                path: search::fold(&e.path),
                date: fact
                    .and_then(|f| search::date_of_taken(&f.0))
                    .or_else(|| Some(search::date_of_unix(e.modified))),
                camera: fact.map(|f| f.1.clone()).unwrap_or_default(),
                place: places.get(&s).map(|p| p.to_string()).unwrap_or_default(),
            };
            if search::matches(&clauses, &doc) {
                hits.push(e.content_hash.clone());
            }
        }
        let limit = (limit as usize).clamp(1, 20_000);
        let start = (after as usize).min(hits.len());
        let page: Vec<String> = hits[start..].iter().take(limit).cloned().collect();
        let next = (start + page.len() < hits.len()).then_some((start + page.len()) as u64);
        Ok((page, next))
    }

    /// The chunk list of a file, with the keys: enough to read it, nothing more.
    fn file_record(&self, space: &str, path: &str) -> Result<amana_library::FileRecord, NodeError> {
        let space = self.space(space)?;
        if !space.is_owned_by(&self.identity.id()) {
            self.refresh_space(&space);
        }
        Ok(self.library.file_record(&space, path)?)
    }

    /// Certificate and peers for a client that wants to download from the swarm itself.
    fn remote_session(&self, client: &DeviceId) -> Result<Session, NodeError> {
        let net = self.net_required()?;
        let label = self
            .remote_label(client)
            .ok_or_else(|| NodeError::Invalid("unknown client".into()))?;
        let me = self.identity.id();
        let device_cert = self.identity.certify_device(
            *client,
            &format!("remote {label}"),
            self.clock.now(),
            Some(SESSION_TTL_SECS),
        )?;
        // Copy what we need, then release the lock: `access_valid` takes it again.
        let (memberships, records) = {
            let state = self.state();
            let memberships: Vec<_> = state
                .communities
                .iter()
                .filter_map(|c| c.certificate_of(&me).cloned())
                .collect();
            (memberships, state.peers.clone())
        };
        let mut peers = vec![PlanPeer {
            device: net.network.id().to_string(),
            ticket: tokens::encode(Kind::Peer, &net.network.addr())?,
        }];
        for record in &records {
            let device = device_of(&record.addr);
            // A live connection that is no longer trusted is not vouched for.
            if net
                .cached(&device)
                .is_some_and(|p| !self.access_valid(p.access()))
            {
                continue;
            }
            peers.push(PlanPeer {
                device: device.to_string(),
                ticket: tokens::encode(Kind::Peer, &record.addr)?,
            });
        }
        Ok(Session {
            device_cert,
            memberships,
            peers,
        })
    }

    // ----- Allowlist of clients -----------------------------------------------------------

    pub(crate) fn remote_is_authorized(&self, device: &DeviceId) -> bool {
        let device = device.to_string();
        self.remote_clients
            .locked()
            .iter()
            .any(|c| c.device == device)
    }

    fn remote_label(&self, device: &DeviceId) -> Option<String> {
        let device = device.to_string();
        self.remote_clients
            .locked()
            .iter()
            .find(|c| c.device == device)
            .map(|c| c.label.clone())
    }

    /// A pairing code for `account` (`admin` for the daemon's own), and the token to hand to the
    /// device that will use it. The network must be up: the device reaches the node over it.
    pub fn pair_create(
        &self,
        account: &str,
        ttl_secs: Option<u64>,
    ) -> Result<crate::dto::PairingInfo, NodeError> {
        let ticket = self
            .net_info()
            .map_err(|_| {
                NodeError::Invalid(
                    "devices connect over the network: start the daemon without --no-network"
                        .into(),
                )
            })?
            .ticket;
        let (code, expires) = self
            .pairings
            .issue(account, self.clock.now().as_secs(), ttl_secs)?;
        if let Some(accounts) = self.accounts() {
            accounts.log(account, "pairing code created");
        }
        Ok(crate::dto::PairingInfo {
            account: account.to_string(),
            token: amana_remote::PairToken { code, ticket }.encode(),
            expires,
        })
    }

    /// A device without any right presents a pairing code: it becomes a client of the account
    /// that issued the code. A key belongs to one account only.
    pub fn pair_redeem(
        self: &Arc<Self>,
        device: &str,
        code: &str,
        label: &str,
    ) -> Result<String, NodeError> {
        let device = &parse_device(device)?;
        // Checked first, so that a typo does not use up the code.
        let label = check_label(label)?;
        if device == &self.device.id()
            || self.remote_is_authorized(device)
            || self
                .accounts()
                .is_some_and(|accounts| accounts.account_of(device).is_some())
        {
            return Err(NodeError::Invalid(
                "this device is already connected to an account".into(),
            ));
        }
        let account =
            self.pairings
                .redeem(&device.to_string(), code, self.clock.now().as_secs())?;
        let target = if account == crate::accounts::ADMIN_ACCOUNT {
            self.clone()
        } else {
            self.accounts()
                .and_then(|accounts| accounts.node(&account))
                .ok_or_else(|| NodeError::AccountLocked(account.clone()))?
        };
        target.remote_authorize(&device.to_string(), label)?;
        if let Some(accounts) = self.accounts() {
            accounts.log(&account, format!("device \"{label}\" paired"));
        }
        Ok(account)
    }

    /// Authorizes a client device key (hexadecimal) to use the remote control channel.
    pub fn remote_authorize(
        &self,
        device: &str,
        label: &str,
    ) -> Result<RemoteClientInfo, NodeError> {
        let device = parse_device(device)?;
        let label = check_label(label)?;
        if device == self.device.id() {
            return Err(NodeError::Invalid(
                "this is the key of this node, not of a client".into(),
            ));
        }
        let info = RemoteClientInfo {
            device: device.to_string(),
            label: label.to_string(),
            added: self.clock.now().as_secs(),
            unlock_key: None,
        };
        let mut clients = self.remote_clients.locked();
        let mut updated = clients.clone();
        updated.retain(|c| c.device != info.device);
        updated.push(info.clone());
        crate::config_file::save(self.dir(), REMOTE_CLIENTS_FILE, &updated)?;
        *clients = updated;
        Ok(info)
    }

    /// Removes a client (start of its device key, at least 8 characters). Its control
    /// connections are cut at their next request.
    pub fn remote_revoke(&self, device_prefix: &str) -> Result<(), NodeError> {
        let mut clients = self.remote_clients.locked();
        let target = Self::match_client(&clients, device_prefix)?;
        let mut updated = clients.clone();
        updated.retain(|c| c.device != target);
        crate::config_file::save(self.dir(), REMOTE_CLIENTS_FILE, &updated)?;
        *clients = updated;
        // Its way of unlocking the account goes with it.
        self.device_slot_remove(&target);
        Ok(())
    }

    /// The one client whose key starts with `device_prefix` (at least 8 characters).
    fn match_client(
        clients: &[RemoteClientInfo],
        device_prefix: &str,
    ) -> Result<String, NodeError> {
        let prefix = device_prefix.trim().to_lowercase();
        if prefix.len() < 8 || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(NodeError::Invalid(
                "invalid identifier: at least 8 hexadecimal characters".into(),
            ));
        }
        let matching: Vec<&RemoteClientInfo> = clients
            .iter()
            .filter(|c| c.device.starts_with(&prefix))
            .collect();
        match matching.as_slice() {
            [one] => Ok(one.device.clone()),
            [] => Err(NodeError::Invalid(format!("no client matches {prefix}"))),
            _ => Err(NodeError::Invalid(
                "several clients match: type more characters".into(),
            )),
        }
    }

    /// Takes away the way a device unlocks the account without the passphrase, and nothing else:
    /// the device stays a client, and the account's passphrase is unchanged.
    pub fn remote_unlock_key_revoke(&self, device_prefix: &str) -> Result<(), NodeError> {
        let target = Self::match_client(&self.remote_clients.locked(), device_prefix)?;
        if self.device_slot_since(&target).is_none() {
            return Err(NodeError::Invalid(
                "this device has no unlock key on this node".into(),
            ));
        }
        self.device_slot_remove(&target);
        if let Some(accounts) = self.accounts() {
            if let Some(account) = accounts.account_of(&parse_device(&target)?) {
                accounts.log(&account, "a device's unlock key was removed");
            }
        }
        Ok(())
    }

    /// The clients, with whether each has an unlock key (see [`Node::device_slot_set`]).
    pub fn remote_clients(&self) -> Vec<RemoteClientInfo> {
        let mut clients = self.remote_clients.locked().clone();
        for client in &mut clients {
            client.unlock_key = self.device_slot_since(&client.device);
        }
        clients
    }

    pub(crate) fn load_remote_clients(
        dir: &std::path::Path,
    ) -> Result<Vec<RemoteClientInfo>, NodeError> {
        crate::config_file::load(dir, REMOTE_CLIENTS_FILE)
    }
}

/// A device's secret: 64 hexadecimal characters.
fn parse_secret(hex_secret: &str) -> Result<[u8; 32], NodeError> {
    hex::decode(hex_secret.trim())
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .ok_or_else(|| {
            NodeError::Invalid("invalid secret (64 hexadecimal characters expected)".into())
        })
}

impl Node {
    // ----- Login by passphrase, and device slots ----------------------------------------------

    /// A device without any right gives an account's name and passphrase: it becomes a client of
    /// that account, as with a pairing code. Failures are counted per device key.
    pub fn remote_login(
        self: &Arc<Self>,
        device: &str,
        account: &str,
        passphrase: &str,
        label: &str,
    ) -> Result<String, NodeError> {
        let device = &parse_device(device)?;
        let label = check_label(label)?;
        // Counted per key, and per account: a guesser can make as many keys as they like, and an
        // account whose node is already unlocked is not slowed down by the unlocking.
        let key = format!("login:{device}");
        let account_key = format!("login-account:{account}");
        self.login_attempts.check(&key)?;
        self.login_attempts.check(&account_key)?;
        if device == &self.device.id()
            || self.remote_is_authorized(device)
            || self
                .accounts()
                .is_some_and(|accounts| accounts.account_of(device).is_some())
        {
            return Err(NodeError::Invalid(
                "this device is already connected to an account".into(),
            ));
        }
        let target = match self.login(account, passphrase) {
            Ok(target) => target,
            Err(e) => {
                if matches!(e, NodeError::WrongPassphrase) {
                    self.login_attempts.record(&key);
                    self.login_attempts.record(&account_key);
                    // Only for an account that exists: the name is the stranger's to choose.
                    if let Some(accounts) = self.accounts().filter(|a| a.knows(account)) {
                        accounts.log(account, "login refused: wrong passphrase");
                    }
                }
                return Err(e);
            }
        };
        target.remote_authorize(&device.to_string(), label)?;
        let name = account.to_string();
        if let Some(accounts) = self.accounts() {
            accounts.log(&name, format!("device \"{label}\" logged in"));
        }
        Ok(name)
    }

    pub(crate) fn device_slot_path(dir: &std::path::Path, device: &str) -> std::path::PathBuf {
        dir.join("device-slots").join(format!("{device}.slot"))
    }

    /// Gives this device a way to unlock the account without the passphrase: its seed, encrypted
    /// with `secret`, which only the device keeps. Replaces the device's slot if it had one.
    pub(crate) fn device_slot_set(
        &self,
        device: &DeviceId,
        secret: &[u8; 32],
    ) -> Result<(), NodeError> {
        let Some(seed) = &self.seed else {
            return Err(NodeError::Invalid(
                "this node was not opened with its seed".into(),
            ));
        };
        let device = device.to_string();
        let dir = self.dir().join("device-slots");
        amana_store_fs::private::create_private_dir(&dir)?;
        amana_store_fs::private::write_atomic_private(
            &Self::device_slot_path(self.dir(), &device),
            &crate::vault::seal_seed_for_device(seed, secret, &device),
        )?;
        Ok(())
    }

    /// When this device's slot was made (Unix seconds), if it has one.
    pub(crate) fn device_slot_since(&self, device: &str) -> Option<u64> {
        std::fs::metadata(Self::device_slot_path(self.dir(), device))
            .and_then(|m| m.modified())
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs())
    }

    pub(crate) fn device_slot_remove(&self, device: &str) {
        let _ = std::fs::remove_file(Self::device_slot_path(self.dir(), device));
    }
}

pub(crate) fn parse_device(hex_key: &str) -> Result<DeviceId, NodeError> {
    let bytes = hex::decode(hex_key.trim())
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .ok_or_else(|| {
            NodeError::Invalid("invalid device key (64 hexadecimal characters expected)".into())
        })?;
    Ok(DeviceId::from_bytes(bytes))
}

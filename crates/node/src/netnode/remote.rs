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
            RemoteRequest::FilesHistory { space } => RemoteReply::History(self.history(&space)?),
            RemoteRequest::FilesPlan { space, path } => {
                RemoteReply::Plan(self.file_record(&space, &path)?)
            }
            RemoteRequest::Session => RemoteReply::Session(self.remote_session(device)?),
            RemoteRequest::Usage => RemoteReply::Usage(self.usage()),
            RemoteRequest::FilesPut { .. } => {
                return Err(NodeError::Invalid("upload without a body".into()))
            }
            RemoteRequest::SpaceShare { .. }
            | RemoteRequest::SpaceUnshare { .. }
            | RemoteRequest::SpaceReaders { .. }
            | RemoteRequest::SpaceManage { .. } => {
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

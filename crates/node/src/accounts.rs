//! Accounts: the storage of several members of one family, in one daemon.
//!
//! The daemon's own node is the **administrator's account**. Each further account is a complete
//! node of its own (its own member key, spaces, quotas and network endpoint) in
//! `<data>/accounts/<name>/`, so accounts cannot read each other's data: the administrator
//! manages accounts, quotas and sharing, but holds none of their keys.
//!
//! - **Creating an account** only reserves a name and prints a single-use enrollment token. The
//!   person enrolls from their own machine (`amana remote enroll`): they choose the passphrase
//!   and are the only one shown the 24-word recovery phrase.
//! - **Reaching an account** goes through the administrator node's control channel: the daemon
//!   routes each client key to the account it was enrolled for. An account is *locked* after a
//!   restart until its owner unlocks it with their passphrase (`amana remote unlock`), or until
//!   the daemon is given `--account-passphrase-dir`.
//! - **Family community.** Accounts join the administrator's community in-process and become
//!   peers of each other, so they back each other up like any other members.
//! - **One pool.** All accounts share the administrator's disk limits (total hosted, free space
//!   kept); each also has quotas of its own.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use amana_crypto::{random_bytes, Hash};
use amana_identity::DeviceId;
use amana_remote::{EnrollInfo, EnrollToken};
use serde::{Deserialize, Serialize};

use journal::{append_line, load_lines};

use crate::{
    config_file,
    dto::{
        AccountInfo, AccountSample, AccountsInfo, DiskInfo, EnrollmentInfo, EventDto, PoolInfo,
        UsageInfo, UsageSample,
    },
    quota::{QuotaPolicy, QuotaUpdate, StoragePool, QUOTA_FILE},
    vault, KdfParams, Node, NodeError,
};

mod family;
mod journal;

const ACCOUNTS_FILE: &str = "accounts.json";
const EVENTS_FILE: &str = "account-events.jsonl";
const HISTORY_FILE: &str = "usage-history.jsonl";
/// Days of history shown.
const HISTORY_DAYS: usize = 30;
/// How often the sampler checks whether a new day started.
const SAMPLER_TICK: Duration = Duration::from_secs(900);
const ACCOUNTS_DIR: &str = "accounts";
/// Default validity of an enrollment token.
pub const ENROLLMENT_TTL_SECS: u64 = 24 * 3600;
const MAX_ENROLLMENT_TTL_SECS: u64 = 30 * 24 * 3600;
const MAX_NAME_CHARS: usize = 32;
/// Name under which the daemon's own node is reached (web login, remote channel).
pub const ADMIN_ACCOUNT: &str = "admin";
const MAX_EVENTS: usize = 200;
/// Failed attempts tolerated per account (or for enrollments) within the window.
const MAX_ATTEMPTS: usize = 8;
/// Most keys whose failed attempts are remembered at once.
const MAX_TRACKED_KEYS: usize = 10_000;
const ATTEMPT_WINDOW: Duration = Duration::from_secs(600);

/// Starts what makes a freshly opened account node work like the administrator's (maintenance,
/// network). Provided by the daemon, which owns the runtime and the options.
pub type AccountLauncher = Arc<dyn Fn(&Arc<Node>) -> Result<(), NodeError> + Send + Sync>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Registry {
    /// Community (on the administrator's node) that every account joins.
    #[serde(default)]
    community: Option<String>,
    #[serde(default)]
    accounts: Vec<Entry>,
    #[serde(default)]
    pending: Vec<Pending>,
    /// Spaces their owners placed under the administrator's care.
    #[serde(default)]
    managed: Vec<family::Managed>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    name: String,
    member_id: String,
    created: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Pending {
    name: String,
    /// Hash of the enrollment code: the code itself is only shown once.
    code_hash: String,
    expires: u64,
}

pub(crate) struct Accounts {
    admin: Weak<Node>,
    root: PathBuf,
    pool: Arc<StoragePool>,
    kdf: Mutex<KdfParams>,
    launcher: AccountLauncher,
    registry: Mutex<Registry>,
    open: Mutex<BTreeMap<String, Arc<Node>>>,
    attempts: Mutex<HashMap<String, Vec<Instant>>>,
    events: Mutex<VecDeque<EventDto>>,
}

/// Account names: lowercase letters, digits and dashes, so they are safe as directory names.
fn validate_account_name(name: &str) -> Result<(), NodeError> {
    let ok = !name.is_empty()
        && name.len() <= MAX_NAME_CHARS
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && name != "admin";
    if ok {
        Ok(())
    } else {
        Err(NodeError::Invalid(format!(
            "invalid account name (1 to {MAX_NAME_CHARS} lowercase letters, digits or dashes, \
             not starting with a dash; \"admin\" is reserved)"
        )))
    }
}

fn code_hash(code: &str) -> String {
    Hash::of(code.trim().to_lowercase().as_bytes()).to_string()
}

/// Bytes under a directory (best effort: unreadable entries count for nothing).
fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(t) if t.is_dir() => dir_size(&entry.path()),
            Ok(t) if t.is_file() => entry.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

impl Accounts {
    pub(crate) fn open_registry(
        admin: &Arc<Node>,
        launcher: AccountLauncher,
        kdf: KdfParams,
    ) -> Result<Arc<Self>, NodeError> {
        let registry: Registry = config_file::load(admin.dir(), ACCOUNTS_FILE)?;
        Ok(Arc::new(Self {
            admin: Arc::downgrade(admin),
            root: admin.dir().join(ACCOUNTS_DIR),
            pool: admin.shared_pool_handle(),
            kdf: Mutex::new(kdf),
            launcher,
            registry: Mutex::new(registry),
            open: Mutex::new(BTreeMap::new()),
            attempts: Mutex::new(HashMap::new()),
            events: Mutex::new(load_lines(
                &admin.dir().join("state").join(EVENTS_FILE),
                MAX_EVENTS,
            )),
        }))
    }

    fn admin(&self) -> Result<Arc<Node>, NodeError> {
        self.admin
            .upgrade()
            .ok_or_else(|| NodeError::Invalid("the daemon is stopping".into()))
    }

    fn account_dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn save(&self, registry: &Registry) -> Result<(), NodeError> {
        config_file::save(self.admin()?.dir(), ACCOUNTS_FILE, registry)
    }

    pub(crate) fn log(&self, account: &str, text: impl Into<String>) {
        let at = self
            .admin()
            .map(|a| a.clock.now().as_secs())
            .unwrap_or_default();
        let text = text.into();
        tracing::info!("account {account}: {text}");
        let event = EventDto {
            at,
            account: account.to_string(),
            text,
        };
        if let Ok(admin) = self.admin() {
            append_line(&admin.dir().join("state").join(EVENTS_FILE), &event);
        }
        let mut events = self.events.lock().expect("events lock");
        if events.len() >= MAX_EVENTS {
            events.pop_front();
        }
        events.push_back(event);
    }

    // ----- Throttling of secrets guessed over the network ----------------------------------

    fn throttle(&self, key: &str) -> Result<(), NodeError> {
        let mut attempts = self.attempts.lock().expect("attempts lock");
        let Some(list) = attempts.get_mut(key) else {
            return Ok(());
        };
        list.retain(|at| at.elapsed() < ATTEMPT_WINDOW);
        let blocked = list.len() >= MAX_ATTEMPTS;
        if list.is_empty() {
            attempts.remove(key);
        }
        if blocked {
            return Err(NodeError::Invalid(
                "too many failed attempts: wait a few minutes".into(),
            ));
        }
        Ok(())
    }

    fn failed(&self, key: &str) {
        let mut attempts = self.attempts.lock().expect("attempts lock");
        // The keys are partly chosen by whoever sends the requests: the table has a ceiling.
        if attempts.len() >= MAX_TRACKED_KEYS && !attempts.contains_key(key) {
            attempts.retain(|_, list| list.iter().any(|at| at.elapsed() < ATTEMPT_WINDOW));
            if attempts.len() >= MAX_TRACKED_KEYS {
                if let Some(oldest) = attempts
                    .iter()
                    .min_by_key(|(_, list)| list.last().copied())
                    .map(|(k, _)| k.clone())
                {
                    attempts.remove(&oldest);
                }
            }
        }
        attempts
            .entry(key.to_string())
            .or_default()
            .push(Instant::now());
    }

    // ----- Who may reach what --------------------------------------------------------------

    /// Is this client key one of an account's, or may it try an enrollment code?
    pub(crate) fn admits(&self, device: &DeviceId) -> bool {
        self.account_of(device).is_some()
            || !self
                .registry
                .lock()
                .expect("registry lock")
                .pending
                .is_empty()
    }

    /// The account this client key was enrolled for.
    pub(crate) fn account_of(&self, device: &DeviceId) -> Option<String> {
        let names: Vec<String> = self
            .registry
            .lock()
            .expect("registry lock")
            .accounts
            .iter()
            .map(|e| e.name.clone())
            .collect();
        let hex = device.to_string();
        names.into_iter().find(|name| match self.node(name) {
            Some(node) => node.remote_is_authorized(device),
            // Locked: read the list from disk.
            None => Node::load_remote_clients(&self.account_dir(name))
                .map(|clients| clients.iter().any(|c| c.device == hex))
                .unwrap_or(false),
        })
    }

    pub(crate) fn node(&self, name: &str) -> Option<Arc<Node>> {
        self.open.lock().expect("open lock").get(name).cloned()
    }

    fn open_nodes(&self) -> Vec<(String, Arc<Node>)> {
        self.open
            .lock()
            .expect("open lock")
            .iter()
            .map(|(n, node)| (n.clone(), node.clone()))
            .collect()
    }

    // ----- Creating accounts ---------------------------------------------------------------

    /// Reserves a name and returns the single-use token the person enrolls with.
    pub(crate) fn create(
        &self,
        name: &str,
        ttl_secs: Option<u64>,
        community: Option<&str>,
    ) -> Result<EnrollmentInfo, NodeError> {
        validate_account_name(name)?;
        let ttl = ttl_secs.unwrap_or(ENROLLMENT_TTL_SECS);
        if !(60..=MAX_ENROLLMENT_TTL_SECS).contains(&ttl) {
            return Err(NodeError::Invalid(
                "the enrollment must last between 1 minute and 30 days".into(),
            ));
        }
        let admin = self.admin()?;
        // The person enrolls over the control channel: the network must be up.
        let ticket = admin
            .net_info()
            .map_err(|_| {
                NodeError::Invalid(
                    "accounts are reached over the network: start the daemon without \
                     --no-network"
                        .into(),
                )
            })?
            .ticket;
        let community_name = self.pick_community(&admin, community)?;
        let now = admin.clock.now().as_secs();
        let code = {
            let raw: [u8; 10] = random_bytes();
            let hex = hex::encode(raw);
            format!(
                "{}-{}-{}-{}-{}",
                &hex[0..4],
                &hex[4..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20]
            )
        };
        {
            let mut registry = self.registry.lock().expect("registry lock");
            if registry.accounts.iter().any(|e| e.name == name) || self.account_dir(name).exists() {
                return Err(NodeError::Invalid(format!(
                    "an account named \"{name}\" already exists"
                )));
            }
            registry
                .pending
                .retain(|p| p.expires > now && p.name != name);
            registry.pending.push(Pending {
                name: name.to_string(),
                code_hash: code_hash(&code),
                expires: now + ttl,
            });
            registry.community = Some(community_name.clone());
            self.save(&registry)?;
        }
        self.log(name, "enrollment token created");
        Ok(EnrollmentInfo {
            name: name.to_string(),
            token: EnrollToken { code, ticket }.encode(),
            expires: now + ttl,
            community: community_name,
        })
    }

    /// The community accounts join: the one asked for, the one already used, the
    /// administrator's only one, or a new "Family".
    fn pick_community(&self, admin: &Node, asked: Option<&str>) -> Result<String, NodeError> {
        let known: Vec<String> = admin.communities().into_iter().map(|c| c.name).collect();
        if let Some(asked) = asked {
            return if known.iter().any(|n| n == asked) {
                Ok(asked.to_string())
            } else {
                Err(NodeError::NoSuchCommunity(asked.to_string()))
            };
        }
        let current = self
            .registry
            .lock()
            .expect("registry lock")
            .community
            .clone();
        if let Some(current) = current.filter(|c| known.contains(c)) {
            return Ok(current);
        }
        match known.as_slice() {
            [one] => Ok(one.clone()),
            [] => Ok(admin.found_community("Family")?.name),
            _ => Err(NodeError::Invalid(
                "several communities exist: say which one the account joins (--community)".into(),
            )),
        }
    }

    /// The person's side of enrollment: consumes the code, creates their node with their
    /// passphrase and authorizes their client key.
    pub(crate) fn enroll(
        &self,
        client: &DeviceId,
        code: &str,
        passphrase: &str,
    ) -> Result<EnrollInfo, NodeError> {
        // One limit per client key, not one for everybody: the code has 80 bits, which no number of
        // guesses reaches, while a single limit shared by all would let any stranger stop everyone
        // from enrolling just by sending wrong codes.
        let key = format!("enrollment:{client}");
        let key = key.as_str();
        self.throttle(key)?;
        let admin = self.admin()?;
        let now = admin.clock.now().as_secs();
        let hash = code_hash(code);
        let pending = self
            .registry
            .lock()
            .expect("registry lock")
            .pending
            .iter()
            .find(|p| p.code_hash == hash && p.expires > now)
            .cloned();
        let Some(pending) = pending else {
            self.failed(key);
            return Err(NodeError::Invalid(
                "unknown or expired enrollment code: ask for a new one".into(),
            ));
        };
        // Checked before anything is created, so that a typo does not use up the code.
        vault::validate_passphrase(passphrase)?;
        // One client key belongs to one account: refuse a key already in use anywhere.
        if admin.remote_is_authorized(client) || self.account_of(client).is_some() {
            return Err(NodeError::Invalid(
                "this client key already belongs to an account: enroll with another one \
                 (`--client-key`)"
                    .into(),
            ));
        }

        let dir = self.account_dir(&pending.name);
        if dir.exists() {
            return Err(NodeError::AlreadyInitialized);
        }
        let kdf = *self.kdf.lock().expect("kdf lock");
        let (node, mnemonic) = Node::init(&dir, passphrase, kdf)?;
        let info = node.identity_info()?;
        let node = match self.adopt(&pending.name, node) {
            Ok(node) => node,
            Err(e) => {
                let _ = fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        node.remote_authorize(&client.to_string(), &pending.name)?;
        {
            let mut registry = self.registry.lock().expect("registry lock");
            registry.pending.retain(|p| p.name != pending.name);
            registry.accounts.push(Entry {
                name: pending.name.clone(),
                member_id: info.member_id.clone(),
                created: now,
            });
            self.save(&registry)?;
        }
        match self.join_community(&admin, &node) {
            Ok(()) => self.link_all(),
            Err(e) => self.log(&pending.name, format!("could not join the community: {e}")),
        }
        self.log(&pending.name, "enrolled");
        Ok(EnrollInfo {
            account: pending.name,
            recovery_phrase: mnemonic,
            member_id: info.member_id,
            fingerprint: info.fingerprint,
        })
    }

    /// In-process admission: the administrator admits the new member, with the fingerprint the
    /// new node itself reports (they are the same process: nothing to compare by voice).
    fn join_community(&self, admin: &Node, node: &Node) -> Result<(), NodeError> {
        let community = self
            .registry
            .lock()
            .expect("registry lock")
            .community
            .clone()
            .ok_or_else(|| NodeError::Invalid("no community for the accounts".into()))?;
        let invitation = admin.community_invite(&community, 3600)?;
        let started = node.community_join(&invitation.token)?;
        let welcome = admin.community_admit(&community, &started.token, &started.fingerprint)?;
        node.community_accept(&welcome.token)?;
        Ok(())
    }

    // ----- Opening and closing -------------------------------------------------------------

    /// Puts a freshly opened account node to work: shared pool, maintenance, network.
    fn adopt(&self, name: &str, node: Node) -> Result<Arc<Node>, NodeError> {
        let admin = self.admin()?;
        let node = Arc::new(node);
        node.join_shared_pool(self.pool.clone());
        node.set_replication_factor(admin.replication_factor());
        (self.launcher)(&node)?;
        self.open
            .lock()
            .expect("open lock")
            .insert(name.to_string(), node.clone());
        Ok(node)
    }

    /// Unlocks an account with its owner's passphrase.
    pub(crate) fn unlock(&self, name: &str, passphrase: &str) -> Result<Arc<Node>, NodeError> {
        if let Some(node) = self.node(name) {
            return Ok(node);
        }
        if !self
            .registry
            .lock()
            .expect("registry lock")
            .accounts
            .iter()
            .any(|e| e.name == name)
        {
            return Err(NodeError::NoSuchAccount(name.to_string()));
        }
        self.throttle(name)?;
        let node = match Node::open(&self.account_dir(name), passphrase) {
            Ok(node) => node,
            Err(e) => {
                if matches!(e, NodeError::WrongPassphrase) {
                    self.failed(name);
                    self.log(name, "unlock refused: wrong passphrase");
                }
                return Err(e);
            }
        };
        let node = self.adopt(name, node)?;
        self.link_all();
        self.log(name, "unlocked");
        Ok(node)
    }

    /// Stops an account and forgets its key: it stays locked until its owner unlocks it.
    pub(crate) fn lock(&self, name: &str) -> Result<(), NodeError> {
        let node = self
            .open
            .lock()
            .expect("open lock")
            .remove(name)
            .ok_or_else(|| NodeError::Invalid(format!("account not unlocked: {name}")))?;
        Self::stop(&node);
        self.log(name, "locked");
        Ok(())
    }

    fn stop(node: &Arc<Node>) {
        node.halt_background();
    }

    /// Stops every account (the daemon is shutting down).
    pub(crate) fn stop_all(&self) {
        let nodes: Vec<_> = std::mem::take(&mut *self.open.lock().expect("open lock"))
            .into_values()
            .collect();
        for node in nodes {
            Self::stop(&node);
        }
    }

    /// Unlocks the accounts that have a passphrase file `<dir>/<account>`.
    pub(crate) fn unlock_from(&self, dir: &Path) {
        let names: Vec<String> = self
            .registry
            .lock()
            .expect("registry lock")
            .accounts
            .iter()
            .map(|e| e.name.clone())
            .collect();
        for name in names {
            let Ok(text) = fs::read_to_string(dir.join(&name)) else {
                continue;
            };
            let passphrase = text.lines().next().unwrap_or("");
            if let Err(e) = self.unlock(&name, passphrase) {
                self.log(&name, format!("automatic unlock failed: {e}"));
            }
        }
    }

    /// Makes the administrator and every open account peers of each other, so that they back
    /// each other up. Addresses are re-read each time: accounts do not keep fixed ports.
    pub(crate) fn link_all(&self) {
        let Ok(admin) = self.admin() else { return };
        let mut nodes = vec![("admin".to_string(), admin)];
        nodes.extend(self.open_nodes());
        let tickets: Vec<Option<String>> = nodes
            .iter()
            .map(|(_, node)| node.net_info().ok().map(|info| info.ticket))
            .collect();
        for (i, (name, node)) in nodes.iter().enumerate() {
            for (j, ticket) in tickets.iter().enumerate() {
                let Some(ticket) = ticket else { continue };
                if i == j || tickets[i].is_none() {
                    continue;
                }
                if let Err(e) = node.peer_add(ticket) {
                    tracing::debug!("{name} cannot reach {}: {e}", nodes[j].0);
                }
            }
        }
    }

    // ----- History -------------------------------------------------------------------------

    /// Takes the day's sample if there is none yet, and keeps it.
    fn sample_if_due(&self) {
        let Ok(admin) = self.admin() else { return };
        let path = admin.dir().join("state").join(HISTORY_FILE);
        let now = admin.clock.now().as_secs();
        let last: Option<UsageSample> = load_lines::<UsageSample>(&path, 1).pop_back();
        if last.is_some_and(|l| l.at / 86_400 == now / 86_400) {
            return;
        }
        let Ok(info) = self.info() else { return };
        let sample = UsageSample {
            at: now,
            disk_total: info.pool.disk.as_ref().map(|d| d.total),
            disk_free: info.pool.disk.as_ref().map(|d| d.free),
            pool_used: info.pool.used,
            accounts: info
                .accounts
                .iter()
                .filter(|a| a.state != "pending")
                .map(|a| AccountSample {
                    name: a.name.clone(),
                    stored: a.stored,
                    hosted: a.hosted,
                })
                .collect(),
        };
        append_line(&path, &sample);
    }

    /// Starts the thread that keeps one usage sample per day (the first one at once).
    fn start_sampler(self: &Arc<Self>) -> std::io::Result<()> {
        let weak = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("amana-usage-history".into())
            .spawn(move || loop {
                let Some(accounts) = weak.upgrade() else {
                    break;
                };
                accounts.sample_if_due();
                drop(accounts);
                std::thread::sleep(SAMPLER_TICK);
            })
            .map(|_| ())
    }

    // ----- Administration ------------------------------------------------------------------

    /// Deletes an account and **all its data**. The name must be typed again as confirmation.
    pub(crate) fn remove(&self, name: &str, confirm: &str) -> Result<(), NodeError> {
        if confirm != name {
            return Err(NodeError::Invalid(
                "this deletes the account and all its data: type its name again to confirm".into(),
            ));
        }
        let (entry, community) = {
            let registry = self.registry.lock().expect("registry lock");
            let entry = registry.accounts.iter().find(|e| e.name == name).cloned();
            if entry.is_none() && !registry.pending.iter().any(|p| p.name == name) {
                return Err(NodeError::NoSuchAccount(name.to_string()));
            }
            (entry, registry.community.clone())
        };
        if let Some(node) = self.open.lock().expect("open lock").remove(name) {
            Self::stop(&node);
        }
        if let (Some(entry), Some(community)) = (&entry, &community) {
            // The member leaves the family community: their certificate is revoked.
            if let Err(e) = self.admin()?.community_remove(community, &entry.member_id) {
                self.log(name, format!("not removed from the community: {e}"));
            }
        }
        let dir = self.account_dir(name);
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        {
            let mut registry = self.registry.lock().expect("registry lock");
            registry.accounts.retain(|e| e.name != name);
            registry.pending.retain(|p| p.name != name);
            registry.managed.retain(|m| m.account != name);
            self.save(&registry)?;
        }
        self.log(name, "deleted");
        Ok(())
    }

    /// Reads (`update` is `None`) or changes an account's quotas, whether it is unlocked or not.
    pub(crate) fn quota(
        &self,
        name: &str,
        update: Option<QuotaUpdate>,
    ) -> Result<QuotaPolicy, NodeError> {
        if let Some(node) = self.node(name) {
            return match update {
                Some(update) => node.quota_update(update),
                None => Ok(node.quota_policy()),
            };
        }
        if !self
            .registry
            .lock()
            .expect("registry lock")
            .accounts
            .iter()
            .any(|e| e.name == name)
        {
            return Err(NodeError::NoSuchAccount(name.to_string()));
        }
        let dir = self.account_dir(name);
        let mut policy = Node::load_quotas(&dir)?;
        if let Some(update) = update {
            update.apply(&mut policy);
            policy.validate()?;
            if policy.pool_total.is_some() || policy.min_free.is_some() {
                return Err(NodeError::Invalid(
                    "the pool limits belong to the administrator's node".into(),
                ));
            }
            config_file::save(&dir, QUOTA_FILE, &policy)?;
            self.log(name, "quotas changed");
        }
        Ok(policy)
    }

    /// The administrator's view of the whole daemon.
    pub(crate) fn info(&self) -> Result<AccountsInfo, NodeError> {
        let admin = self.admin()?;
        let (registry, now) = (
            self.registry.lock().expect("registry lock").clone(),
            admin.clock.now().as_secs(),
        );
        let row = |name: &str, state: &str, usage: Option<UsageInfo>, node: Option<&Node>| {
            let (stored, storage_quota, hosted, hosting_cap, spaces, refused) = match &usage {
                Some(u) => (
                    u.storage.used,
                    u.storage.quota,
                    u.hosting.used,
                    u.hosting.total_cap,
                    Some(u.spaces),
                    u.storage.refused + u.hosting.refused,
                ),
                None => (0, None, 0, None, None, 0),
            };
            AccountInfo {
                name: name.to_string(),
                admin: name == "admin",
                state: state.to_string(),
                member_id: node.map(|n| n.status().member_id),
                spaces,
                stored,
                storage_quota,
                hosted,
                hosting_cap,
                clients: node.map(|n| n.remote_clients().len()).unwrap_or(0),
                managed: self.managed_of(name),
                refused,
            }
        };
        let mut accounts = vec![row("admin", "open", Some(admin.usage()), Some(&admin))];
        for entry in &registry.accounts {
            accounts.push(match self.node(&entry.name) {
                Some(node) => row(&entry.name, "open", Some(node.usage()), Some(&node)),
                None => {
                    let dir = self.account_dir(&entry.name);
                    let policy = Node::load_quotas(&dir).unwrap_or_default();
                    let mut info = row(&entry.name, "locked", None, None);
                    // Not unlocked: measure the disk, and read the quotas from the file.
                    info.member_id = Some(entry.member_id.clone());
                    info.stored = dir_size(&dir.join("chunks"));
                    info.hosted = dir_size(&dir.join("hosted"));
                    info.storage_quota = policy.storage;
                    info.hosting_cap = policy.hosting_total;
                    info.clients = Node::load_remote_clients(&dir)
                        .map(|c| c.len())
                        .unwrap_or(0);
                    info
                }
            });
        }
        for pending in registry.pending.iter().filter(|p| p.expires > now) {
            let mut info = row(&pending.name, "pending", None, None);
            info.clients = 0;
            accounts.push(info);
        }
        Ok(AccountsInfo {
            community: registry.community.clone(),
            pool: PoolInfo {
                used: self.pool.hosted_total(),
                cap: self.pool.cap(),
                min_free: self.pool.min_free(),
                disk: self
                    .pool
                    .disk()
                    .map(|(total, free)| DiskInfo { total, free }),
            },
            accounts,
            events: self
                .events
                .lock()
                .expect("events lock")
                .iter()
                .cloned()
                .collect(),
            history: load_lines::<UsageSample>(
                &admin.dir().join("state").join(HISTORY_FILE),
                HISTORY_DAYS,
            )
            .into_iter()
            .collect(),
        })
    }
}

impl Node {
    /// Turns this node into the administrator of a daemon with several accounts.
    pub fn enable_accounts(
        self: &Arc<Self>,
        launcher: AccountLauncher,
        kdf: KdfParams,
    ) -> Result<(), NodeError> {
        let accounts = Accounts::open_registry(self, launcher, kdf)?;
        accounts.start_sampler()?;
        self.accounts
            .set(accounts)
            .map_err(|_| NodeError::Invalid("accounts are already enabled".into()))
    }

    pub(crate) fn accounts(&self) -> Option<&Arc<Accounts>> {
        self.accounts.get()
    }

    fn accounts_required(&self) -> Result<&Arc<Accounts>, NodeError> {
        self.accounts()
            .ok_or_else(|| NodeError::Invalid("accounts are not enabled on this node".into()))
    }

    /// Reserves an account and returns its enrollment token.
    pub fn account_create(
        &self,
        name: &str,
        ttl_secs: Option<u64>,
        community: Option<&str>,
    ) -> Result<EnrollmentInfo, NodeError> {
        self.accounts_required()?.create(name, ttl_secs, community)
    }

    pub fn accounts_info(&self) -> Result<AccountsInfo, NodeError> {
        self.accounts_required()?.info()
    }

    pub fn account_remove(&self, name: &str, confirm: &str) -> Result<(), NodeError> {
        self.accounts_required()?.remove(name, confirm)
    }

    pub fn account_lock(&self, name: &str) -> Result<(), NodeError> {
        self.accounts_required()?.lock(name)
    }

    pub fn account_quota(
        &self,
        name: &str,
        update: Option<QuotaUpdate>,
    ) -> Result<QuotaPolicy, NodeError> {
        self.accounts_required()?.quota(name, update)
    }

    /// Shares a space with accounts. Asked by the administrator, so only their own spaces and
    /// those placed under their care.
    pub fn account_share(
        &self,
        owner: &str,
        space: &str,
        with: &[String],
        history: bool,
    ) -> Result<amana_remote::ShareReport, NodeError> {
        self.accounts_required()?
            .share(owner, space, with, history, true)
    }

    pub fn account_unshare(
        &self,
        owner: &str,
        space: &str,
        from: &[String],
    ) -> Result<amana_remote::ShareReport, NodeError> {
        self.accounts_required()?.unshare(owner, space, from, true)
    }

    pub fn account_readers(
        &self,
        owner: &str,
        space: &str,
    ) -> Result<Vec<amana_remote::ReaderInfo>, NodeError> {
        self.accounts_required()?.readers(owner, space, true)
    }

    // ----- What the web interface needs ----------------------------------------------------

    /// Checks a person's passphrase and returns their node, unlocking the account if needed.
    /// `account` is `"admin"` for the daemon's own node. A wrong passphrase and an unknown
    /// account give the same answer.
    pub fn login(
        self: &Arc<Self>,
        account: &str,
        passphrase: &str,
    ) -> Result<Arc<Node>, NodeError> {
        let wrong = || NodeError::WrongPassphrase;
        if account == ADMIN_ACCOUNT {
            self.check_passphrase(passphrase)?;
            return Ok(self.clone());
        }
        let accounts = self.accounts().ok_or_else(wrong)?;
        let Some(node) = accounts.node(account) else {
            return match accounts.unlock(account, passphrase) {
                Err(NodeError::NoSuchAccount(_)) => Err(wrong()),
                other => other,
            };
        };
        node.check_passphrase(passphrase)?;
        Ok(node)
    }

    /// Verifies this node's passphrase against its vault, without opening it a second time.
    pub fn check_passphrase(&self, passphrase: &str) -> Result<(), NodeError> {
        let bytes = std::fs::read(self.dir().join(crate::node::VAULT_FILE))?;
        vault::open_seed(&bytes, passphrase).map(|_| ())
    }

    /// The node of an account that is unlocked (`"admin"`: this node).
    pub fn account_node(self: &Arc<Self>, account: &str) -> Option<Arc<Node>> {
        if account == ADMIN_ACCOUNT {
            return Some(self.clone());
        }
        self.accounts()?.node(account)
    }

    /// Who a client key belongs to on this daemon: `"admin"` or an account name.
    pub fn device_owner(&self, device: &str) -> Option<String> {
        let device = crate::netnode::parse_device(device).ok()?;
        if self.remote_is_authorized(&device) {
            return Some(ADMIN_ACCOUNT.to_string());
        }
        self.accounts()?.account_of(&device)
    }

    /// A new person enrolls with a code, a passphrase and the key of their first device.
    pub fn account_enroll(
        &self,
        device: &str,
        code: &str,
        passphrase: &str,
    ) -> Result<EnrollInfo, NodeError> {
        let device = crate::netnode::parse_device(device)?;
        self.accounts_required()?.enroll(&device, code, passphrase)
    }

    /// Shares one of `owner`'s own spaces with accounts of this daemon, on their behalf.
    pub fn family_share(
        &self,
        owner: &str,
        space: &str,
        with: &[String],
        history: bool,
    ) -> Result<amana_remote::ShareReport, NodeError> {
        self.accounts_required()?
            .share(owner, space, with, history, false)
    }

    pub fn family_unshare(
        &self,
        owner: &str,
        space: &str,
        from: &[String],
    ) -> Result<amana_remote::ShareReport, NodeError> {
        self.accounts_required()?.unshare(owner, space, from, false)
    }

    pub fn family_readers(
        &self,
        owner: &str,
        space: &str,
    ) -> Result<Vec<amana_remote::ReaderInfo>, NodeError> {
        self.accounts_required()?.readers(owner, space, false)
    }

    /// Unlocks the accounts that have a passphrase file `<dir>/<account>` (daemon start-up).
    pub fn accounts_unlock_from(&self, dir: &Path) -> Result<(), NodeError> {
        self.accounts_required()?.unlock_from(dir);
        Ok(())
    }

    /// Stops every account (the daemon is shutting down).
    pub fn accounts_stop(&self) {
        if let Some(accounts) = self.accounts() {
            accounts.stop_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_names_are_safe_directory_names() {
        for good in ["alice", "bob-2", "a", "x1-y2", &"a".repeat(32)] {
            assert!(validate_account_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "admin",
            "Alice",
            "a b",
            "-x",
            "a/b",
            "..",
            "é",
            &"a".repeat(33),
        ] {
            assert!(validate_account_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn codes_are_compared_by_hash_and_ignore_case_and_spaces() {
        assert_eq!(code_hash("AB12-cd34"), code_hash("  ab12-CD34\n"));
        assert_ne!(code_hash("ab12-cd34"), code_hash("ab12-cd35"));
    }

    fn admin(dir: &Path) -> Arc<Node> {
        let node = if Node::is_initialized(dir) {
            // The previous node may still be held for an instant by the sampler thread.
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match Node::open(dir, "correct horse battery") {
                    Err(NodeError::Locked) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    other => break other.unwrap(),
                }
            }
        } else {
            Node::init(dir, "correct horse battery", KdfParams::INSECURE_FAST)
                .unwrap()
                .0
        };
        let node = Arc::new(node);
        node.enable_accounts(Arc::new(|_| Ok(())), KdfParams::INSECURE_FAST)
            .unwrap();
        node
    }

    #[test]
    fn events_are_kept_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        {
            let node = admin(dir.path());
            node.accounts().unwrap().log("alice", "enrolled");
            node.accounts()
                .unwrap()
                .log("bob", "unlock refused: wrong passphrase");
        }
        let node = admin(dir.path());
        let events = node.accounts_info().unwrap().events;
        let texts: Vec<_> = events
            .iter()
            .map(|e| (e.account.as_str(), e.text.as_str()))
            .collect();
        assert_eq!(
            texts,
            [
                ("alice", "enrolled"),
                ("bob", "unlock refused: wrong passphrase")
            ]
        );
    }

    #[test]
    fn one_usage_sample_is_kept_per_day() {
        let dir = tempfile::tempdir().unwrap();
        let node = admin(dir.path());
        // The sampler takes the first sample at once.
        let deadline = Instant::now() + Duration::from_secs(5);
        let history = loop {
            let history = node.accounts_info().unwrap().history;
            if !history.is_empty() || Instant::now() > deadline {
                break history;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].accounts[0].name, "admin");
        // The same day, no second sample.
        node.accounts().unwrap().sample_if_due();
        assert_eq!(node.accounts_info().unwrap().history.len(), 1);
    }

    #[test]
    fn a_directory_is_measured_recursively() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("a/one"), [0u8; 100]).unwrap();
        fs::write(dir.path().join("a/b/two"), [0u8; 50]).unwrap();
        assert_eq!(dir_size(dir.path()), 150);
        assert_eq!(dir_size(&dir.path().join("missing")), 0);
    }
}

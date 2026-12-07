//! Quotas: how much a node stores for itself, and how much it offers to others.
//!
//! Three kinds of limit, all optional and all in bytes:
//!
//! - **`storage`**: what this node keeps for its own member (spaces, their versions and the
//!   read cache). A write that would go beyond it is refused.
//! - **hosting**: what this node keeps *for other members* (encrypted backups it cannot read):
//!   a default quota per member, overrides for specific members, and a total for all of them.
//! - **pool** (shared by every account of a daemon): a ceiling for all the hosting together
//!   and a free disk space that must always remain.

use amana_shared_kernel::LockExt;
use std::{
    collections::BTreeMap,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant},
};

use amana_library::LibraryError;
use serde::{Deserialize, Serialize};

use crate::{
    config_file,
    dto::{DiskInfo, HostedUsage, HostingUsage, StorageUsage, UsageInfo},
    hosting::HostingLimits,
    retention::Change,
    Node, NodeError,
};

/// How long a measure of the stored bytes stays valid.
const STORED_TTL: Duration = Duration::from_secs(30);

pub(crate) const QUOTA_FILE: &str = "quotas.json";

/// The quotas of a node, as persisted in `state/quotas.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaPolicy {
    /// Most this node stores for its own member. `None`: unlimited.
    #[serde(default)]
    pub storage: Option<u64>,
    /// Quota offered to each other member to host their backups (default: 50 GiB).
    #[serde(default)]
    pub hosting_member: Option<u64>,
    /// Quotas of specific members, which replace the default (hexadecimal member identifier).
    #[serde(default)]
    pub hosting_members: BTreeMap<String, u64>,
    /// Most this node hosts for all other members together.
    #[serde(default)]
    pub hosting_total: Option<u64>,
    /// Most all the accounts of the daemon host together (set on the administrator's node).
    #[serde(default)]
    pub pool_total: Option<u64>,
    /// Free disk space that hosting must leave (set on the administrator's node).
    #[serde(default)]
    pub min_free: Option<u64>,
    /// What each member really gets: `hosting_member` when set, otherwise the daemon's default
    /// (50 GiB, or `--hosting-quota-gib`). Filled in the replies only, never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosting_member_effective: Option<u64>,
}

impl QuotaPolicy {
    pub fn validate(&self) -> Result<(), NodeError> {
        let zero = |name: &str| {
            NodeError::Invalid(format!(
                "a zero {name} makes no sense: remove the limit instead"
            ))
        };
        if self.storage == Some(0) {
            return Err(zero("storage quota"));
        }
        if self.hosting_member == Some(0) {
            return Err(zero("member quota"));
        }
        if self.hosting_total == Some(0) {
            return Err(zero("hosting total"));
        }
        if self.pool_total == Some(0) {
            return Err(zero("pool total"));
        }
        if self.min_free == Some(0) {
            return Err(zero("free-space reserve"));
        }
        for (member, quota) in &self.hosting_members {
            if member.len() != 64 || !member.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(NodeError::Invalid(format!(
                    "invalid member identifier: {member}"
                )));
            }
            if *quota == 0 {
                return Err(zero("member quota"));
            }
        }
        Ok(())
    }
}

/// A change to some quotas, leaving the others (applied atomically).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaUpdate {
    #[serde(default)]
    pub storage: Change<u64>,
    #[serde(default)]
    pub hosting_member: Change<u64>,
    #[serde(default)]
    pub hosting_total: Change<u64>,
    #[serde(default)]
    pub pool_total: Change<u64>,
    #[serde(default)]
    pub min_free: Change<u64>,
    /// A quota for one member (`Clear`: back to the default).
    #[serde(default)]
    pub member: Option<(String, Change<u64>)>,
}

impl QuotaUpdate {
    pub(crate) fn apply(&self, policy: &mut QuotaPolicy) {
        self.storage.apply(&mut policy.storage);
        self.hosting_member.apply(&mut policy.hosting_member);
        self.hosting_total.apply(&mut policy.hosting_total);
        self.pool_total.apply(&mut policy.pool_total);
        self.min_free.apply(&mut policy.min_free);
        if let Some((member, change)) = &self.member {
            match change {
                Change::Keep => {}
                Change::Set(bytes) => {
                    policy.hosting_members.insert(member.clone(), *bytes);
                }
                Change::Clear => {
                    policy.hosting_members.remove(member);
                }
            }
        }
    }
}

/// Limits shared by every node of a daemon: the total hosted and the free disk space.
///
/// A node alone has a pool of its own; accounts of one daemon share the administrator's.
pub(crate) struct StoragePool {
    dir: PathBuf,
    cap: AtomicU64,
    min_free: AtomicU64,
    /// The hosted-bytes counters of the nodes that belong to the pool.
    counters: Mutex<Vec<Weak<AtomicU64>>>,
}

impl StoragePool {
    pub(crate) fn new(dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            dir,
            cap: AtomicU64::new(0),
            min_free: AtomicU64::new(0),
            counters: Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn register(&self, counter: &Arc<AtomicU64>) {
        let mut counters = self.counters.locked();
        counters.retain(|c| c.strong_count() > 0);
        if !counters
            .iter()
            .any(|c| std::ptr::eq(c.as_ptr(), Arc::as_ptr(counter)))
        {
            counters.push(Arc::downgrade(counter));
        }
    }

    pub(crate) fn configure(&self, cap: Option<u64>, min_free: Option<u64>) {
        self.cap.store(cap.unwrap_or(0), Ordering::SeqCst);
        self.min_free.store(min_free.unwrap_or(0), Ordering::SeqCst);
    }

    pub(crate) fn cap(&self) -> Option<u64> {
        Some(self.cap.load(Ordering::SeqCst)).filter(|c| *c > 0)
    }

    pub(crate) fn min_free(&self) -> Option<u64> {
        Some(self.min_free.load(Ordering::SeqCst)).filter(|c| *c > 0)
    }

    /// Bytes hosted by every node of the pool.
    pub(crate) fn hosted_total(&self) -> u64 {
        let mut counters = self.counters.locked();
        counters.retain(|c| c.strong_count() > 0);
        counters
            .iter()
            .filter_map(Weak::upgrade)
            .map(|c| c.load(Ordering::SeqCst))
            .sum()
    }

    /// (total, free) bytes of the disk holding the hosted data.
    pub(crate) fn disk(&self) -> Option<(u64, u64)> {
        amana_store_fs::disk_space(&self.dir).map(|d| (d.total, d.free))
    }

    /// May `incoming` more bytes be hosted? On refusal: `(used, limit)` of the limit reached.
    pub(crate) fn check(&self, incoming: u64) -> Result<(), (u64, u64)> {
        if let Some(cap) = self.cap() {
            let used = self.hosted_total();
            if used.saturating_add(incoming) > cap {
                return Err((used, cap));
            }
        }
        if let Some(reserve) = self.min_free() {
            if let Some((total, free)) = self.disk() {
                if free < reserve.saturating_add(incoming) {
                    return Err((total.saturating_sub(free), total.saturating_sub(reserve)));
                }
            }
        }
        Ok(())
    }
}

/// Reader that refuses to go beyond what the storage quota still allows.
pub(crate) struct Metered<R> {
    inner: R,
    /// Bytes still allowed (`None`: no quota).
    remaining: Option<u64>,
    count: Arc<AtomicU64>,
    exceeded: Arc<AtomicBool>,
}

impl<R: Read> Read for Metered<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if let Some(remaining) = &mut self.remaining {
            if n as u64 > *remaining {
                self.exceeded.store(true, Ordering::SeqCst);
                return Err(io::Error::other("storage quota exceeded"));
            }
            *remaining -= n as u64;
        }
        self.count.fetch_add(n as u64, Ordering::SeqCst);
        Ok(n)
    }
}

/// What a [`Metered`] reader observed.
pub(crate) struct Meter {
    count: Arc<AtomicU64>,
    exceeded: Arc<AtomicBool>,
    used: u64,
    quota: Option<u64>,
    refused: Arc<AtomicU64>,
}

impl Meter {
    /// Bytes read from the source.
    pub(crate) fn bytes(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }

    /// The error to report for a failed write: the quota, if that is what stopped it.
    pub(crate) fn explain(&self, error: LibraryError) -> NodeError {
        if self.exceeded.load(Ordering::SeqCst) {
            self.refused.fetch_add(1, Ordering::SeqCst);
            return NodeError::QuotaExceeded {
                used: self.used,
                quota: self.quota.unwrap_or(0),
            };
        }
        error.into()
    }
}

impl Node {
    pub(crate) fn load_quotas(dir: &Path) -> Result<QuotaPolicy, NodeError> {
        let policy: QuotaPolicy = config_file::load(dir, QUOTA_FILE)?;
        policy.validate()?;
        Ok(policy)
    }

    /// Pushes the quota policy to what enforces it.
    pub(crate) fn apply_quotas(&self) {
        let policy = self.quotas.locked().clone();
        self.hosting.set_quota(
            policy
                .hosting_member
                .unwrap_or_else(|| self.hosting_default.load(Ordering::SeqCst)),
        );
        self.hosting.set_limits(HostingLimits {
            members: policy.hosting_members.clone(),
            total: policy.hosting_total,
        });
        if !self.shared_pool.load(Ordering::SeqCst) {
            self.hosting
                .pool()
                .configure(policy.pool_total, policy.min_free);
        }
    }

    /// The pool this node's hosting belongs to (the accounts of a daemon share the
    /// administrator's).
    pub(crate) fn shared_pool_handle(&self) -> Arc<StoragePool> {
        self.hosting.pool()
    }

    /// Joins the pool shared by the accounts of a daemon: its limits are the administrator's.
    pub(crate) fn join_shared_pool(&self, pool: Arc<StoragePool>) {
        self.shared_pool.store(true, Ordering::SeqCst);
        self.hosting.join_pool(pool);
        self.apply_quotas();
    }

    pub fn quota_policy(&self) -> QuotaPolicy {
        let policy = self.quotas.locked().clone();
        self.with_effective(policy)
    }

    /// The policy as shown to a person: with the default that applies to members that have no
    /// quota of their own.
    fn with_effective(&self, mut policy: QuotaPolicy) -> QuotaPolicy {
        policy.hosting_member_effective = Some(
            policy
                .hosting_member
                .unwrap_or_else(|| self.hosting_default.load(Ordering::SeqCst)),
        );
        policy
    }

    /// Replaces the quotas (validated, saved, applied at once).
    pub fn quota_set(&self, policy: QuotaPolicy) -> Result<QuotaPolicy, NodeError> {
        self.change_quotas(|current| *current = policy)
    }

    /// Changes some quotas, leaving the others: read, change, save and apply in one step.
    pub fn quota_update(&self, mut update: QuotaUpdate) -> Result<QuotaPolicy, NodeError> {
        if let Some((member, _)) = &mut update.member {
            *member = self.resolve_hosted_member(member)?;
        }
        self.change_quotas(|current| update.apply(current))
    }

    /// A full member identifier, or the unique member hosted here whose identifier starts with
    /// the given text (8 characters or more).
    fn resolve_hosted_member(&self, text: &str) -> Result<String, NodeError> {
        let text = text.trim().to_lowercase();
        let hex = text.chars().all(|c| c.is_ascii_hexdigit());
        if text.len() == 64 && hex {
            return Ok(text);
        }
        if text.len() < 8 || !hex {
            return Err(NodeError::Invalid(
                "give the full 64-character member identifier, or at least 8 hexadecimal \
                 characters"
                    .into(),
            ));
        }
        let mut matches = self
            .hosting
            .all()
            .into_iter()
            .map(|(member, _)| member)
            .filter(|member| member.starts_with(&text));
        match (matches.next(), matches.next()) {
            (Some(member), None) => Ok(member),
            (None, _) => Err(NodeError::Invalid(
                "no member hosted here starts with these characters (use the full identifier)"
                    .into(),
            )),
            _ => Err(NodeError::Invalid(
                "several members match: give more characters".into(),
            )),
        }
    }

    fn change_quotas(
        &self,
        change: impl FnOnce(&mut QuotaPolicy),
    ) -> Result<QuotaPolicy, NodeError> {
        let saved = {
            let mut guard = self.quotas.locked();
            let mut next = guard.clone();
            change(&mut next);
            next.validate()?;
            if self.shared_pool.load(Ordering::SeqCst)
                && (next.pool_total.is_some() || next.min_free.is_some())
            {
                return Err(NodeError::Invalid(
                    "the pool limits belong to the administrator's node".into(),
                ));
            }
            // Whatever the caller sent, the derived field is never stored.
            next.hosting_member_effective = None;
            config_file::save(self.dir(), QUOTA_FILE, &next)?;
            *guard = next.clone();
            next
        };
        self.apply_quotas();
        Ok(self.with_effective(saved))
    }

    /// Bytes this node stores for itself, measured at most every [`STORED_TTL`].
    pub(crate) fn stored_bytes(&self) -> u64 {
        let mut cached = self.stored.locked();
        if let Some((at, bytes)) = *cached {
            if at.elapsed() < STORED_TTL {
                return bytes;
            }
        }
        // A walk that fails (a network disk that blinks) keeps the last figure: counting zero
        // would switch the quota off until the next walk.
        let bytes = self
            .local_chunks
            .total_bytes()
            .unwrap_or_else(|_| cached.map_or(0, |(_, bytes)| bytes));
        *cached = Some((Instant::now(), bytes));
        bytes
    }

    /// Accounts for bytes just stored, without waiting for the next measure.
    pub(crate) fn note_stored(&self, bytes: u64) {
        if let Some((_, total)) = self.stored.locked().as_mut() {
            *total += bytes;
        }
    }

    /// Wraps a source so that it cannot exceed the storage quota.
    pub(crate) fn storage_meter<R: Read>(&self, source: R) -> (Metered<R>, Meter) {
        let quota = self.quotas.locked().storage;
        let used = if quota.is_some() {
            self.stored_bytes()
        } else {
            0
        };
        let count = Arc::new(AtomicU64::new(0));
        let exceeded = Arc::new(AtomicBool::new(false));
        let reader = Metered {
            inner: source,
            remaining: quota.map(|q| q.saturating_sub(used)),
            count: count.clone(),
            exceeded: exceeded.clone(),
        };
        let meter = Meter {
            count,
            exceeded,
            used,
            quota,
            refused: self.refused_storage.clone(),
        };
        (reader, meter)
    }

    /// Disk and quota picture of this node.
    pub fn usage(&self) -> UsageInfo {
        let policy = self.quota_policy();
        let stats = self.local_chunks.stats().unwrap_or_default();
        let used = stats.loose_bytes + stats.packed_bytes;
        *self.stored.locked() = Some((Instant::now(), used));
        let pool = self.hosting.pool();
        let mut owners: Vec<HostedUsage> = self
            .hosting
            .all()
            .into_iter()
            .map(|(member, hosted)| HostedUsage {
                quota: self.hosting.quota_for(&member),
                used: hosted.used(),
                member,
            })
            .collect();
        owners.sort_by(|a, b| a.member.cmp(&b.member));
        let limits = self.limits_info();
        UsageInfo {
            disk: pool.disk().map(|(total, free)| DiskInfo { total, free }),
            spaces: self.state().spaces.len(),
            storage: StorageUsage {
                used,
                quota: policy.storage,
                chunks: stats.loose_chunks + stats.packed_chunks,
                dead_bytes: stats.dead_bytes,
                refused: self.refused_storage.load(Ordering::SeqCst),
            },
            hosting: HostingUsage {
                used: self.hosting.total_used(),
                member_default: self.hosting.quota(),
                total_cap: self.hosting.account_cap(),
                pool_used: pool.hosted_total(),
                pool_cap: pool.cap(),
                min_free: pool.min_free(),
                refused: self.hosting.refused(),
                owners,
            },
            sent_bytes: limits.sent_bytes,
            received_bytes: limits.received_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_limits_and_bad_member_ids_are_refused() {
        let mut policy = QuotaPolicy::default();
        assert!(policy.validate().is_ok());
        policy.storage = Some(0);
        assert!(policy.validate().is_err());
        policy.storage = Some(1);
        policy.hosting_members.insert("zz".into(), 5);
        assert!(policy.validate().is_err());
        policy.hosting_members.clear();
        policy.hosting_members.insert("ab".repeat(32), 0);
        assert!(policy.validate().is_err());
    }

    #[test]
    fn an_update_changes_only_what_it_names() {
        let mut policy = QuotaPolicy {
            storage: Some(10),
            hosting_total: Some(20),
            ..QuotaPolicy::default()
        };
        let member = "ab".repeat(32);
        QuotaUpdate {
            storage: Change::Set(11),
            hosting_total: Change::Keep,
            min_free: Change::Set(5),
            member: Some((member.clone(), Change::Set(7))),
            ..QuotaUpdate::default()
        }
        .apply(&mut policy);
        assert_eq!(policy.storage, Some(11));
        assert_eq!(policy.hosting_total, Some(20));
        assert_eq!(policy.min_free, Some(5));
        assert_eq!(policy.hosting_members.get(&member), Some(&7));
        QuotaUpdate {
            storage: Change::Clear,
            member: Some((member.clone(), Change::Clear)),
            ..QuotaUpdate::default()
        }
        .apply(&mut policy);
        assert_eq!(policy.storage, None);
        assert!(policy.hosting_members.is_empty());
    }

    #[test]
    fn the_pool_adds_up_its_nodes_and_enforces_its_limits() {
        let dir = tempfile::tempdir().unwrap();
        let pool = StoragePool::new(dir.path().to_path_buf());
        let (a, b) = (Arc::new(AtomicU64::new(30)), Arc::new(AtomicU64::new(20)));
        pool.register(&a);
        pool.register(&b);
        pool.register(&a); // twice: counted once
        assert_eq!(pool.hosted_total(), 50);
        assert!(pool.check(1_000_000).is_ok(), "no limit configured");
        pool.configure(Some(100), None);
        assert!(pool.check(50).is_ok());
        assert_eq!(pool.check(51), Err((50, 100)));
        drop(b);
        assert_eq!(pool.hosted_total(), 30, "a node that left no longer counts");
        // A reserve larger than the disk can never be met.
        pool.configure(None, Some(u64::MAX / 2));
        assert!(pool.check(1).is_err());
        pool.configure(None, None);
        assert!(pool.check(1).is_ok());
    }

    fn node(dir: &Path) -> Node {
        Node::init(
            dir,
            "correct horse battery",
            crate::KdfParams::INSECURE_FAST,
        )
        .unwrap()
        .0
    }

    #[test]
    fn a_write_beyond_the_storage_quota_is_refused_and_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let node = node(dir.path());
        node.create_space("docs").unwrap();
        node.quota_update(QuotaUpdate {
            storage: Change::Set(100_000),
            ..QuotaUpdate::default()
        })
        .unwrap();

        // Fits.
        node.add_file("docs", "small.bin", &[7u8; 20_000][..])
            .unwrap();

        // Does not fit, even though it is the first write to exceed the quota.
        let err = node
            .add_file("docs", "big.bin", &vec![9u8; 300_000][..])
            .unwrap_err();
        assert!(
            matches!(err, NodeError::QuotaExceeded { quota: 100_000, .. }),
            "{err}"
        );
        assert_eq!(err.code(), "quota");
        let names: Vec<String> = node
            .list("docs", "")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["small.bin"], "the refused file is not in the space");

        // The refusal shows in the usage, and the quota can be raised or removed.
        let usage = node.usage();
        assert_eq!(usage.storage.quota, Some(100_000));
        assert_eq!(usage.storage.refused, 1);
        node.quota_update(QuotaUpdate {
            storage: Change::Clear,
            ..QuotaUpdate::default()
        })
        .unwrap();
        node.add_file("docs", "big.bin", &vec![9u8; 300_000][..])
            .unwrap();
    }

    #[test]
    fn quotas_survive_a_restart_and_the_flag_is_only_a_default() {
        let dir = tempfile::tempdir().unwrap();
        let member = "cd".repeat(32);
        {
            let node = node(dir.path());
            node.set_hosting_quota(5_000);
            assert_eq!(node.usage().hosting.member_default, 5_000);
            node.quota_update(QuotaUpdate {
                hosting_member: Change::Set(9_000),
                hosting_total: Change::Set(20_000),
                member: Some((member.clone(), Change::Set(1_000))),
                ..QuotaUpdate::default()
            })
            .unwrap();
            // The policy wins over the default given at start-up.
            node.set_hosting_quota(5_000);
            assert_eq!(node.usage().hosting.member_default, 9_000);
        }
        let reopened = Node::open(dir.path(), "correct horse battery").unwrap();
        let policy = reopened.quota_policy();
        assert_eq!(policy.hosting_total, Some(20_000));
        assert_eq!(policy.hosting_members.get(&member), Some(&1_000));
        assert_eq!(reopened.usage().hosting.member_default, 9_000);
        assert_eq!(reopened.usage().hosting.total_cap, Some(20_000));
        // An invalid change is refused and changes nothing.
        assert!(reopened
            .quota_update(QuotaUpdate {
                storage: Change::Set(0),
                ..QuotaUpdate::default()
            })
            .is_err());
        assert_eq!(reopened.quota_policy(), policy);
    }

    #[test]
    fn the_policy_shown_carries_the_default_that_really_applies_but_never_stores_it() {
        let dir = tempfile::tempdir().unwrap();
        let node = node(dir.path());
        let gib = 1u64 << 30;
        // No flag, no quota: the built-in 50 GiB.
        assert_eq!(node.quota_policy().hosting_member, None);
        assert_eq!(node.quota_policy().hosting_member_effective, Some(50 * gib));
        // The start-up default (`--hosting-quota-gib`) is what is shown while no quota is set.
        node.set_hosting_quota(7 * gib);
        assert_eq!(node.quota_policy().hosting_member_effective, Some(7 * gib));
        // A quota replaces it, and the reply to the change says so.
        let reply = node
            .quota_update(QuotaUpdate {
                hosting_member: Change::Set(3 * gib),
                ..QuotaUpdate::default()
            })
            .unwrap();
        assert_eq!(reply.hosting_member_effective, Some(3 * gib));
        // The derived value is not written to disk, even if a caller sends it back.
        node.quota_set(QuotaPolicy {
            hosting_member_effective: Some(1),
            ..node.quota_policy()
        })
        .unwrap();
        assert_eq!(
            node.quotas.lock().unwrap().hosting_member_effective,
            None,
            "the stored policy has no derived field"
        );
        drop(node);
        let reopened = Node::open(dir.path(), "correct horse battery").unwrap();
        assert_eq!(
            reopened.quotas.lock().unwrap().hosting_member_effective,
            None,
            "nor does what was written to disk"
        );
    }

    #[test]
    fn usage_reports_the_disk_and_what_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let node = node(dir.path());
        node.create_space("docs").unwrap();
        node.add_file("docs", "a.bin", &vec![1u8; 50_000][..])
            .unwrap();
        let usage = node.usage();
        assert_eq!(usage.spaces, 1);
        assert!(usage.storage.used >= 50_000);
        assert!(usage.storage.chunks >= 1);
        let disk = usage.disk.expect("a disk");
        assert!(disk.total > 0 && disk.free <= disk.total);
        assert_eq!(usage.hosting.used, 0);
        assert!(usage.hosting.owners.is_empty());
    }
}

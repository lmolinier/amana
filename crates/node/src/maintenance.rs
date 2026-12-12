//! Storage maintenance: background integrity check (scrub) and garbage collection of orphan
//! chunks (GC).
//!
//! Principles:
//!
//! - **Resources are bounded.** Every file read "pays" its size to the disk budget
//!   (`DiskBudget`, 20 MiB/s by default, adjustable or paused); a single thread works; it
//!   yields to ongoing network traffic. Hashing costs as much as reading: bounding the
//!   bytes read also bounds the CPU.
//! - **Resumable.** The cursor is saved (`state/maintenance.json`): a restart resumes
//!   the pass where it left off instead of re-reading everything.
//! - **Repair, not just report.** A tampered local chunk is deleted then fetched from
//!   a peer; a tampered hosted chunk is deleted, its owner will send it again (audit).
//! - **Garbage collection never deletes when in doubt.** If even one of our spaces cannot be
//!   traversed locally, we give up without deleting anything.

use amana_shared_kernel::{canonical, LockExt};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Weak,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use amana_crypto::Hash;
use amana_identity::MemberId;
use amana_library::{ChunkingConfig, Head, HeadStore as _, Library, LibraryError, Space};
use amana_storage::{ChunkId, ChunkStore};
use amana_store_fs::private::write_atomic_private;
use amana_store_fs::{ChunkInfo, FsChunkStore, Integrity, PackOptions, PackReport, StoreStats};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;

use crate::{
    budget::{Halt, DEFAULT_DISK_RATE},
    hosting::Hosted,
    schedule::RateSpec,
    Node, NodeError,
};

pub(crate) const MAINTENANCE_FILE: &str = "maintenance.json";
/// Chunks verified between two cursor saves.
const STEP_CHUNKS: usize = 200;
/// Bytes of network traffic, between two steps, beyond which the check yields.
const FOREGROUND_BYTES: u64 = 256 * 1024;
const FOREGROUND_YIELD: Duration = Duration::from_secs(1);
const MAX_UNREPAIRED: usize = 1000;
/// Default grace period before deleting an orphan chunk.
pub const DEFAULT_GC_GRACE: Duration = Duration::from_secs(3600);

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Progress of the integrity check.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrubStatus {
    pub in_progress: bool,
    /// Start of the current pass or of the last pass (Unix seconds).
    pub cycle_started: Option<u64>,
    /// End of the last complete pass.
    pub last_completed: Option<u64>,
    /// Chunks re-read and bytes read during this pass.
    pub checked: u64,
    pub bytes: u64,
    /// Chunks whose hash no longer matched their name.
    pub corrupt: u64,
    /// Local chunks damaged or missing, then fetched from a peer.
    pub repaired: u64,
    /// Chunks hosted for others, damaged and deleted (their owner will send them again).
    pub hosted_dropped: u64,
    /// Chunks of our spaces that were missing locally (file gone).
    pub missing_reachable: u64,
    /// Lost local chunks that nobody could return to us: **to be handled**.
    pub unrepaired: Vec<String>,
    /// Error encountered while traversing our spaces (folder not found anywhere).
    pub presence_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Cursor {
    store: String,
    id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct MaintenanceFile {
    scrub: ScrubStatus,
    cursor: Option<Cursor>,
    last_gc: Option<GcReport>,
}

/// State displayed by `amana verify`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceStatus {
    pub scrub: ScrubStatus,
    /// Disk rate of background tasks.
    pub disk_rate: RateSpec,
    /// Bytes read by background tasks since startup.
    pub disk_bytes: u64,
    pub last_gc: Option<GcReport>,
}

/// Settings for automatic maintenance.
#[derive(Clone, Debug)]
pub struct MaintenanceOptions {
    /// Delay between two complete integrity-check passes (`ZERO`: no automatic
    /// check).
    pub scrub_interval: Duration,
}

impl Default for MaintenanceOptions {
    fn default() -> Self {
        Self {
            scrub_interval: Duration::from_secs(7 * 24 * 3600),
        }
    }
}

#[derive(Clone, Debug)]
pub struct GcOptions {
    /// Count without deleting anything.
    pub dry_run: bool,
    /// Do not delete what arrived more recently than this.
    pub grace: Duration,
    /// Also ask hosts to forget what is no longer referenced by our spaces.
    pub hosted: bool,
}

impl Default for GcOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            grace: DEFAULT_GC_GRACE,
            hosted: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostGc {
    pub host: String,
    pub listed: usize,
    pub orphans: usize,
    pub dropped: usize,
    pub error: Option<String>,
}

/// What deleting a space removed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSpaceReport {
    pub space: String,
    /// Chunks removed from this node.
    pub local_chunks: usize,
    /// What each host was asked to forget (`error`: it could not be, or not completely).
    pub hosts: Vec<HostGc>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub dry_run: bool,
    pub at: u64,
    /// Local chunks referenced by at least one version of one of our spaces.
    pub referenced: usize,
    pub local_orphans: usize,
    pub local_bytes: u64,
    /// Orphans too recent to be deleted (grace period).
    pub skipped_recent: usize,
    /// Read cache (chunks of other members' spaces) before eviction, in bytes.
    #[serde(default)]
    pub cache_bytes: u64,
    /// Cache chunks evicted to respect the maximum size, and their size.
    #[serde(default)]
    pub cache_evicted: usize,
    #[serde(default)]
    pub cache_evicted_bytes: u64,
    pub hosts: Vec<HostGc>,
}

/// What a pack-grouping pass did (local and hosted storage combined).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackSummary {
    pub chunks_packed: usize,
    pub packs_written: usize,
    pub bytes_packed: u64,
    pub skipped_corrupt: usize,
    /// Packs left alone because a chunk in them could not be read (tried again at the next pass).
    #[serde(default)]
    pub skipped_unreadable: usize,
    pub packs_compacted: usize,
    pub reclaimed_bytes: u64,
}

impl PackSummary {
    fn add(&mut self, r: &PackReport) {
        self.chunks_packed += r.chunks_packed;
        self.packs_written += r.packs_written;
        self.bytes_packed += r.bytes_packed;
        self.skipped_corrupt += r.skipped_corrupt;
        self.skipped_unreadable += r.skipped_unreadable;
        self.packs_compacted += r.packs_compacted;
        self.reclaimed_bytes += r.reclaimed_bytes;
    }
}

/// Occupancy of a storage: standalone chunks and chunks in packs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageSummary {
    pub loose_chunks: usize,
    pub loose_bytes: u64,
    pub packed_chunks: usize,
    pub packed_bytes: u64,
    pub pack_files: usize,
    /// Dead bytes in packs, returned to the disk by the next compaction.
    pub dead_bytes: u64,
}

impl StorageSummary {
    fn add(&mut self, s: &StoreStats) {
        self.loose_chunks += s.loose_chunks;
        self.loose_bytes += s.loose_bytes;
        self.packed_chunks += s.packed_chunks;
        self.packed_bytes += s.packed_bytes;
        self.pack_files += s.pack_files;
        self.dead_bytes += s.dead_bytes;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackInfo {
    /// What this pass did (nothing if `stats_only`).
    pub done: PackSummary,
    pub stats_only: bool,
    pub local: StorageSummary,
    pub hosted: StorageSummary,
}

enum Target {
    Local,
    Hosted(Arc<Hosted>),
}

/// An integrity-check pass in progress: the storages to traverse and the position in the current one.
struct ScrubPlan {
    targets: Vec<(String, Target)>,
    next_target: usize,
    current: Option<CurrentStore>,
    /// Saved cursor of an interrupted pass (to resume after a restart).
    resume: Option<Cursor>,
}

struct CurrentStore {
    index: usize,
    infos: Vec<ChunkInfo>,
    position: usize,
}

enum Step {
    More,
    Finished,
    Paused,
    Stopped,
}

impl Node {
    // ----- Persistence ----------------------------------------------------------------

    pub(crate) fn load_maintenance(dir: &Path) -> MaintenanceFile {
        let bytes = match fs::read(dir.join("state").join(MAINTENANCE_FILE)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Default::default(),
            Err(e) => {
                tracing::warn!("maintenance state unreadable, starting afresh: {e}");
                return Default::default();
            }
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            tracing::warn!("maintenance state damaged, starting afresh: {e}");
            Default::default()
        })
    }

    fn save_maintenance(&self, file: &MaintenanceFile) {
        // Progress of the checks is only a convenience: a failure is reported, not fatal.
        match serde_json::to_vec_pretty(file) {
            Ok(json) => {
                if let Err(e) =
                    write_atomic_private(&self.dir().join("state").join(MAINTENANCE_FILE), &json)
                {
                    tracing::warn!("maintenance state not saved: {e}");
                }
            }
            Err(e) => tracing::warn!("maintenance state not saved: {e}"),
        }
    }

    /// Precision of the last-use date of chunks (5 min by default). Tests
    /// bring it down to zero.
    #[doc(hidden)]
    pub fn set_use_granularity(&self, granularity: Duration) {
        self.local_chunks.set_touch_granularity(granularity);
    }

    pub fn maintenance_status(&self) -> MaintenanceStatus {
        let file = self.maint.locked();
        MaintenanceStatus {
            scrub: file.scrub.clone(),
            disk_rate: self.budget.rate(),
            disk_bytes: self.budget.total(),
            last_gc: file.last_gc.clone(),
        }
    }

    /// Disk rate derived from the policy (default: 20 MiB/s).
    pub(crate) fn disk_rate_from(policy: &crate::schedule::BandwidthPolicy) -> RateSpec {
        policy.disk.unwrap_or(RateSpec::Limited {
            bytes_per_sec: DEFAULT_DISK_RATE,
        })
    }

    // ----- Integrity check ------------------------------------------------------------

    fn targets(&self) -> Vec<(String, Target)> {
        let mut out = vec![("local".to_string(), Target::Local)];
        let mut hosted = self.hosting.all();
        hosted.sort_by(|a, b| a.0.cmp(&b.0));
        out.extend(
            hosted
                .into_iter()
                .map(|(owner, h)| (format!("hosted/{owner}"), Target::Hosted(h))),
        );
        out
    }

    fn scrub_begin(&self) {
        {
            let mut file = self.maint.locked();
            let (last_completed, unrepaired) = (
                file.scrub.last_completed,
                std::mem::take(&mut file.scrub.unrepaired),
            );
            file.scrub = ScrubStatus {
                in_progress: true,
                cycle_started: Some(now_secs()),
                last_completed,
                unrepaired,
                ..ScrubStatus::default()
            };
            file.cursor = None;
            self.save_maintenance(&file);
        }
        self.retry_unrepaired();
        self.presence_check();
    }

    fn scrub_finish(&self) {
        let mut file = self.maint.locked();
        file.scrub.in_progress = false;
        file.scrub.last_completed = Some(now_secs());
        file.cursor = None;
        self.save_maintenance(&file);
    }

    /// Tries again to fetch the chunks that could not be returned earlier.
    fn retry_unrepaired(&self) {
        let pending: Vec<String> = self.maint.locked().scrub.unrepaired.clone();
        for hex in pending {
            let Ok(id) = hex.parse::<ChunkId>() else {
                continue;
            };
            let was_present = self.local_chunks.has(&id).unwrap_or(false);
            if was_present || self.repair_local(&id) {
                let mut file = self.maint.locked();
                file.scrub.unrepaired.retain(|h| *h != hex);
                if !was_present {
                    file.scrub.repaired += 1;
                }
            }
        }
    }

    /// Fetches a local chunk from a peer and stores it.
    fn repair_local(&self, id: &ChunkId) -> bool {
        self.fetch_chunk_remote_pub(id)
            .is_some_and(|bytes| self.local_chunks.put(*id, &bytes).is_ok())
    }

    /// Are all the chunks of our spaces there? (Without re-reading their content.) Whatever is missing is
    /// fetched from a host.
    fn presence_check(&self) {
        let me = self.identity.id();
        let owned: Vec<_> = self
            .state()
            .spaces
            .values()
            .filter(|s| s.is_owned_by(&me))
            .cloned()
            .collect();
        let (mut missing, mut repaired) = (0u64, 0u64);
        let fetched_before = self.net_store.fetched();
        let mut unrepaired = Vec::new();
        let mut error = None;
        for space in &owned {
            match self.retained_chunks(space) {
                Ok(ids) => {
                    for id in ids {
                        if self.local_chunks.has(&id).unwrap_or(true) {
                            continue;
                        }
                        missing += 1;
                        if self.repair_local(&id) {
                            repaired += 1;
                        } else {
                            unrepaired.push(id.to_string());
                        }
                    }
                }
                Err(e) => {
                    error = Some(format!(
                        "space {}: {e}",
                        space.id().to_string()[..8].to_owned()
                    ))
                }
            }
        }
        // Missing folders are fetched along the traversal (the storage goes to get them
        // from peers): we count them too.
        let dirs = self.net_store.fetched() - fetched_before;
        missing += dirs;
        repaired += dirs;
        let mut file = self.maint.locked();
        file.scrub.missing_reachable += missing;
        file.scrub.repaired += repaired;
        for hex in unrepaired {
            if file.scrub.unrepaired.len() < MAX_UNREPAIRED && !file.scrub.unrepaired.contains(&hex)
            {
                file.scrub.unrepaired.push(hex);
            }
        }
        if error.is_some() {
            file.scrub.presence_error = error;
        }
        self.save_maintenance(&file);
    }

    /// Is the network currently serving a transfer? Then the check yields.
    fn foreground_busy(&self, last_seen: &mut u64) -> bool {
        let Some(net) = self.net() else { return false };
        let b = net.network.bandwidth();
        let total = b.up.total() + b.down.total();
        let busy = total.saturating_sub(*last_seen) > FOREGROUND_BYTES;
        *last_seen = total;
        busy
    }

    /// Prepares a pass: the list of storages, and where to resume (saved cursor).
    fn scrub_plan(&self) -> ScrubPlan {
        ScrubPlan {
            targets: self.targets(),
            next_target: 0,
            current: None,
            resume: self.maint.locked().cursor.clone(),
        }
    }

    /// Verifies at most `max_chunks` chunks, from where the pass currently is.
    ///
    /// The list of a storage's chunks is read only **once** (when the pass enters it) and
    /// kept in `plan` between steps: re-reading the directory at each step would make the pass
    /// quadratic. The memory kept is that of the largest storage (~56 bytes per chunk).
    fn scrub_step(&self, plan: &mut ScrubPlan, max_chunks: usize, stop: &AtomicBool) -> Step {
        let mut remaining = max_chunks;
        let mut traffic = 0u64;
        let mut delta = ScrubStatus::default();
        let mut result = Step::Finished;
        let mut resume: Option<Cursor> = None;
        'work: loop {
            if plan.current.is_none() {
                let Some((key, target)) = plan.targets.get(plan.next_target) else {
                    break;
                };
                plan.next_target += 1;
                let resume_here = match &plan.resume {
                    Some(c) if *key < c.store => continue,
                    Some(c) if c.store == *key => c.id.parse::<ChunkId>().ok(),
                    _ => None,
                };
                let infos: Vec<ChunkInfo> = match target {
                    Target::Local => match self.local_chunks.scan() {
                        Ok(infos) => infos,
                        // An unreadable chunk store is not an empty one: a pass that went through
                        // it would end having verified nothing and reset the cycle. It waits, and
                        // starts this store again at the next round.
                        Err(e) => {
                            tracing::warn!(
                                "scrub: the chunk store cannot be listed ({e}); waiting"
                            );
                            plan.next_target -= 1;
                            result = Step::Paused;
                            break 'work;
                        }
                    },
                    // A host that does not answer is skipped: it is checked at a later pass.
                    Target::Hosted(h) => h.chunks.scan().unwrap_or_default(),
                };
                let start = resume_here
                    .map(|c| infos.partition_point(|i| i.id <= c))
                    .unwrap_or(0);
                plan.current = Some(CurrentStore {
                    index: plan.next_target - 1,
                    infos,
                    position: start,
                });
            }
            let current = plan.current.as_mut().expect("current store");
            let (key, target) = &plan.targets[current.index];
            while let Some(info) = current.infos.get(current.position).copied() {
                if remaining == 0 {
                    result = Step::More;
                    break 'work;
                }
                if stop.load(Ordering::SeqCst) {
                    result = Step::Stopped;
                    break 'work;
                }
                match self.budget.acquire(info.size, stop) {
                    Ok(()) => {}
                    Err(Halt::Paused) => {
                        result = Step::Paused;
                        break 'work;
                    }
                    Err(Halt::Stopped) => {
                        result = Step::Stopped;
                        break 'work;
                    }
                }
                let verdict = match target {
                    Target::Local => self.local_chunks.verify(&info.id),
                    Target::Hosted(h) => h.chunks.verify(&info.id),
                };
                delta.checked += 1;
                delta.bytes += info.size;
                if let Ok(Integrity::Corrupted) = verdict {
                    delta.corrupt += 1;
                    match target {
                        Target::Local => {
                            // A chunk that cannot be deleted cannot be repaired either: it is
                            // reported, not counted as handled.
                            let deleted = self.local_chunks.delete(&info.id);
                            if let Err(e) = &deleted {
                                tracing::warn!("corrupted chunk {} not deleted: {e}", info.id);
                            }
                            if deleted.is_ok() && self.repair_local(&info.id) {
                                delta.repaired += 1;
                            } else {
                                delta.unrepaired.push(info.id.to_string());
                            }
                        }
                        Target::Hosted(h) => match h.drop_corrupt(&info.id) {
                            Ok(_) => delta.hosted_dropped += 1,
                            Err(e) => {
                                tracing::warn!(
                                    "corrupted hosted chunk {} not dropped: {e:?}",
                                    info.id
                                )
                            }
                        },
                    }
                }
                resume = Some(Cursor {
                    store: key.clone(),
                    id: info.id.to_string(),
                });
                current.position += 1;
                remaining -= 1;
                if delta.checked % 32 == 0 && self.foreground_busy(&mut traffic) {
                    std::thread::sleep(FOREGROUND_YIELD);
                }
            }
            // This storage is finished: move on to the next one.
            plan.current = None;
            plan.resume = None;
        }
        self.local_chunks.flush();
        for (_, target) in &plan.targets {
            if let Target::Hosted(h) = target {
                h.chunks.flush();
            }
        }
        let mut file = self.maint.locked();
        let s = &mut file.scrub;
        s.checked += delta.checked;
        s.bytes += delta.bytes;
        s.corrupt += delta.corrupt;
        s.repaired += delta.repaired;
        s.hosted_dropped += delta.hosted_dropped;
        for hex in delta.unrepaired {
            if s.unrepaired.len() < MAX_UNREPAIRED {
                s.unrepaired.push(hex);
            }
        }
        if resume.is_some() {
            file.cursor = resume;
        }
        self.save_maintenance(&file);
        result
    }

    /// Verifies the whole storage now (local and hosted), to the end, at the pace of the disk
    /// budget. Blocking.
    pub fn scrub_now(&self) -> Result<ScrubStatus, NodeError> {
        if Handle::try_current().is_ok() {
            return Err(NodeError::Invalid(
                "check impossible from the network runtime".into(),
            ));
        }
        let stop = AtomicBool::new(false);
        self.scrub_begin();
        let mut plan = self.scrub_plan();
        loop {
            match self.scrub_step(&mut plan, STEP_CHUNKS, &stop) {
                Step::More => {}
                Step::Finished => break,
                Step::Paused => {
                    return Err(NodeError::Invalid(
                        "background tasks are paused (amana limits set --disk …), or the chunk store cannot be listed"
                            .into(),
                    ))
                }
                Step::Stopped => break,
            }
        }
        self.scrub_finish();
        Ok(self.maintenance_status().scrub)
    }

    /// Advances the check by at most `max_chunks` chunks (starting it if needed). `true` when
    /// the pass is finished. Used by resume tests.
    #[doc(hidden)]
    pub fn scrub_partial(&self, max_chunks: usize) -> Result<bool, NodeError> {
        let stop = AtomicBool::new(false);
        if !self.maint.locked().scrub.in_progress {
            self.scrub_begin();
        }
        let mut plan = self.scrub_plan();
        match self.scrub_step(&mut plan, max_chunks, &stop) {
            Step::Finished => {
                self.scrub_finish();
                Ok(true)
            }
            Step::More => Ok(false),
            Step::Paused => Err(NodeError::Invalid("background tasks paused".into())),
            Step::Stopped => Ok(false),
        }
    }

    fn scrub_due(&self, interval: Duration) -> bool {
        let file = self.maint.locked();
        if file.scrub.in_progress {
            return true;
        }
        match file.scrub.cycle_started {
            None => true,
            Some(started) => now_secs().saturating_sub(started) >= interval.as_secs(),
        }
    }

    /// Starts the automatic check as a background task (a single thread).
    pub fn start_maintenance(self: &Arc<Self>, options: MaintenanceOptions) -> std::io::Result<()> {
        if options.scrub_interval.is_zero() {
            return Ok(());
        }
        let (tx, rx) = mpsc::channel::<()>();
        *self.maint_tx.locked() = Some(tx);
        let stop = self.maint_stop.clone();
        stop.store(false, Ordering::SeqCst);
        let weak: Weak<Node> = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("amana-maintenance".into())
            .spawn(move || {
                let idle = Duration::from_secs(30);
                // The current pass (chunk list read once, kept between steps).
                let mut plan: Option<ScrubPlan> = None;
                loop {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Some(node) = weak.upgrade() else { break };
                    if !node.scrub_due(options.scrub_interval) {
                        drop(node);
                        if matches!(
                            rx.recv_timeout(idle),
                            Err(mpsc::RecvTimeoutError::Disconnected)
                        ) {
                            break;
                        }
                        continue;
                    }
                    // A round that panics is cut short: the pass starts again, after a pause.
                    let Some(step) = crate::survive::round("scrub", || {
                        let begun = node.maint.locked().scrub.in_progress;
                        if !begun {
                            node.scrub_begin();
                            plan = None;
                        }
                        node.scrub_step(
                            plan.get_or_insert_with(|| node.scrub_plan()),
                            STEP_CHUNKS,
                            &stop,
                        )
                    }) else {
                        plan = None;
                        drop(node);
                        if matches!(
                            rx.recv_timeout(idle),
                            Err(mpsc::RecvTimeoutError::Disconnected)
                        ) {
                            break;
                        }
                        continue;
                    };
                    match step {
                        Step::More => {}
                        Step::Finished => {
                            plan = None;
                            crate::survive::round("after the scrub", || {
                                node.scrub_finish();
                                // The hooks look at everything again: what a failure or a crash
                                // left undone (a thumbnail) is made up for, without a restart.
                                node.emit(crate::hooks::FileEvent::Changed);
                                // Grouping of small chunks (once the pass is finished).
                                if let Err(e) = node.pack_now(false) {
                                    tracing::debug!("pack grouping: {e}");
                                }
                                // Retention and cache cap: applied after each pass.
                                if node.retention_policy().is_active() {
                                    if let Err(e) = node.gc_now(GcOptions::default()) {
                                        tracing::debug!("automatic garbage collection: {e}");
                                    }
                                }
                            });
                        }
                        Step::Paused => {
                            drop(node);
                            if matches!(
                                rx.recv_timeout(idle),
                                Err(mpsc::RecvTimeoutError::Disconnected)
                            ) {
                                break;
                            }
                        }
                        Step::Stopped => break,
                    }
                }
            })
            .map(|_| ())
    }

    pub fn stop_maintenance(&self) {
        self.maint_stop.store(true, Ordering::SeqCst);
        self.maint_tx.locked().take();
    }

    // ----- Pack grouping --------------------------------------------------------------

    /// Groups small chunks into packs (local and hosted storage), compacts packs that are too
    /// dead, at the pace of the disk budget. With `stats_only`, only measures.
    pub fn pack_now(&self, stats_only: bool) -> Result<PackInfo, NodeError> {
        let stop = AtomicBool::new(false);
        let mut info = PackInfo {
            stats_only,
            ..PackInfo::default()
        };
        let storage_err =
            |e: amana_storage::StorageError| NodeError::Corrupted(format!("chunk storage: {e}"));
        if !stats_only {
            let options = PackOptions::default();
            let mut stores: Vec<FsChunkStore> = vec![(*self.local_chunks).clone()];
            stores.extend(
                self.hosting
                    .all()
                    .into_iter()
                    .map(|(_, h)| h.chunks.clone()),
            );
            for store in stores {
                // The disk budget pays for each read; when paused, the pass stops there.
                let report = store
                    .pack(&options, |bytes| self.budget.acquire(bytes, &stop).is_ok())
                    .map_err(storage_err)?;
                info.done.add(&report);
            }
        }
        info.local
            .add(&self.local_chunks.stats().map_err(storage_err)?);
        for (_, hosted) in self.hosting.all() {
            info.hosted
                .add(&hosted.chunks.stats().map_err(storage_err)?);
        }
        Ok(info)
    }

    // ----- Deleting a space ----------------------------------------------------------

    /// Takes out of `doomed` what `space` still uses: for one of ours, what retention keeps (the
    /// index remembered between calls); for one read on demand, all it references in the cache.
    fn spare_space(
        &self,
        library: &Library,
        space: &Space,
        me: &MemberId,
        doomed: &mut HashSet<ChunkId>,
    ) -> Result<(), LibraryError> {
        if space.is_owned_by(me) {
            self.spare_retained(library, space, doomed)
        } else {
            library.spare_reachable(space, true, true, doomed)
        }
    }

    /// Deletes one of **our** spaces and everything that belongs to it: its entry (and the keys),
    /// its versions, its chunks (those another space does not share), then, at every reachable
    /// host, its versions and its chunks. A host that cannot be reached keeps what it holds: it
    /// is named in the report, and `gc --hosted` removes the chunks later. Readers keep a space
    /// that no longer has any content (they remove it themselves).
    ///
    /// `confirm` repeats the name.
    pub fn delete_space(&self, name: &str, confirm: &str) -> Result<DeleteSpaceReport, NodeError> {
        if confirm != name {
            return Err(NodeError::Invalid(
                "repeat the space's name to confirm its deletion".into(),
            ));
        }
        if Handle::try_current().is_ok() {
            return Err(NodeError::Invalid(
                "deletion impossible from the network runtime".into(),
            ));
        }
        let me = self.identity.id();
        let library = Library::new(
            self.local_chunks.clone() as Arc<dyn ChunkStore>,
            self.heads.clone() as Arc<dyn amana_library::HeadStore>,
            self.clock.clone(),
            ChunkingConfig::default(),
        );
        let not_traversable = |what: &str, e: LibraryError| {
            NodeError::Invalid(format!(
                "nothing was deleted: {what} cannot be traversed ({e})"
            ))
        };

        // Walking the versions of the spaces is the long part, and on a slow disk it takes
        // minutes. It is done first, with nothing held: the node goes on serving and storing. What
        // the writers do meanwhile is picked up below, under the guard, which only reads what was
        // written since.
        let early_space = self
            .state()
            .spaces
            .get(name)
            .ok_or_else(|| NodeError::NoSuchSpace(name.to_string()))?
            .clone();
        if !early_space.is_owned_by(&me) {
            return Err(NodeError::Invalid(format!(
                "{name} is a space shared with us: forget it instead"
            )));
        }
        let seen: HashSet<Hash> = self
            .heads
            .history(&early_space.id())
            .map_err(|e| NodeError::Invalid(format!("the space cannot be traversed: {e}")))?
            .iter()
            .map(Head::hash)
            .collect();
        // Everything the space ever referenced, minus what other spaces still use.
        let mut doomed: HashSet<ChunkId> = library
            .reachable_chunks_lenient(&early_space, true)
            .map_err(|e| NodeError::Invalid(format!("the space cannot be traversed: {e}")))?
            .into_iter()
            .collect();
        let others: Vec<(String, Space)> = self
            .state()
            .spaces
            .iter()
            .filter(|(n, _)| n.as_str() != name)
            .map(|(n, sp)| (n.clone(), sp.clone()))
            .collect();
        // The tip of each space read on demand when it was walked: it is walked again only if it moved.
        let mut walked: HashMap<String, Option<Hash>> = HashMap::new();
        for (other_name, other) in &others {
            // Nothing is held here: if the node is over its memory objective, what is more urgent
            // has the room first.
            amana_shared_kernel::memory::wait_for_room();
            self.spare_space(&library, other, &me, &mut doomed)
                .map_err(|e| not_traversable(&format!("space {other_name}"), e))?;
            if !other.is_owned_by(&me) {
                walked.insert(
                    other_name.clone(),
                    self.heads
                        .latest(&other.id())
                        .ok()
                        .flatten()
                        .map(|h| h.hash()),
                );
            }
        }

        let (space_id, local_chunks) = {
            let _writers = self.exclusive_guard();
            let mut state = self.state();
            let space = state
                .spaces
                .get(name)
                .ok_or_else(|| NodeError::NoSuchSpace(name.to_string()))?
                .clone();
            if !space.is_owned_by(&me) {
                return Err(NodeError::Invalid(format!(
                    "{name} is a space shared with us: forget it instead"
                )));
            }
            // What was written to the space since: its new versions only.
            let fresh: Vec<Head> = self
                .heads
                .history(&space.id())
                .map_err(|e| NodeError::Invalid(format!("the space cannot be traversed: {e}")))?
                .into_iter()
                .filter(|h| !seen.contains(&h.hash()))
                .collect();
            doomed.extend(
                library
                    .reachable_chunks_of(&space, &fresh, true)
                    .map_err(|e| {
                        NodeError::Invalid(format!("the space cannot be traversed: {e}"))
                    })?,
            );
            // The other spaces, as they are now: the ones that did not change cost nothing (their
            // index is up to date); a space read on demand is walked again only if it moved.
            for (other_name, other) in &state.spaces {
                if other_name == name {
                    continue;
                }
                if !other.is_owned_by(&me) {
                    let tip = self
                        .heads
                        .latest(&other.id())
                        .ok()
                        .flatten()
                        .map(|h| h.hash());
                    if walked.get(other_name) == Some(&tip) {
                        continue;
                    }
                }
                self.spare_space(&library, other, &me, &mut doomed)
                    .map_err(|e| not_traversable(&format!("space {other_name}"), e))?;
            }
            state.spaces.remove(name);
            self.persist(state)?;
            // The versions go with the entry: they would bring the space back at the next start.
            self.heads
                .remove_space(&space.id())
                .map_err(|e| NodeError::Corrupted(format!("versions of {name}: {e}")))?;
            self.reachable.locked().remove(&space.id());
            let mut deleted = 0;
            for id in &doomed {
                if self.local_chunks.delete(id).is_ok() {
                    deleted += 1;
                }
            }
            self.local_chunks.flush();
            (space.id(), deleted)
        };

        let heads = self.drop_space_on_hosts(space_id);
        let gc = self.gc_now(GcOptions {
            hosted: true,
            ..GcOptions::default()
        })?;
        Ok(DeleteSpaceReport {
            space: name.to_string(),
            local_chunks,
            hosts: gc
                .hosts
                .into_iter()
                .map(|mut host| {
                    if let Some((_, Some(error))) = heads.iter().find(|(h, _)| *h == host.host) {
                        host.error.get_or_insert_with(|| error.clone());
                    }
                    host
                })
                .collect(),
        })
    }

    // ----- Orphan garbage collection --------------------------------------------------

    /// Deletes the local chunks that no version of any of our spaces references anymore.
    ///
    /// Safeguards: the **set of spaces** must be traversable locally (a single failure
    /// abandons everything, without deleting anything); writes are suspended during the computation;
    /// a recent chunk is never deleted (`grace`).
    pub fn gc_now(&self, options: GcOptions) -> Result<GcReport, NodeError> {
        if Handle::try_current().is_ok() {
            return Err(NodeError::Invalid(
                "garbage collection impossible from the network runtime".into(),
            ));
        }
        // Hosts are queried BEFORE the references are computed: that way a chunk they
        // list for us that is not referenced *afterwards* cannot come from a write
        // that happened in the meantime.
        let listings = if options.hosted {
            self.list_all_hosted()
        } else {
            Vec::new()
        };

        // The chunks are listed before the writers are stopped, for the same reason as the hosts: a
        // chunk written after the listing is not in it, so it cannot be taken for an orphan. The
        // walk of the chunk store is the slow part on a network disk, and writers need not wait
        // for it.
        let now = SystemTime::now();
        let all_local = self
            .local_chunks
            .scan()
            .map_err(|e| NodeError::Corrupted(format!("chunk storage: {e}")))?;

        let me = self.identity.id();
        // Strictly local read: no network fallback during the computation.
        let local_library = Library::new(
            self.local_chunks.clone() as Arc<dyn ChunkStore>,
            self.heads.clone() as Arc<dyn amana_library::HeadStore>,
            self.clock.clone(),
            ChunkingConfig::default(),
        );
        let references = |space: &Space| {
            if space.is_owned_by(&me) {
                self.retained_chunks_in(&local_library, space)
            } else {
                // A space read on demand has an incomplete cache by nature.
                local_library.reachable_chunks_lenient(space, true)
            }
        };
        // What a space refers to, with what that depends on: its newest version, its keys, the
        // retention. The same fingerprint later means the same answer.
        let fingerprint = |space: &Space| {
            let tip = self.heads.latest(&space.id()).ok()?.map(|h| h.hash());
            let keys = canonical::encode(space).ok()?;
            Some((tip, keys, self.retention_policy()))
        };

        // Walking the versions of every space is the long part. It is done first, while the
        // writers still work; once they are held back, only the spaces that changed since are
        // walked again. A space that cannot be walked is left for the pass under the guard, which
        // is the one to report it.
        let mut early: HashMap<_, _> = self
            .state()
            .spaces
            .values()
            .cloned()
            .filter_map(|space| {
                // The writers still work here: over its memory objective, the node lets them have
                // the room before it lists the chunks of another space.
                amana_shared_kernel::memory::wait_for_room();
                let print = fingerprint(&space)?;
                let ids = references(&space).ok()?;
                Some((space.id(), (print, ids)))
            })
            .collect();

        let writers = self.exclusive_guard();
        let spaces: Vec<_> = self.state().spaces.values().cloned().collect();
        // The sets are large (every chunk of every version kept): they are moved, never copied,
        // and the owned ones are only told apart when a cache cap or the hosts need them.
        let cap = self.retention_policy().cache_max_bytes;
        let mut referenced: HashSet<ChunkId> = HashSet::new();
        let mut owned_referenced: HashSet<ChunkId> = HashSet::new();
        for space in &spaces {
            let owned = space.is_owned_by(&me);
            let ids = match (early.remove(&space.id()), fingerprint(space)) {
                (Some((print, ids)), Some(now)) if print == now => Ok(ids),
                _ => references(space),
            }
            .map_err(|e| {
                NodeError::Invalid(format!(
                    "garbage collection aborted, nothing was deleted: space {} cannot be \
                                 traversed locally ({e}). Run `amana verify --now` to repair.",
                    space.id().to_string()[..8].to_owned()
                ))
            })?;
            if owned && (cap.is_some() || options.hosted) {
                owned_referenced.extend(ids.iter().copied());
            }
            referenced.extend(ids);
        }

        let mut report = GcReport {
            dry_run: options.dry_run,
            at: now_secs(),
            referenced: referenced.len(),
            ..GcReport::default()
        };
        let old_enough = |info: &ChunkInfo| {
            info.modified
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age >= options.grace)
        };
        for info in &all_local {
            if referenced.contains(&info.id) {
                continue;
            }
            if !old_enough(info) {
                report.skipped_recent += 1;
                continue;
            }
            report.local_orphans += 1;
            report.local_bytes += info.size;
            if !options.dry_run {
                let _ = self.local_chunks.delete(&info.id);
            }
        }

        // Read cache: what is referenced only by spaces of other members. Beyond
        // the maximum size, the least recently used chunks are evicted (modification
        // date, refreshed at each read or send to a peer); they are fetched again from the
        // owner or a host, verified by their hash.
        if let Some(cap) = cap {
            let mut cache: Vec<&ChunkInfo> = all_local
                .iter()
                .filter(|i| referenced.contains(&i.id) && !owned_referenced.contains(&i.id))
                .collect();
            let mut total: u64 = cache.iter().map(|i| i.size).sum();
            report.cache_bytes = total;
            cache.sort_by_key(|i| i.modified.unwrap_or(now));
            for info in cache {
                if total <= cap {
                    break;
                }
                if !old_enough(info) {
                    continue;
                }
                total -= info.size;
                report.cache_evicted += 1;
                report.cache_evicted_bytes += info.size;
                if !options.dry_run {
                    let _ = self.local_chunks.delete(&info.id);
                }
            }
        }

        let mut to_drop = Vec::new();
        for (host, ids) in listings {
            let orphans: Vec<ChunkId> = ids
                .iter()
                .filter(|id| !owned_referenced.contains(id))
                .copied()
                .collect();
            let entry = HostGc {
                host: host.label,
                listed: ids.len(),
                orphans: orphans.len(),
                dropped: 0,
                error: host.error,
            };
            if let (false, None, Some(peer), false) =
                (options.dry_run, &entry.error, host.peer, orphans.is_empty())
            {
                // The call to the host is a network call: it is made once the writers are let
                // go. What the host holds is a copy, and the node sends it again if a write
                // needs it in the meantime.
                to_drop.push((report.hosts.len(), peer, orphans));
            }
            report.hosts.push(entry);
        }
        drop(writers);
        for (at, peer, orphans) in to_drop {
            match self.drop_on_host(&peer, &orphans) {
                Ok(n) => report.hosts[at].dropped = n,
                Err(e) => report.hosts[at].error = Some(e),
            }
        }

        self.local_chunks.flush();
        let mut file = self.maint.locked();
        file.last_gc = Some(report.clone());
        self.save_maintenance(&file);
        Ok(report)
    }
}

/// What a host listed for us.
pub(crate) struct HostListing {
    pub(crate) label: String,
    pub(crate) peer: Option<amana_net::Peer>,
    pub(crate) error: Option<String>,
}

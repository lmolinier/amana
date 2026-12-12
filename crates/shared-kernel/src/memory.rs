//! The memory a process aims to stay within, and what the parts that use a lot of it take from it.
//!
//! Three things work together:
//!
//! - the **objective**, below;
//! - a **pool** that the big jobs (decoding a picture, a program that makes thumbnails) reserve
//!   their memory from before they start ([`reserve`]): they wait for room, and a job bigger than
//!   the pool goes alone;
//! - the **measure** ([`watch`]): what the process really holds, read every second. The pool does
//!   not admit a job while the process is over its objective, and the background work waits between
//!   two batches ([`wait_for_room`]), so that a node that is busy with something else (a deletion, a
//!   large space) does not also decode pictures.
//!
//! The objective is **given** (`--memory-mb`, the person who runs the daemon knows their machine) or
//! **found**: the limit of the control group the process runs in (a systemd `MemoryMax`, a
//! container's limit), else a share of the machine's memory. Whoever needs a threshold (the
//! decoding of pictures, the programs that make thumbnails) asks for a share of it with [`share`],
//! with the value it had before as the fallback where nothing can be found (other systems).

use std::sync::OnceLock;

/// Where the objective comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Said by the person who runs the daemon.
    Given,
    /// The limit of the control group (systemd `MemoryMax` or `MemoryHigh`, a container).
    ControlGroup,
    /// A share of the machine's memory: nothing limits the process but the machine.
    Machine,
}

impl Source {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Given => "given",
            Self::ControlGroup => "from the control group's limit",
            Self::Machine => "from the machine's memory",
        }
    }
}

/// What the process aims to stay within (anonymous memory: the page cache is the system's to
/// reclaim and does not count).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Objective {
    pub bytes: u64,
    pub source: Source,
}

/// What a control group's limit leaves aside: an eighth of it, and at least 64 MB. What counts
/// against the limit is the anonymous memory of the process and of the programs it starts (ffmpeg),
/// and the kernel's own (stacks, tables, sockets: a few MB, measured); the files read are cache,
/// which the system takes back when it needs the room, but a cache squeezed to nothing makes the
/// disk thrash, and a limit that is reached kills the process: so the objective keeps a margin
/// below the limit, a fixed one on small limits (where the margin is the cache) and a proportional
/// one on large ones. It never goes below half the limit.
const MARGIN_PERCENT: u64 = 12;
const MIN_MARGIN: u64 = 64 * 1024 * 1024;
/// Part of the machine's memory, when nothing limits the process: it shares the machine with the
/// system and what else runs there.
const OF_MACHINE_PERCENT: u64 = 50;
/// Part of the objective the big jobs may reserve in all: the rest is for what the node keeps
/// (its caches, its connections) and the programs they run.
const POOL_PERCENT: u64 = 50;

static OBJECTIVE: OnceLock<Option<Objective>> = OnceLock::new();

/// Fixes the objective of the process, once, at start: `given_mb` if there is one (and not zero),
/// else what is found. Returns it. A later call changes nothing.
pub fn configure(given_mb: Option<u64>) -> Option<Objective> {
    *OBJECTIVE.get_or_init(|| match given_mb.filter(|mb| *mb > 0) {
        Some(mb) => Some(Objective {
            bytes: mb.saturating_mul(1024 * 1024),
            source: Source::Given,
        }),
        None => find(),
    })
}

/// The objective of the process (found if [`configure`] was not called).
pub fn objective() -> Option<Objective> {
    configure(None)
}

/// A share of the objective, `percent` of it, kept between `floor` and `ceiling`; `fallback` when
/// there is no objective.
pub fn share(percent: u64, floor: u64, ceiling: u64, fallback: u64) -> u64 {
    match objective() {
        Some(o) => scaled(o.bytes, percent, floor, ceiling),
        None => fallback,
    }
}

fn scaled(bytes: u64, percent: u64, floor: u64, ceiling: u64) -> u64 {
    (bytes / 100 * percent).clamp(floor, ceiling.max(floor))
}

fn find() -> Option<Objective> {
    let machine = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| meminfo_total(&text));
    let group = control_group_limit();
    objective_from(group, machine)
}

fn objective_from(group: Option<u64>, machine: Option<u64>) -> Option<Objective> {
    match (group, machine) {
        // A limit above the machine is no limit.
        (Some(limit), machine) if machine.is_none_or(|m| limit < m) => Some(Objective {
            bytes: limit
                - (limit / 100 * MARGIN_PERCENT)
                    .max(MIN_MARGIN)
                    .min(limit / 2),
            source: Source::ControlGroup,
        }),
        (_, Some(machine)) => Some(Objective {
            bytes: machine / 100 * OF_MACHINE_PERCENT,
            source: Source::Machine,
        }),
        _ => None,
    }
}

/// `MemTotal` of `/proc/meminfo`, in bytes.
fn meminfo_total(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kib.checked_mul(1024)
}

/// A limit as the kernel writes it: a number of bytes, or `max` (none). The old (v1) hierarchy
/// writes a huge number for none.
fn parse_limit(text: &str) -> Option<u64> {
    let value: u64 = text.trim().parse().ok()?;
    (value < 1 << 50).then_some(value)
}

/// The smallest limit set on the control group of the process or on any group above it.
fn control_group_limit() -> Option<u64> {
    let mine = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let mut smallest: Option<u64> = None;
    let mut note = |limit: Option<u64>| {
        if let Some(limit) = limit {
            smallest = Some(smallest.map_or(limit, |s| s.min(limit)));
        }
    };
    if let Some(path) = mine.lines().find_map(|l| l.strip_prefix("0::")) {
        // The unified hierarchy: the group and its parents, up to the root.
        let mut dir = std::path::PathBuf::from("/sys/fs/cgroup");
        let mut dirs = vec![dir.clone()];
        for part in path.split('/').filter(|p| !p.is_empty()) {
            dir.push(part);
            dirs.push(dir.clone());
        }
        for dir in dirs {
            for file in ["memory.max", "memory.high"] {
                note(
                    std::fs::read_to_string(dir.join(file))
                        .ok()
                        .and_then(|t| parse_limit(&t)),
                );
            }
        }
    } else {
        note(
            std::fs::read_to_string("/sys/fs/cgroup/memory/memory.limit_in_bytes")
                .ok()
                .and_then(|t| parse_limit(&t)),
        );
    }
    smallest
}

/// A pool of bytes that jobs reserve before they run.
pub struct Pool {
    size: u64,
    used: std::sync::Mutex<u64>,
    freed: std::sync::Condvar,
    /// Whether to hold jobs back while the process is over its objective (the shared pool does).
    measured: bool,
}

/// What a job holds of a [`Pool`]: given back when it is dropped.
pub struct Reservation<'a> {
    pool: &'a Pool,
    bytes: u64,
}

impl Pool {
    pub fn new(size: u64) -> Self {
        Self {
            size,
            used: std::sync::Mutex::new(0),
            freed: std::sync::Condvar::new(),
            measured: false,
        }
    }

    /// Waits until `bytes` fit in the pool, or nothing else holds any (a job bigger than the pool
    /// runs alone), then holds them. With the measure on, a job also waits while the process is
    /// over its objective, unless it would be alone.
    pub fn acquire(&self, bytes: u64) -> Reservation<'_> {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        while *used > 0 && (*used + bytes > self.size || (self.measured && over_objective())) {
            // The measure changes without anyone saying so: look again from time to time.
            used = self
                .freed
                .wait_timeout(used, std::time::Duration::from_millis(500))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        *used += bytes;
        Reservation { pool: self, bytes }
    }

    /// Bytes held now.
    pub fn in_use(&self) -> u64 {
        *self.used.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn size(&self) -> u64 {
        self.size
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut used = self.pool.used.lock().unwrap_or_else(|e| e.into_inner());
        *used = used.saturating_sub(self.bytes);
        self.pool.freed.notify_all();
    }
}

/// The pool of the process, sized from the objective (half of it; 96 MB without one), unless
/// `AMANA_THUMBNAIL_MEMORY_MB` (the name it had when only pictures used it) says otherwise.
fn shared() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| {
        let size = std::env::var("AMANA_THUMBNAIL_MEMORY_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|mb| *mb > 0)
            .map(|mb| mb.saturating_mul(1024 * 1024))
            .unwrap_or_else(|| share(POOL_PERCENT, 32 << 20, 4096 << 20, 96 << 20));
        Pool {
            measured: true,
            ..Pool::new(size)
        }
    })
}

/// Reserves `bytes` from the pool of the process before a big job: see [`Pool::acquire`].
pub fn reserve(bytes: u64) -> Reservation<'static> {
    shared().acquire(bytes)
}

/// What is reserved now, and the size of the pool.
pub fn reserved() -> (u64, u64) {
    let pool = shared();
    (pool.in_use(), pool.size())
}

/// What the process holds, as last measured (0 until [`watch`] has looked).
static MEASURED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What the process holds of what counts against its limit, in bytes, as last measured.
pub fn measured() -> Option<u64> {
    match MEASURED.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        bytes => Some(bytes),
    }
}

/// Whether the process holds more than its objective.
pub fn over_objective() -> bool {
    match (measured(), objective()) {
        (Some(held), Some(o)) => held > o.bytes,
        _ => false,
    }
}

/// Starts the measure: a thread that looks every second at what the process holds. Call once, at
/// start, after [`configure`]. Without an objective there is nothing to compare with: nothing is
/// started.
pub fn watch() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if objective().is_none() || STARTED.set(()).is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("amana-memory".into())
        .spawn(|| loop {
            if let Some(bytes) = sample() {
                MEASURED.store(bytes.max(1), std::sync::atomic::Ordering::Relaxed);
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        });
}

/// The most the background work waits at a time for the process to come back under its objective:
/// work that is not allowed to go on at all would never end if what the node keeps is itself the
/// cause.
const WAIT_FOR_ROOM: std::time::Duration = std::time::Duration::from_secs(30);

/// Called by background work between two batches: waits (up to 30 seconds) while the process
/// holds more than its objective, so that it gives room to what is more urgent. Returns whether it
/// had to wait.
pub fn wait_for_room() -> bool {
    let start = std::time::Instant::now();
    let mut waited = false;
    while over_objective() && start.elapsed() < WAIT_FOR_ROOM {
        waited = true;
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    waited
}

/// What the process holds that counts against its limit: the control group's anonymous memory and
/// kernel memory (it includes the programs the process started), else the process's own anonymous
/// memory.
fn sample() -> Option<u64> {
    if let Some(stat) =
        own_group_dir().and_then(|d| std::fs::read_to_string(d.join("memory.stat")).ok())
    {
        if let Some(anon) = stat_value(&stat, "anon") {
            return Some(anon + stat_value(&stat, "kernel").unwrap_or(0));
        }
    }
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kib: u64 = status
        .lines()
        .find_map(|l| l.strip_prefix("RssAnon:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(kib * 1024)
}

fn own_group_dir() -> Option<std::path::PathBuf> {
    let mine = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = mine.lines().find_map(|l| l.strip_prefix("0::"))?;
    Some(std::path::PathBuf::from("/sys/fs/cgroup").join(path.trim_start_matches('/')))
}

/// A field of `memory.stat` (`name value`).
fn stat_value(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|l| {
        let (key, value) = l.split_once(' ')?;
        (key == name).then(|| value.trim().parse().ok()).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_read_as_the_kernel_writes_them() {
        assert_eq!(parse_limit("461373440\n"), Some(461_373_440));
        assert_eq!(parse_limit("max\n"), None);
        // The old hierarchy's "no limit".
        assert_eq!(parse_limit("9223372036854771712"), None);
    }

    #[test]
    fn the_machines_memory_is_read_from_meminfo() {
        let text = "MemTotal:         975424 kB\nMemFree:           86000 kB\n";
        assert_eq!(meminfo_total(text), Some(975_424 * 1024));
        assert_eq!(meminfo_total("nothing"), None);
    }

    #[test]
    fn a_limit_of_the_group_wins_over_the_machine_and_a_share_of_the_machine_comes_after() {
        let gib = 1024 * 1024 * 1024;
        let o = objective_from(Some(gib), Some(8 * gib)).unwrap();
        assert_eq!(o.source, Source::ControlGroup);
        assert_eq!(o.bytes, gib - gib / 100 * 12);
        // A small limit keeps a fixed margin.
        let small = objective_from(Some(380 * 1024 * 1024), None).unwrap();
        assert_eq!(small.bytes, (380 - 64) * 1024 * 1024);
        // A limit above the machine is none.
        let o = objective_from(Some(16 * gib), Some(8 * gib)).unwrap();
        assert_eq!(o.source, Source::Machine);
        assert_eq!(o.bytes, 8 * gib / 100 * 50);
        assert_eq!(objective_from(None, None), None);
    }

    #[test]
    fn the_stat_of_a_group_is_read_by_name() {
        let text = "anon 79851520\nfile 101027840\nkernel 2158592\nkernel_stack 786432\n";
        assert_eq!(stat_value(text, "anon"), Some(79_851_520));
        assert_eq!(stat_value(text, "kernel"), Some(2_158_592));
        assert_eq!(stat_value(text, "sock"), None);
    }

    #[test]
    fn jobs_that_fit_run_together_the_others_wait_and_a_big_one_runs_alone() {
        use std::{sync::Arc, time::Duration};
        let pool = Arc::new(Pool::new(100));
        let a = pool.acquire(60);
        let b = pool.acquire(40);
        assert_eq!(pool.in_use(), 100);
        let waiting = {
            let pool = pool.clone();
            std::thread::spawn(move || {
                let _c = pool.acquire(50);
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!waiting.is_finished(), "no room: it has to wait");
        drop(a);
        waiting.join().unwrap();
        drop(b);
        assert_eq!(pool.in_use(), 0);

        let big = pool.acquire(1000);
        assert_eq!(pool.in_use(), 1000);
        let other = {
            let pool = pool.clone();
            std::thread::spawn(move || {
                let _small = pool.acquire(1);
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !other.is_finished(),
            "nothing runs next to a job over the pool"
        );
        drop(big);
        other.join().unwrap();
    }

    #[test]
    fn a_share_stays_between_its_bounds() {
        let mb = 1024 * 1024;
        assert_eq!(scaled(400 * mb, 25, 32 * mb, 512 * mb), 100 * mb);
        assert_eq!(scaled(40 * mb, 25, 32 * mb, 512 * mb), 32 * mb);
        assert_eq!(scaled(4000 * mb, 25, 32 * mb, 512 * mb), 512 * mb);
    }
}

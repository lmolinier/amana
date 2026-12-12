//! The state of the background work of a daemon (thumbnails, indexes), and the means to pause it.
//!
//! The work itself is done by hooks, on threads of their own; they report here what they are doing
//! and ask whether they may go on. A pause is a decision of the person running the daemon, and
//! lasts until it is lifted or the daemon restarts: a paused job stops at the end of the batch it
//! is making (what is made is written) and the rest is picked up again by a rescan.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{LazyLock, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::Node;

pub use amana_remote::{JobInfo, JobState, JobsView};

#[derive(Default)]
struct Registry {
    paused_all: bool,
    paused: BTreeSet<String>,
    jobs: BTreeMap<(String, String, String), JobInfo>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn account(node: &Node) -> String {
    node.identity_id_string().chars().take(8).collect()
}

fn update(node: &Node, kind: &str, space: &str, f: impl FnOnce(&mut JobInfo)) {
    let account = account(node);
    let mut registry = registry();
    let job = registry
        .jobs
        .entry((account.clone(), kind.to_string(), space.to_string()))
        .or_insert_with(|| JobInfo {
            account,
            kind: kind.to_string(),
            space: space.to_string(),
            state: JobState::Idle,
            done: 0,
            failed: 0,
            total: 0,
            error: None,
            started: 0,
            finished: 0,
        });
    f(job);
}

/// Whether work of this kind is paused.
pub fn paused(kind: &str) -> bool {
    let registry = registry();
    registry.paused_all || registry.paused.contains(kind)
}

/// A pass begins with `total` things to do.
pub fn start(node: &Node, kind: &str, space: &str, total: usize) {
    update(node, kind, space, |j| {
        j.state = JobState::Running;
        j.done = 0;
        j.failed = 0;
        j.total = total as u64;
        j.error = None;
        j.started = now();
    });
}

/// A batch is over: `done` made, `failed` that could not be.
pub fn advance(node: &Node, kind: &str, space: &str, done: usize, failed: usize) {
    update(node, kind, space, |j| {
        j.done += done as u64;
        j.failed += failed as u64;
    });
}

/// The pass ends: `Idle`, or `Failed` with the reason.
pub fn finish(node: &Node, kind: &str, space: &str, error: Option<String>) {
    update(node, kind, space, |j| {
        j.state = if error.is_some() {
            JobState::Failed
        } else {
            JobState::Idle
        };
        // A pass that ends well keeps what [`note`] said about the things it could not do.
        if error.is_some() {
            j.error = error;
        }
        j.finished = now();
    });
}

/// What went wrong for the things a pass could not do (the most frequent reasons, with an
/// example), to be shown next to their count.
pub fn note(node: &Node, kind: &str, space: &str, text: String) {
    update(node, kind, space, |j| j.error = Some(text));
}

/// The pass stops because of a pause, with work left.
pub fn stopped(node: &Node, kind: &str, space: &str) {
    update(node, kind, space, |j| {
        j.state = JobState::Paused;
        j.finished = now();
    });
}

/// Nothing to do for a kind in this space.
pub fn idle(node: &Node, kind: &str, space: &str) {
    update(node, kind, space, |j| {
        if j.state != JobState::Idle {
            j.state = JobState::Idle;
            j.finished = now();
        }
    });
}

impl Node {
    /// What the background work is doing, for every account of this daemon.
    pub fn jobs_status(&self) -> JobsView {
        self.jobs_view(true)
    }

    /// Like [`Node::jobs_status`]; with `all` false, only the jobs of this node's account.
    pub fn jobs_view(&self, all: bool) -> JobsView {
        let mine = account(self);
        let registry = registry();
        JobsView {
            paused_all: registry.paused_all,
            paused: registry.paused.iter().cloned().collect(),
            jobs: registry
                .jobs
                .values()
                .filter(|j| all || j.account == mine)
                .cloned()
                .collect(),
        }
    }

    /// Pauses one kind of work, or all of it.
    pub fn jobs_pause(&self, kind: Option<&str>) -> JobsView {
        {
            let mut registry = registry();
            match kind {
                Some(kind) => {
                    registry.paused.insert(kind.to_string());
                }
                None => registry.paused_all = true,
            }
        }
        self.jobs_status()
    }

    /// Lifts a pause and has the hooks look for what was left.
    pub fn jobs_resume(&self, kind: Option<&str>) -> JobsView {
        {
            let mut registry = registry();
            match kind {
                Some(kind) => {
                    registry.paused.remove(kind);
                }
                None => {
                    registry.paused_all = false;
                    registry.paused.clear();
                }
            }
        }
        let _ = self.rescan();
        self.jobs_status()
    }
}

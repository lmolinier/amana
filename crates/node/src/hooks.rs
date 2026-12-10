//! Hooks: code that reacts to changes in the files of a node.
//!
//! The node reports each change (a file added, removed, moved, or versions arriving from another
//! device) on a queue; a thread of its own hands the events to the registered [`Hook`]s, in order,
//! a burst at a time and never on the path of the write that caused them. A hook therefore never
//! slows a write down, and a hook that fails (or panics) does not affect the node or the other
//! hooks.
//!
//! Delivery is *at least once* and a hook must be idempotent: after a restart, and every time
//! versions arrive from elsewhere, it is told [`FileEvent::Changed`] and checks everything it
//! looks after. Events are triggers, not a log.

use amana_shared_kernel::LockExt;
use std::{
    panic::{self, AssertUnwindSafe},
    sync::{mpsc, Arc, Weak},
    time::Duration,
};

use crate::Node;

/// How long the queue must stay quiet before a burst of events is delivered.
const QUIET: Duration = Duration::from_millis(400);
/// The longest a burst is held back, however busy the queue.
const MAX_WAIT: Duration = Duration::from_secs(5);

/// A change in the files of a node.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FileEvent {
    Added {
        space: String,
        path: String,
    },
    Removed {
        space: String,
        path: String,
    },
    Moved {
        space: String,
        from: String,
        to: String,
    },
    /// Something changed without the detail (versions came from another device, the node just
    /// started): look at everything.
    Changed,
}

/// Code that reacts to [`FileEvent`]s.
pub trait Hook: Send + Sync {
    /// A short name, for the logs.
    fn name(&self) -> &'static str;

    /// Handles a burst of events (duplicates removed, in order of arrival). Runs on the hooks'
    /// thread, with the node unlocked: it may read and write files through `node`, and keep a
    /// handle on it (weakly: the node must be able to end) to work on a thread of its own, if
    /// what it does is slow. Writes made
    /// here produce events too, which the hook must recognise and ignore.
    fn handle(&self, node: &Arc<Node>, events: &[FileEvent]);

    /// Where the work this hook does stands, for the pages that show it. Nothing by default.
    fn index_status(&self, _node: &Node) -> Vec<amana_remote::IndexStat> {
        Vec::new()
    }

    /// Forgets what the hook made of a kind (`places`…) in the node's spaces, so that it is made
    /// again; the caller asks for a rescan. Nothing by default.
    fn rebuild(&self, _node: &Node, _kind: &str) {}
}

impl Node {
    /// Reports a change to the hooks (a no-op when none is registered).
    pub(crate) fn emit(&self, event: FileEvent) {
        if let Some(tx) = self.hooks_tx.locked().as_ref() {
            let _ = tx.send(event);
        }
    }

    /// Registers the hooks and starts the thread that runs them. The first thing they are told is
    /// [`FileEvent::Changed`]. Calling it again replaces the previous registration.
    pub fn start_hooks(self: &Arc<Self>, hooks: Vec<Arc<dyn Hook>>) -> std::io::Result<()> {
        let (tx, rx) = mpsc::channel::<FileEvent>();
        let _ = tx.send(FileEvent::Changed);
        *self.hooks_tx.locked() = Some(tx);
        *self.hooks.locked() = hooks.clone();
        let weak: Weak<Node> = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("amana-hooks".into())
            .spawn(move || run(weak, rx, hooks))
            .map(|_| ())
    }

    /// Asks the hooks to look at everything again, on this node and on the accounts' nodes: the
    /// thumbnails that are missing are made, the plugins are told [`FileEvent::Changed`]. What is
    /// already in order costs a listing. Fails when no hook is running.
    pub fn rescan(&self) -> Result<(), crate::NodeError> {
        let mut asked = self
            .hooks_tx
            .locked()
            .as_ref()
            .map(|tx| tx.send(FileEvent::Changed).is_ok());
        if let Some(accounts) = self.accounts() {
            for (_, node) in accounts.open_nodes() {
                if node
                    .hooks_tx
                    .locked()
                    .as_ref()
                    .is_some_and(|tx| tx.send(FileEvent::Changed).is_ok())
                {
                    asked = Some(true);
                }
            }
        }
        match asked {
            Some(true) => Ok(()),
            _ => Err(crate::NodeError::Invalid(
                "no hook is running on this daemon (thumbnails are off and no plugin is declared)"
                    .into(),
            )),
        }
    }

    /// The nodes of this account and, with `all`, of every account of the daemon, once each.
    fn account_nodes(&self, all: bool) -> Vec<Arc<Node>> {
        let mut out: Vec<Arc<Node>> = Vec::new();
        if all {
            if let Some(accounts) = self.accounts() {
                out = accounts.open_nodes().into_iter().map(|(_, n)| n).collect();
            }
        }
        out
    }

    /// Where each index stands, for this account, or with `all` for every account of the daemon.
    pub fn index_status(&self, all: bool) -> Vec<amana_remote::IndexStat> {
        let mut out = self.own_index_status();
        let mine = self.identity_id_string();
        for node in self.account_nodes(all) {
            if node.identity_id_string() != mine {
                out.extend(node.own_index_status());
            }
        }
        out
    }

    fn own_index_status(&self) -> Vec<amana_remote::IndexStat> {
        let hooks = self.hooks.locked().clone();
        hooks.iter().flat_map(|h| h.index_status(self)).collect()
    }

    /// Makes a kind of index again from nothing, in every account's spaces, and looks for work.
    pub fn index_rebuild(&self, kind: &str) -> Result<(), crate::NodeError> {
        let mine = self.identity_id_string();
        let mut nodes = self.account_nodes(true);
        nodes.retain(|n| n.identity_id_string() != mine);
        for hook in self.hooks.locked().clone() {
            hook.rebuild(self, kind);
        }
        for node in nodes {
            for hook in node.hooks.locked().clone() {
                hook.rebuild(&node, kind);
            }
        }
        self.rescan()
    }

    /// Stops delivering events (the thread ends once its queue is empty).
    pub fn stop_hooks(&self) {
        self.hooks_tx.locked().take();
    }
}

/// Past this many events waiting for one batch, the detail is dropped: the batch becomes a single
/// [`FileEvent::Changed`] ("look at everything"), which covers them all. A bulk import on a slow
/// disk would otherwise queue one event per file while the hooks work on the first ones.
const MAX_BATCH: usize = 10_000;

/// The events of one burst, from the `first` to a quiet moment, without duplicates.
fn gather(first: FileEvent, rx: &mpsc::Receiver<FileEvent>) -> Vec<FileEvent> {
    let mut batch = vec![first];
    let started = std::time::Instant::now();
    while started.elapsed() < MAX_WAIT {
        match rx.recv_timeout(QUIET) {
            Ok(event) => batch.push(event),
            Err(_) => break,
        }
        if batch.len() >= MAX_BATCH {
            batch.clear();
            batch.push(FileEvent::Changed);
            while rx.try_recv().is_ok() {}
        }
    }
    let mut seen = std::collections::HashSet::new();
    batch.retain(|e| seen.insert(e.clone()));
    batch
}

fn run(node: Weak<Node>, rx: mpsc::Receiver<FileEvent>, hooks: Vec<Arc<dyn Hook>>) {
    while let Ok(first) = rx.recv() {
        let batch = gather(first, &rx);
        let Some(node) = node.upgrade() else { return };
        for hook in &hooks {
            let result = panic::catch_unwind(AssertUnwindSafe(|| hook.handle(&node, &batch)));
            if result.is_err() {
                tracing::warn!("hook {} failed", hook.name());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_huge_burst_becomes_one_look_at_everything() {
        let (tx, rx) = mpsc::channel();
        for i in 0..(3 * MAX_BATCH) {
            tx.send(FileEvent::Added {
                space: "s".into(),
                path: format!("p{i}"),
            })
            .unwrap();
        }
        let first = rx.recv().unwrap();
        let batch = gather(first, &rx);
        assert!(batch.len() < MAX_BATCH, "{}", batch.len());
        assert!(batch.contains(&FileEvent::Changed));
    }

    #[test]
    fn a_small_burst_keeps_its_events_without_duplicates() {
        let (tx, rx) = mpsc::channel();
        let added = |p: &str| FileEvent::Added {
            space: "s".into(),
            path: p.into(),
        };
        for p in ["a", "b", "a"] {
            tx.send(added(p)).unwrap();
        }
        let first = rx.recv().unwrap();
        assert_eq!(gather(first, &rx), vec![added("a"), added("b")]);
    }
}

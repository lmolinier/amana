//! What the daemon keeps in memory, by cache: the answer to "why is it so big".

use amana_shared_kernel::LockExt;
use serde::{Deserialize, Serialize};

use crate::{sheets, Node};

/// One thing the node keeps in memory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryItem {
    pub what: String,
    /// How many entries it holds.
    pub count: u64,
    /// What they take, at least (the room allocated for the entries, not the overhead of the
    /// tables).
    pub bytes: u64,
}

/// What the process takes, and what the caches account for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryReport {
    /// The resident memory of the process that the system reports, when it can be read.
    pub resident: Option<u64>,
    pub items: Vec<MemoryItem>,
}

/// The resident memory of this process, in bytes (Linux: the anonymous part, which is what a
/// memory limit of a service counts besides the files).
fn resident() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb = status
        .lines()
        .find_map(|l| l.strip_prefix("RssAnon:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    Some(kb * 1024)
}

impl Node {
    /// The size of what the node keeps in memory, cache by cache.
    pub fn memory(&self) -> MemoryReport {
        let mut items = Vec::new();
        let mut add = |what: String, count: usize, bytes: usize| {
            items.push(MemoryItem {
                what,
                count: count as u64,
                bytes: bytes as u64,
            });
        };

        // What the process aims at, what it holds, and what the big jobs have reserved.
        if let Some(objective) = amana_shared_kernel::memory::objective() {
            add(
                format!("memory objective ({})", objective.source.describe()),
                0,
                objective.bytes as usize,
            );
        }
        if let Some(held) = amana_shared_kernel::memory::measured() {
            add(
                "held now (process and its programs)".into(),
                0,
                held as usize,
            );
        }
        let (reserved, pool) = amana_shared_kernel::memory::reserved();
        add(
            format!("reserved by big jobs (of {} MB)", pool >> 20),
            0,
            reserved as usize,
        );

        let indexes: Vec<_> = self
            .reachable
            .locked()
            .iter()
            .map(|(s, i)| (*s, i.clone()))
            .collect();
        for (space, index) in indexes {
            let name = format!("reachable chunks {}", &space.to_string()[..8]);
            // Being read for a long time (the versions of a large space, from a slow disk): the
            // report does not wait for it.
            match index.try_lock() {
                Ok(index) => {
                    let (chunks, bytes) = index.memory();
                    add(name, chunks, bytes);
                }
                Err(_) => add(format!("{name} (being built)"), 0, 0),
            }
        }
        for (space, versions) in self.heads.cached() {
            let name = format!("versions read {}", &space.to_string()[..8]);
            match versions {
                Some(n) => add(name, n, n * std::mem::size_of::<amana_library::Head>()),
                None => add(format!("{name} (being read)"), 0, 0),
            }
        }
        let packed = self.local_chunks.packed_entries();
        add(
            "chunks of the packs (table)".into(),
            packed,
            packed * (std::mem::size_of::<amana_storage::ChunkId>() + 24),
        );
        let (indexes, opened, bytes) = sheets::memory();
        add("sheet indexes (spaces)".into(), indexes, 0);
        add("sheets opened".into(), opened, bytes);
        add(
            "hosts checked (replication)".into(),
            self.replicated.locked().len(),
            0,
        );
        MemoryReport {
            resident: resident(),
            items,
        }
    }
}

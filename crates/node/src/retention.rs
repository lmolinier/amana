//! Retention: how many versions to keep, and how much read cache.
//!
//! Each write creates a version (a signed `Head`, chained to the previous one). `Head`s are
//! tiny and **always** stay: the history, its signature chain and its dates are
//! never lost. What retention allows forgetting is the **data** (the
//! chunks) that only serve old versions.
//!
//! By default everything is kept. A version is kept if it is the latest, **or** among the
//! last `keep_versions`, **or** more recent than `keep_days` days (the union: we only lose what
//! is both old and beyond the wanted count).

use amana_library::{Head, HeadStore, LibraryError, Space};
use amana_shared_kernel::LockExt;
use amana_shared_kernel::Timestamp;
use amana_storage::ChunkId;
use serde::{Deserialize, Serialize};

use crate::{config_file, Node, NodeError};

pub(crate) const RETENTION_FILE: &str = "retention.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicy {
    /// Keep at least the last N versions of each space we own.
    #[serde(default)]
    pub keep_versions: Option<u32>,
    /// Keep versions more recent than N days.
    #[serde(default)]
    pub keep_days: Option<u32>,
    /// Maximum size of the read cache (chunks of other members' spaces), in bytes.
    #[serde(default)]
    pub cache_max_bytes: Option<u64>,
}

impl RetentionPolicy {
    pub fn validate(&self) -> Result<(), NodeError> {
        if self.keep_versions == Some(0) || self.keep_days == Some(0) {
            return Err(NodeError::Invalid(
                "keeping 0 versions or 0 days makes no sense (the latest version is always \
                  kept)"
                    .into(),
            ));
        }
        if self.cache_max_bytes == Some(0) {
            return Err(NodeError::Invalid(
                "a zero-size cache makes no sense: remove the limit".into(),
            ));
        }
        Ok(())
    }

    /// Is the history pruned?
    pub fn prunes_history(&self) -> bool {
        self.keep_versions.is_some() || self.keep_days.is_some()
    }

    /// Anything to do during an automatic garbage collection?
    pub fn is_active(&self) -> bool {
        self.prunes_history() || self.cache_max_bytes.is_some()
    }

    /// Versions kept among `history` (ascending order), the latest always.
    pub fn retained(&self, history: &[Head], now: Timestamp) -> Vec<Head> {
        if !self.prunes_history() {
            return history.to_vec();
        }
        let n = history.len();
        history
            .iter()
            .enumerate()
            .filter(|(i, head)| {
                *i + 1 == n
                    || self.keep_versions.is_some_and(|k| i + k as usize >= n)
                    || self.keep_days.is_some_and(|d| {
                        head.body.timestamp.as_secs() + d as u64 * 86_400 >= now.as_secs()
                    })
            })
            .map(|(_, head)| head.clone())
            .collect()
    }
}

/// A setting to change: leave it, set it or remove it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum Change<T> {
    #[default]
    Keep,
    Set(T),
    Clear,
}

impl<T: Copy> Change<T> {
    pub(crate) fn apply(self, target: &mut Option<T>) {
        match self {
            Change::Keep => {}
            Change::Set(v) => *target = Some(v),
            Change::Clear => *target = None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceRetention {
    pub space: String,
    pub versions: usize,
    pub retained: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionInfo {
    pub policy: RetentionPolicy,
    /// For each of your spaces: existing versions and versions whose data is kept.
    pub spaces: Vec<SpaceRetention>,
}

impl Node {
    pub(crate) fn load_retention(dir: &std::path::Path) -> Result<RetentionPolicy, NodeError> {
        let policy: RetentionPolicy = config_file::load(dir, RETENTION_FILE)?;
        policy.validate()?;
        Ok(policy)
    }

    pub fn retention_info(&self) -> Result<RetentionInfo, NodeError> {
        let policy = self.retention.locked().clone();
        let me = self.identity.id();
        let owned: Vec<(String, Space)> = self
            .state()
            .spaces
            .iter()
            .filter(|(_, s)| s.is_owned_by(&me))
            .map(|(name, s)| (name.clone(), s.clone()))
            .collect();
        let now = self.clock.now();
        let mut spaces = Vec::new();
        for (name, space) in owned {
            let history = self
                .heads
                .history(&space.id())
                .map_err(|e| NodeError::Corrupted(e.to_string()))?;
            spaces.push(SpaceRetention {
                space: name,
                versions: history.len(),
                retained: policy.retained(&history, now).len(),
            });
        }
        Ok(RetentionInfo { policy, spaces })
    }

    pub fn retention_set(&self, policy: RetentionPolicy) -> Result<RetentionInfo, NodeError> {
        self.update_retention(|current| {
            *current = policy;
            Ok(())
        })
    }

    /// Modifies the policy under the lock (see `update_policy` for rates).
    fn update_retention(
        &self,
        change: impl FnOnce(&mut RetentionPolicy) -> Result<(), NodeError>,
    ) -> Result<RetentionInfo, NodeError> {
        {
            let mut guard = self.retention.locked();
            let mut next = guard.clone();
            change(&mut next)?;
            next.validate()?;
            config_file::save(self.dir(), RETENTION_FILE, &next)?;
            *guard = next;
        }
        self.retention_info()
    }

    /// Changes the given settings; `Change::Keep` leaves the setting as is, `Change::Clear`
    /// removes it.
    pub fn retention_update(
        &self,
        versions: Change<u32>,
        days: Change<u32>,
        cache_max_bytes: Change<u64>,
    ) -> Result<RetentionInfo, NodeError> {
        if matches!(
            (&versions, &days, &cache_max_bytes),
            (Change::Keep, Change::Keep, Change::Keep)
        ) {
            return Err(NodeError::Invalid(
                "specify at least one setting (versions, days or cache size)".into(),
            ));
        }
        self.update_retention(|p| {
            versions.apply(&mut p.keep_versions);
            days.apply(&mut p.keep_days);
            cache_max_bytes.apply(&mut p.cache_max_bytes);
            Ok(())
        })
    }

    pub(crate) fn retention_policy(&self) -> RetentionPolicy {
        self.retention.locked().clone()
    }

    /// The versions of one of **our** spaces that retention keeps. Without configured retention:
    /// all of them.
    pub(crate) fn retained_heads(&self, space: &Space) -> Result<Vec<Head>, LibraryError> {
        let history = self.heads.history(&space.id())?;
        Ok(self.retention_policy().retained(&history, self.clock.now()))
    }

    /// Chunks of one of **our** spaces that retention keeps (and therefore to replicate, audit,
    /// verify).
    ///
    /// Remembered from one call to the next: a space written all day (thumbnails, indexes) is
    /// asked about after each write, and must not have its whole history read again each time.
    pub(crate) fn retained_chunks(&self, space: &Space) -> Result<Vec<ChunkId>, LibraryError> {
        self.retained_chunks_in(&self.library, space)
    }

    /// The same, reading what is not yet known through `library` (for example one that never
    /// goes to the network). The index is shared: what it knows does not depend on who read it.
    pub(crate) fn retained_chunks_in(
        &self,
        library: &amana_library::Library,
        space: &Space,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        Ok(self.retained_snapshot(library, space, None)?.chunks)
    }

    /// Takes out of `doomed` the chunks retention keeps of this space, through the index that is
    /// remembered between calls: up to date, it costs the versions written since, not the history.
    pub(crate) fn spare_retained(
        &self,
        library: &amana_library::Library,
        space: &Space,
        doomed: &mut std::collections::HashSet<ChunkId>,
    ) -> Result<(), LibraryError> {
        let kept = self.retained_heads(space)?;
        let index = self
            .reachable
            .locked()
            .entry(space.id())
            .or_default()
            .clone();
        let mut index = index.locked();
        library.extend_reachable(space, &kept, &mut index)?;
        index.spare(doomed);
        Ok(())
    }

    /// The chunks retention keeps, or only those found since `after` when it is still valid (the
    /// same index, not started again since): what a host that was checked at that point is
    /// missing can only be among them.
    pub(crate) fn retained_snapshot(
        &self,
        library: &amana_library::Library,
        space: &Space,
        after: Option<Checkpoint>,
    ) -> Result<Snapshot, LibraryError> {
        let kept = self.retained_heads(space)?;
        // Nothing is held yet: over its memory objective, the node lets what is more urgent have
        // the room before it grows the set of chunks of a space.
        amana_shared_kernel::memory::wait_for_room();
        // One lock per space, not one for all of them: a slow read of one space's folders must
        // not hold up the others.
        let index = self
            .reachable
            .locked()
            .entry(space.id())
            .or_default()
            .clone();
        let mut index = index.locked();
        library.extend_reachable(space, &kept, &mut index)?;
        let checkpoint = Checkpoint {
            epoch: index.epoch(),
            len: index.len(),
        };
        let (chunks, complete) = match after {
            Some(from) if from.epoch == checkpoint.epoch && from.len <= checkpoint.len => {
                (index.chunks_from(from.len), false)
            }
            _ => (index.chunks(), true),
        };
        Ok(Snapshot {
            chunks,
            complete,
            checkpoint,
        })
    }
}

/// A point in what retention keeps of a space: how many chunks were known, in which index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Checkpoint {
    pub(crate) epoch: u64,
    pub(crate) len: usize,
}

/// The chunks retention keeps of a space: all of them, or those since a checkpoint.
pub(crate) struct Snapshot {
    pub(crate) chunks: Vec<ChunkId>,
    /// Whether `chunks` is everything (and not only what came after the checkpoint asked for).
    pub(crate) complete: bool,
    pub(crate) checkpoint: Checkpoint,
}

#[cfg(test)]
mod tests {
    use super::*;
    use amana_identity::MemberSeed;
    use amana_library::HeadBody;

    fn heads(days_ago: &[u64], now: u64) -> Vec<Head> {
        let me = MemberSeed::generate().identity();
        let space = amana_library::Space::create(&me).id();
        days_ago
            .iter()
            .enumerate()
            .map(|(i, d)| {
                Head::sign(
                    &me,
                    HeadBody {
                        space,
                        epoch: amana_library::Epoch::FIRST,
                        seq: i as u64,
                        prev: None,
                        root: ChunkId::of(&[i as u8]),
                        author: me.id(),
                        timestamp: Timestamp::from_secs(now - d * 86_400),
                    },
                )
                .unwrap()
            })
            .collect()
    }

    fn seqs(h: &[Head]) -> Vec<u64> {
        h.iter().map(|h| h.body.seq).collect()
    }

    #[test]
    fn default_keeps_everything() {
        let now = 1_000_000_000;
        let h = heads(&[300, 200, 100, 0], now);
        assert_eq!(
            seqs(&RetentionPolicy::default().retained(&h, Timestamp::from_secs(now))),
            vec![0, 1, 2, 3]
        );
    }

    #[test]
    fn count_and_age_combine_as_a_union_and_the_tip_is_always_kept() {
        let now = 1_000_000_000;
        let h = heads(&[300, 200, 100, 40, 10, 1], now);
        let at = Timestamp::from_secs(now);
        let versions = |k| RetentionPolicy {
            keep_versions: Some(k),
            ..Default::default()
        };
        let days = |d| RetentionPolicy {
            keep_days: Some(d),
            ..Default::default()
        };
        assert_eq!(seqs(&versions(2).retained(&h, at)), vec![4, 5]);
        assert_eq!(seqs(&versions(1).retained(&h, at)), vec![5]);
        assert_eq!(
            seqs(&versions(100).retained(&h, at)),
            vec![0, 1, 2, 3, 4, 5]
        );
        assert_eq!(seqs(&days(50).retained(&h, at)), vec![3, 4, 5]);
        // Union: the last 2 OR less than 50 days.
        let both = RetentionPolicy {
            keep_versions: Some(2),
            keep_days: Some(50),
            ..Default::default()
        };
        assert_eq!(seqs(&both.retained(&h, at)), vec![3, 4, 5]);
        // Even if everything is very old, the latest version stays.
        let old = heads(&[900, 800], now);
        assert_eq!(seqs(&days(1).retained(&old, at)), vec![1]);
        assert!(versions(3).retained(&[], at).is_empty());
    }

    #[test]
    fn validation() {
        assert!(RetentionPolicy::default().validate().is_ok());
        for bad in [
            RetentionPolicy {
                keep_versions: Some(0),
                ..Default::default()
            },
            RetentionPolicy {
                keep_days: Some(0),
                ..Default::default()
            },
            RetentionPolicy {
                cache_max_bytes: Some(0),
                ..Default::default()
            },
        ] {
            assert!(bad.validate().is_err());
        }
        assert!(!RetentionPolicy {
            cache_max_bytes: Some(5),
            ..Default::default()
        }
        .prunes_history());
        assert!(RetentionPolicy {
            cache_max_bytes: Some(5),
            ..Default::default()
        }
        .is_active());
        assert!(!RetentionPolicy::default().is_active());
    }
}

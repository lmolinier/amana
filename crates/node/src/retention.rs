//! Rétention: combien de versions garder, et combien de cache de lecture.
//!
//! Chaque écriture crée une version (un `Head` signé, chaîné au précédent). Les `Head` sont
//! minuscules et restent **toujours**: l'historique, sa chaîne de signatures et ses dates ne
//! disparaissent jamais. Ce que la rétention permet d'oublier, ce sont les **données** (les
//! chunks) qui ne servent qu'à d'anciennes versions.
//!
//! Par défaut tout est conservé. Une version est gardée si elle est la dernière, **ou** parmi les
//! `keep_versions` dernières, **ou** plus récente que `keep_days` jours (l'union: on ne perd que ce
//! qui est à la fois ancien et au-delà du nombre voulu).

use amana_library::{Head, HeadStore, LibraryError, Space};
use amana_shared_kernel::Timestamp;
use amana_storage::ChunkId;
use serde::{Deserialize, Serialize};

use crate::{config_file, Node, NodeError};

pub(crate) const RETENTION_FILE: &str = "retention.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicy {
    /// Garder au moins les N dernières versions de chaque espace dont on est propriétaire.
    #[serde(default)]
    pub keep_versions: Option<u32>,
    /// Garder les versions plus récentes que N jours.
    #[serde(default)]
    pub keep_days: Option<u32>,
    /// Taille maximale du cache de lecture (chunks d'espaces d'autres membres), en octets.
    #[serde(default)]
    pub cache_max_bytes: Option<u64>,
}

impl RetentionPolicy {
    pub fn validate(&self) -> Result<(), NodeError> {
        if self.keep_versions == Some(0) || self.keep_days == Some(0) {
            return Err(NodeError::Invalid(
                "garder 0 version ou 0 jour n'a pas de sens (la dernière version est toujours \
                 conservée)"
                    .into(),
            ));
        }
        if self.cache_max_bytes == Some(0) {
            return Err(NodeError::Invalid(
                "un cache de taille nulle n'a pas de sens: retirez la limite".into(),
            ));
        }
        Ok(())
    }

    /// L'historique est-il élagué ?
    pub fn prunes_history(&self) -> bool {
        self.keep_versions.is_some() || self.keep_days.is_some()
    }

    /// Quelque chose à faire pendant un nettoyage automatique ?
    pub fn is_active(&self) -> bool {
        self.prunes_history() || self.cache_max_bytes.is_some()
    }

    /// Versions conservées parmi `history` (ordre croissant), la dernière toujours.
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

/// Un réglage à modifier: le laisser, le fixer ou le retirer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum Change<T> {
    #[default]
    Keep,
    Set(T),
    Clear,
}

impl<T: Copy> Change<T> {
    fn apply(self, target: &mut Option<T>) {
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
    /// Pour chacun de vos espaces: versions existantes et versions dont les données sont gardées.
    pub spaces: Vec<SpaceRetention>,
}

impl Node {
    pub(crate) fn load_retention(dir: &std::path::Path) -> Result<RetentionPolicy, NodeError> {
        let policy: RetentionPolicy = config_file::load(dir, RETENTION_FILE)?;
        policy.validate()?;
        Ok(policy)
    }

    pub fn retention_info(&self) -> Result<RetentionInfo, NodeError> {
        let policy = self
            .retention
            .lock()
            .expect("verrou de la rétention")
            .clone();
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

    /// Modifie la politique sous le verrou (voir `update_policy` pour les débits).
    fn update_retention(
        &self,
        change: impl FnOnce(&mut RetentionPolicy) -> Result<(), NodeError>,
    ) -> Result<RetentionInfo, NodeError> {
        {
            let mut guard = self.retention.lock().expect("verrou de la rétention");
            let mut next = guard.clone();
            change(&mut next)?;
            next.validate()?;
            config_file::save(self.dir(), RETENTION_FILE, &next)?;
            *guard = next;
        }
        self.retention_info()
    }

    /// Change les réglages indiqués; `Change::Keep` laisse le réglage tel quel, `Change::Clear` le
    /// retire.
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
                "indiquez au moins un réglage (versions, jours ou taille du cache)".into(),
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
        self.retention
            .lock()
            .expect("verrou de la rétention")
            .clone()
    }

    /// Chunks d'un de **nos** espaces que la rétention conserve (et donc à répliquer, auditer,
    /// vérifier). Sans rétention configurée: toutes les versions.
    pub(crate) fn retained_chunks(
        &self,
        library: &amana_library::Library,
        space: &Space,
        lenient: bool,
    ) -> Result<Vec<ChunkId>, LibraryError> {
        let history = self.heads.history(&space.id())?;
        let kept = self.retention_policy().retained(&history, self.clock.now());
        library.reachable_chunks_of(space, &kept, lenient)
    }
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
        // Union: les 2 dernières OU moins de 50 jours.
        let both = RetentionPolicy {
            keep_versions: Some(2),
            keep_days: Some(50),
            ..Default::default()
        };
        assert_eq!(seqs(&both.retained(&h, at)), vec![3, 4, 5]);
        // Même si tout est très ancien, la dernière version reste.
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

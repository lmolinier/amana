//! Failed attempts at guessing a secret over the network, remembered per key (a client key, an
//! account) so that a guesser is slowed down without locking out everybody else.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use amana_shared_kernel::LockExt;

use crate::NodeError;

/// Failed attempts tolerated per key within the window.
const MAX_ATTEMPTS: usize = 8;
/// Most keys whose failed attempts are remembered at once.
const MAX_TRACKED_KEYS: usize = 10_000;
const WINDOW: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(crate) struct Attempts {
    table: Mutex<HashMap<String, Vec<Instant>>>,
}

impl Attempts {
    /// Refuses when `key` failed too often recently.
    pub(crate) fn check(&self, key: &str) -> Result<(), NodeError> {
        let mut table = self.table.locked();
        let Some(list) = table.get_mut(key) else {
            return Ok(());
        };
        list.retain(|at| at.elapsed() < WINDOW);
        let blocked = list.len() >= MAX_ATTEMPTS;
        if list.is_empty() {
            table.remove(key);
        }
        if blocked {
            return Err(NodeError::Invalid(
                "too many failed attempts: wait a few minutes".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn record(&self, key: &str) {
        let mut table = self.table.locked();
        // The keys are partly chosen by whoever sends the requests: the table has a ceiling.
        if table.len() >= MAX_TRACKED_KEYS && !table.contains_key(key) {
            table.retain(|_, list| list.iter().any(|at| at.elapsed() < WINDOW));
            if table.len() >= MAX_TRACKED_KEYS {
                if let Some(oldest) = table
                    .iter()
                    .min_by_key(|(_, list)| list.last().copied())
                    .map(|(k, _)| k.clone())
                {
                    table.remove(&oldest);
                }
            }
        }
        table
            .entry(key.to_string())
            .or_default()
            .push(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_blocked_after_too_many_failures_and_others_are_not() {
        let attempts = Attempts::default();
        for _ in 0..MAX_ATTEMPTS {
            attempts.check("a").unwrap();
            attempts.record("a");
        }
        assert!(attempts.check("a").is_err());
        assert!(attempts.check("b").is_ok());
    }

    #[test]
    fn old_failures_are_forgotten() {
        let attempts = Attempts::default();
        let old = Instant::now() - WINDOW - Duration::from_secs(1);
        attempts
            .table
            .locked()
            .insert("a".into(), vec![old; MAX_ATTEMPTS]);
        attempts.check("a").unwrap();
        assert!(
            attempts.table.locked().get("a").is_none(),
            "emptied entries go"
        );
    }

    #[test]
    fn the_table_has_a_ceiling_and_drops_the_oldest_key() {
        let attempts = Attempts::default();
        for i in 0..MAX_TRACKED_KEYS {
            attempts.record(&format!("key-{i}"));
        }
        assert_eq!(attempts.table.locked().len(), MAX_TRACKED_KEYS);
        attempts.record("one-more");
        let table = attempts.table.locked();
        assert_eq!(table.len(), MAX_TRACKED_KEYS);
        assert!(table.contains_key("one-more"));
    }
}

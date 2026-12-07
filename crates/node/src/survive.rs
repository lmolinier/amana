//! Rounds of the background threads that survive a panic.
//!
//! The node's long-lived threads (synchronization, maintenance, limits, route publication, usage
//! samples) each loop on a round of work. A panic in one round used to end the thread, silently:
//! the daemon went on, healthy to the service manager, with replication or maintenance stopped for
//! good. Now the round is cut short, the panic is logged, and the thread goes on with the next one.

use std::panic::{self, AssertUnwindSafe};

/// Runs one round of `what`. `None` when it panicked (logged).
pub(crate) fn round<R>(what: &str, work: impl FnOnce() -> R) -> Option<R> {
    match panic::catch_unwind(AssertUnwindSafe(work)) {
        Ok(result) => Some(result),
        Err(payload) => {
            let reason = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "no message".into());
            tracing::error!(
                "{what}: a round panicked ({reason}); the thread goes on with the next"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::round;

    #[test]
    fn a_round_that_panics_is_cut_short_and_the_next_one_runs() {
        assert_eq!(round("test", || 1), Some(1));
        assert_eq!(round("test", || -> u8 { panic!("a bug") }), None);
        assert_eq!(round("test", || 2), Some(2));
    }
}

//! A budget of memory for what decodes pictures and videos.
//!
//! Decoding a picture takes many times its size (a 12 MP photo is 36 MB once decoded, a 108 MP one
//! ten times that) and several threads decode at once: on a small machine they would fill it. Each
//! job asks the gate for what it expects to need before it reads or decodes anything, and waits
//! until that much is free. A job bigger than the whole budget is let in alone.

use std::sync::{Condvar, LazyLock, Mutex};

/// What decoding may use in all, in bytes, unless `AMANA_THUMBNAIL_MEMORY_MB` says otherwise.
const DEFAULT_BUDGET: usize = 96 * 1024 * 1024;
/// What one job may ask at most: more is refused (a picture of that size is not worth the risk).
pub(crate) const LARGEST: usize = 640 * 1024 * 1024;

pub(crate) struct Gate {
    budget: usize,
    used: Mutex<usize>,
    freed: Condvar,
}

/// What a job holds: given back when it is dropped.
pub(crate) struct Permit<'a> {
    gate: &'a Gate,
    bytes: usize,
}

impl Gate {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            budget,
            used: Mutex::new(0),
            freed: Condvar::new(),
        }
    }

    /// Waits until `bytes` fit in the budget (or nothing else is running), then holds them.
    pub(crate) fn acquire(&self, bytes: usize) -> Permit<'_> {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        while *used > 0 && *used + bytes > self.budget {
            used = self.freed.wait(used).unwrap_or_else(|e| e.into_inner());
        }
        *used += bytes;
        Permit { gate: self, bytes }
    }

    #[cfg(test)]
    pub(crate) fn in_use(&self) -> usize {
        *self.used.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut used = self.gate.used.lock().unwrap_or_else(|e| e.into_inner());
        *used = used.saturating_sub(self.bytes);
        self.gate.freed.notify_all();
    }
}

/// The gate of the process: there is one budget however many accounts the daemon serves.
pub(crate) fn shared() -> &'static Gate {
    static GATE: LazyLock<Gate> = LazyLock::new(|| {
        let budget = std::env::var("AMANA_THUMBNAIL_MEMORY_MB")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|mb| *mb > 0)
            .map_or(DEFAULT_BUDGET, |mb| mb.saturating_mul(1024 * 1024));
        Gate::new(budget)
    });
    &GATE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, time::Duration};

    #[test]
    fn jobs_that_fit_run_together_and_the_others_wait() {
        let gate = Arc::new(Gate::new(100));
        let a = gate.acquire(60);
        let b = gate.acquire(40); // fits next to the first
        assert_eq!(gate.in_use(), 100);

        let waiting = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                let _c = gate.acquire(50);
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!waiting.is_finished(), "no room: it has to wait");
        drop(a); // 40 held, 50 wanted: now it fits
        waiting.join().unwrap();
        drop(b);
        assert_eq!(gate.in_use(), 0);
    }

    #[test]
    fn a_job_bigger_than_the_budget_runs_alone() {
        let gate = Arc::new(Gate::new(100));
        let big = gate.acquire(1000); // nothing else: let in
        assert_eq!(gate.in_use(), 1000);
        let other = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                let _small = gate.acquire(1);
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !other.is_finished(),
            "nothing runs next to a job over the budget"
        );
        drop(big);
        other.join().unwrap();
    }
}

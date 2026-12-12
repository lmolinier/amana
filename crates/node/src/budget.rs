//! Disk I/O budget for background tasks (integrity check, garbage collection).
//!
//! A **blocking** token bucket (background tasks are ordinary threads): each file read
//! "pays" for its size before starting. Since the BLAKE3 hash costs about as much as the
//! read itself, bounding the bytes read also bounds the integrity check's CPU. The rate can
//! be changed on the fly.

use amana_shared_kernel::LockExt;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

use crate::schedule::RateSpec;

/// Default background rate: 20 MiB/s (a NAS hard drive easily sustains 100+).
pub const DEFAULT_DISK_RATE: u64 = 20 * 1024 * 1024;
const TICK: Duration = Duration::from_millis(200);
/// The most one payment waits for the node to come back under its memory objective.
const MEMORY_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct State {
    rate: RateSpec,
    tokens: f64,
    last: Instant,
    total: u64,
}

#[derive(Debug)]
pub(crate) struct DiskBudget {
    state: Mutex<State>,
}

/// The budget is paused, or a stop was requested.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Halt {
    Paused,
    Stopped,
}

impl DiskBudget {
    pub(crate) fn new(rate: RateSpec) -> Self {
        Self {
            state: Mutex::new(State {
                rate,
                tokens: 0.0,
                last: Instant::now(),
                total: 0,
            }),
        }
    }

    pub(crate) fn set(&self, rate: RateSpec) {
        let mut s = self.state.locked();
        Self::refill(&mut s);
        s.rate = rate;
        if rate == RateSpec::Unlimited {
            s.tokens = 0.0;
        }
    }

    pub(crate) fn rate(&self) -> RateSpec {
        self.state.locked().rate
    }

    /// Bytes paid since creation.
    pub(crate) fn total(&self) -> u64 {
        self.state.locked().total
    }

    /// Pays `bytes` bytes, waiting if needed. `Err` if the budget is paused or if `stop`
    /// is raised while waiting.
    pub(crate) fn acquire(&self, bytes: u64, stop: &AtomicBool) -> Result<(), Halt> {
        // Over its memory objective, the node gives the room to what is more urgent: the
        // background work waits a little (not for ever: what it frees may be what is needed).
        let waiting = Instant::now();
        while amana_shared_kernel::memory::over_objective() && waiting.elapsed() < MEMORY_WAIT {
            if stop.load(Ordering::SeqCst) {
                return Err(Halt::Stopped);
            }
            std::thread::sleep(TICK);
        }
        {
            let mut s = self.state.locked();
            match s.rate {
                RateSpec::Paused => return Err(Halt::Paused),
                RateSpec::Unlimited => {
                    s.total += bytes;
                    return Ok(());
                }
                RateSpec::Limited { .. } => {
                    Self::refill(&mut s);
                    s.tokens -= bytes as f64;
                    s.total += bytes;
                }
            }
        }
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err(Halt::Stopped);
            }
            let wait = {
                let mut s = self.state.locked();
                match s.rate {
                    RateSpec::Paused => return Err(Halt::Paused),
                    RateSpec::Unlimited => return Ok(()),
                    RateSpec::Limited { bytes_per_sec } => {
                        Self::refill(&mut s);
                        if s.tokens >= 0.0 {
                            return Ok(());
                        }
                        Duration::from_secs_f64(-s.tokens / bytes_per_sec as f64).min(TICK)
                    }
                }
            };
            std::thread::sleep(wait);
        }
    }

    fn refill(s: &mut State) {
        let now = Instant::now();
        let elapsed = now.duration_since(s.last).as_secs_f64();
        s.last = now;
        if let RateSpec::Limited { bytes_per_sec } = s.rate {
            let burst = (bytes_per_sec as f64 * 0.25).max(64.0 * 1024.0);
            s.tokens = (s.tokens + elapsed * bytes_per_sec as f64).min(burst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn average_rate_is_respected() {
        let b = DiskBudget::new(RateSpec::Limited {
            bytes_per_sec: 2_000_000,
        });
        let stop = AtomicBool::new(false);
        let start = Instant::now();
        for _ in 0..8 {
            b.acquire(500_000, &stop).unwrap(); // 4 MB at 2 MB/s: ~2 s (minus the 0.25 s burst)
        }
        let took = start.elapsed().as_secs_f64();
        assert!((1.5..=3.0).contains(&took), "{took:.2} s");
        assert_eq!(b.total(), 4_000_000);
    }

    #[test]
    fn unlimited_does_not_wait_and_pause_halts() {
        let stop = AtomicBool::new(false);
        let b = DiskBudget::new(RateSpec::Unlimited);
        let start = Instant::now();
        for _ in 0..1000 {
            b.acquire(1 << 30, &stop).unwrap();
        }
        assert!(start.elapsed() < Duration::from_millis(100));
        b.set(RateSpec::Paused);
        assert_eq!(b.acquire(1, &stop), Err(Halt::Paused));
        b.set(RateSpec::Unlimited);
        assert!(b.acquire(1, &stop).is_ok());
    }

    #[test]
    fn a_change_or_a_stop_interrupts_a_long_wait() {
        let b = Arc::new(DiskBudget::new(RateSpec::Limited {
            bytes_per_sec: 1000,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (b, stop) = (b.clone(), stop.clone());
            std::thread::spawn(move || b.acquire(10_000_000, &stop)) // ~10 000 s
        };
        std::thread::sleep(Duration::from_millis(300));
        b.set(RateSpec::Unlimited);
        assert_eq!(waiter.join().unwrap(), Ok(()));

        b.set(RateSpec::Limited {
            bytes_per_sec: 1000,
        });
        let waiter = {
            let (b, stop) = (b.clone(), stop.clone());
            std::thread::spawn(move || b.acquire(10_000_000, &stop))
        };
        std::thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::SeqCst);
        assert_eq!(waiter.join().unwrap(), Err(Halt::Stopped));
    }
}

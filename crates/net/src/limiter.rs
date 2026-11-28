//! Rate limiting that can be tuned on the fly.
//!
//! A [`Throttle`] is a token bucket shared by all of a node's connections. The rate can change
//! at any moment (time windows, user command): waits in progress adapt within the next 250 ms.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::time::Instant;

/// Allowed rate in one direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    Unlimited,
    /// Bytes per second (non-zero).
    Limited(u64),
    /// No more data transfer in this direction.
    Paused,
}

/// Limits for both directions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub up: Rate,
    pub down: Rate,
}

impl Limits {
    pub const UNLIMITED: Limits = Limits {
        up: Rate::Unlimited,
        down: Rate::Unlimited,
    };
}

/// Transfer is suspended (time window closed or pause requested).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paused;

#[derive(Debug)]
struct State {
    rate: Rate,
    /// Available tokens (negative: debt to be repaid by waiting).
    tokens: f64,
    last: Instant,
    /// Data bytes counted since creation.
    total: u64,
}

/// Token bucket for one direction.
#[derive(Debug)]
pub struct Throttle {
    state: Mutex<State>,
}

/// Re-evaluation step while waiting.
const TICK: Duration = Duration::from_millis(250);

impl Throttle {
    pub fn new(rate: Rate) -> Self {
        Self {
            state: Mutex::new(State {
                rate,
                tokens: 0.0,
                last: Instant::now(),
                total: 0,
            }),
        }
    }

    pub fn rate(&self) -> Rate {
        self.state.lock().expect("limiter lock").rate
    }

    pub fn set_rate(&self, rate: Rate) {
        let mut s = self.state.lock().expect("limiter lock");
        Self::refill(&mut s);
        s.rate = rate;
        if rate == Rate::Unlimited {
            s.tokens = 0.0;
        }
    }

    pub fn is_paused(&self) -> bool {
        self.rate() == Rate::Paused
    }

    /// Data bytes that have passed through this limiter.
    pub fn total(&self) -> u64 {
        self.state.lock().expect("limiter lock").total
    }

    /// Reserves `bytes` bytes: returns once the average rate allows it.
    ///
    /// A burst of at most a quarter second of throughput passes without waiting. Returns
    /// [`Paused`] if the direction is (or becomes, while waiting) suspended.
    pub async fn acquire(&self, bytes: usize) -> Result<(), Paused> {
        {
            let mut s = self.state.lock().expect("limiter lock");
            match s.rate {
                Rate::Paused => return Err(Paused),
                Rate::Unlimited => {
                    s.total += bytes as u64;
                    return Ok(());
                }
                Rate::Limited(_) => {
                    Self::refill(&mut s);
                    s.tokens -= bytes as f64;
                    s.total += bytes as u64;
                }
            }
        }
        loop {
            let wait = {
                let mut s = self.state.lock().expect("limiter lock");
                match s.rate {
                    Rate::Paused => return Err(Paused),
                    Rate::Unlimited => return Ok(()),
                    Rate::Limited(rate) => {
                        Self::refill(&mut s);
                        if s.tokens >= 0.0 {
                            return Ok(());
                        }
                        Duration::from_secs_f64(-s.tokens / rate as f64).min(TICK)
                    }
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    fn refill(s: &mut State) {
        let now = Instant::now();
        let elapsed = now.duration_since(s.last).as_secs_f64();
        s.last = now;
        if let Rate::Limited(rate) = s.rate {
            let burst = (rate as f64 * 0.25).max(4096.0);
            s.tokens = (s.tokens + elapsed * rate as f64).min(burst);
        }
    }
}

/// Both directions of a node.
#[derive(Debug)]
pub struct Bandwidth {
    pub up: Throttle,
    pub down: Throttle,
}

impl Bandwidth {
    pub fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            up: Throttle::new(limits.up),
            down: Throttle::new(limits.down),
        })
    }

    pub fn unlimited() -> Arc<Self> {
        Self::new(Limits::UNLIMITED)
    }

    pub fn set(&self, limits: Limits) {
        self.up.set_rate(limits.up);
        self.down.set_rate(limits.down);
    }

    pub fn limits(&self) -> Limits {
        Limits {
            up: self.up.rate(),
            down: self.down.rate(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (Virtual) time to push `total` bytes through in pieces of `chunk`.
    async fn time_to_send(throttle: &Throttle, total: usize, chunk: usize) -> Duration {
        let start = Instant::now();
        let mut sent = 0;
        while sent < total {
            throttle.acquire(chunk).await.unwrap();
            sent += chunk;
        }
        start.elapsed()
    }

    #[tokio::test(start_paused = true)]
    async fn average_rate_is_respected() {
        for (rate, chunk) in [
            (100_000u64, 512 * 1024),
            (1_000_000, 64 * 1024),
            (50_000, 1000),
        ] {
            let t = Throttle::new(Rate::Limited(rate));
            let total = rate as usize * 10; // 10 s of data
            let took = time_to_send(&t, total, chunk).await.as_secs_f64();
            assert!(
                (9.5..=10.6).contains(&took),
                "rate {rate} B/s, pieces {chunk}: {took:.2} s instead of ~10 s"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn unlimited_never_waits() {
        let t = Throttle::new(Rate::Unlimited);
        assert_eq!(time_to_send(&t, 1 << 30, 1 << 20).await, Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn rate_change_applies_to_waiters() {
        let t = Arc::new(Throttle::new(Rate::Limited(1000)));
        let start = Instant::now();
        let waiter = {
            let t = t.clone();
            tokio::spawn(async move { t.acquire(1_000_000).await }) // ~1000 s at the current rate
        };
        tokio::time::sleep(Duration::from_secs(2)).await;
        t.set_rate(Rate::Unlimited);
        waiter.await.unwrap().unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "{:?}",
            start.elapsed()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn pause_rejects_new_and_waiting_requests() {
        let t = Arc::new(Throttle::new(Rate::Paused));
        assert_eq!(t.acquire(1).await, Err(Paused));
        t.set_rate(Rate::Limited(10));
        let waiter = {
            let t = t.clone();
            tokio::spawn(async move { t.acquire(10_000).await })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        t.set_rate(Rate::Paused);
        assert_eq!(waiter.await.unwrap(), Err(Paused));
        // Resuming restarts the transfers.
        t.set_rate(Rate::Limited(1_000_000));
        t.acquire(1000).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_users_share_the_budget() {
        let t = Arc::new(Throttle::new(Rate::Limited(100_000)));
        let start = Instant::now();
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let t = t.clone();
                tokio::spawn(async move {
                    for _ in 0..25 {
                        t.acquire(10_000).await.unwrap();
                    }
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
        // 4 x 250,000 bytes = 1 MB at 100 kB/s.
        let took = start.elapsed().as_secs_f64();
        assert!((9.5..=10.6).contains(&took), "{took:.2} s");
        assert_eq!(t.total(), 1_000_000);
    }
}

//! Budget d'entrées/sorties disque pour les tâches de fond (vérification, nettoyage).
//!
//! Un seau de jetons **bloquant** (les tâches de fond sont des threads ordinaires): chaque lecture
//! de fichier « paie » sa taille avant de commencer. Comme le hash BLAKE3 coûte de l'ordre de la
//! lecture elle-même, borner les octets lus borne aussi le CPU de la vérification. Le débit se
//! change à chaud.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

use crate::schedule::RateSpec;

/// Débit de fond par défaut: 20 Mio/s (un disque dur de NAS en soutient largement 100+).
pub const DEFAULT_DISK_RATE: u64 = 20 * 1024 * 1024;
const TICK: Duration = Duration::from_millis(200);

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

/// Le budget est en pause, ou l'arrêt a été demandé.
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
        let mut s = self.state.lock().expect("verrou du budget");
        Self::refill(&mut s);
        s.rate = rate;
        if rate == RateSpec::Unlimited {
            s.tokens = 0.0;
        }
    }

    pub(crate) fn rate(&self) -> RateSpec {
        self.state.lock().expect("verrou du budget").rate
    }

    /// Octets payés depuis la création.
    pub(crate) fn total(&self) -> u64 {
        self.state.lock().expect("verrou du budget").total
    }

    /// Paie `bytes` octets, en attendant si besoin. `Err` si le budget est en pause ou si `stop`
    /// est levé pendant l'attente.
    pub(crate) fn acquire(&self, bytes: u64, stop: &AtomicBool) -> Result<(), Halt> {
        {
            let mut s = self.state.lock().expect("verrou du budget");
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
                let mut s = self.state.lock().expect("verrou du budget");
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
            b.acquire(500_000, &stop).unwrap(); // 4 Mo à 2 Mo/s: ~2 s (moins la rafale de 0,25 s)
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

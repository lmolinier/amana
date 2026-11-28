//! Limitation de débit réglable à chaud.
//!
//! Un [`Throttle`] est un seau de jetons partagé par toutes les connexions d'un nœud. Le débit
//! peut changer à tout instant (plages horaires, commande de l'utilisateur): les attentes en
//! cours s'y adaptent dans les 250 ms qui suivent.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::time::Instant;

/// Débit autorisé dans un sens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    Unlimited,
    /// Octets par seconde (non nul).
    Limited(u64),
    /// Plus aucun transfert de données dans ce sens.
    Paused,
}

/// Limites des deux sens.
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

/// Le transfert est suspendu (plage horaire fermée ou pause demandée).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paused;

#[derive(Debug)]
struct State {
    rate: Rate,
    /// Jetons disponibles (négatifs: dette à rembourser par l'attente).
    tokens: f64,
    last: Instant,
    /// Octets de données comptés depuis la création.
    total: u64,
}

/// Seau de jetons pour un sens.
#[derive(Debug)]
pub struct Throttle {
    state: Mutex<State>,
}

/// Pas de réévaluation pendant une attente.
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
        self.state.lock().expect("verrou du limiteur").rate
    }

    pub fn set_rate(&self, rate: Rate) {
        let mut s = self.state.lock().expect("verrou du limiteur");
        Self::refill(&mut s);
        s.rate = rate;
        if rate == Rate::Unlimited {
            s.tokens = 0.0;
        }
    }

    pub fn is_paused(&self) -> bool {
        self.rate() == Rate::Paused
    }

    /// Octets de données qui ont traversé ce limiteur.
    pub fn total(&self) -> u64 {
        self.state.lock().expect("verrou du limiteur").total
    }

    /// Réserve `bytes` octets: rend la main quand le débit moyen le permet.
    ///
    /// Une rafale d'au plus un quart de seconde de débit passe sans attente. Renvoie [`Paused`]
    /// si le sens est (ou devient, pendant l'attente) suspendu.
    pub async fn acquire(&self, bytes: usize) -> Result<(), Paused> {
        {
            let mut s = self.state.lock().expect("verrou du limiteur");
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
                let mut s = self.state.lock().expect("verrou du limiteur");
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

/// Les deux sens d'un nœud.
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

    /// Temps (virtuel) pour faire passer `total` octets par morceaux de `chunk`.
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
            let total = rate as usize * 10; // 10 s de données
            let took = time_to_send(&t, total, chunk).await.as_secs_f64();
            assert!(
                (9.5..=10.6).contains(&took),
                "débit {rate} o/s, morceaux {chunk}: {took:.2} s au lieu de ~10 s"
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
            tokio::spawn(async move { t.acquire(1_000_000).await }) // ~1000 s au débit actuel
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
        // La reprise remet les transferts en route.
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
        // 4 × 250 000 octets = 1 Mo à 100 ko/s.
        let took = start.elapsed().as_secs_f64();
        assert!((9.5..=10.6).contains(&took), "{took:.2} s");
        assert_eq!(t.total(), 1_000_000);
    }
}

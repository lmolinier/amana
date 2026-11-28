//! Protections contre les abus: anti-rejeu et limitation de débit. En mémoire, par conception:
//! rien de ce qui concerne une requête n'est écrit sur disque.

use std::{
    collections::{HashMap, VecDeque},
    hash::Hash,
    time::Duration,
};

/// Clé d'un nonce: (membre, nonce).
type NonceKey = ([u8; 32], [u8; 16]);

/// Se souvient des nonces récents. Un nonce n'est retenu qu'**après** la vérification de la
/// signature: un inconnu ne peut pas remplir la mémoire avec des requêtes sans valeur.
pub struct NonceCache {
    window: Duration,
    capacity: usize,
    seen: HashMap<NonceKey, u64>,
    order: VecDeque<(u64, NonceKey)>,
}

impl NonceCache {
    pub fn new(window: Duration, capacity: usize) -> Self {
        Self {
            window,
            capacity,
            seen: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// `false` si ce nonce a déjà été vu (rejeu), ou si le cache est plein (on refuse plutôt que
    /// d'oublier: oublier rouvrirait le rejeu).
    pub fn insert(&mut self, member: [u8; 32], nonce: [u8; 16], now: u64) -> bool {
        while let Some((at, key)) = self.order.front().copied() {
            if now.saturating_sub(at) <= self.window.as_secs() {
                break;
            }
            self.order.pop_front();
            self.seen.remove(&key);
        }
        let key = (member, nonce);
        if self.seen.contains_key(&key) || self.seen.len() >= self.capacity {
            return false;
        }
        self.seen.insert(key, now);
        self.order.push_back((now, key));
        true
    }
}

/// Fenêtre glissante: au plus `max` événements par `window` et par clé.
pub struct RateLimiter<K: Hash + Eq + Clone> {
    max: usize,
    window: Duration,
    hits: HashMap<K, VecDeque<u64>>,
    /// Nombre maximal de clés suivies (au-delà, les plus anciennes sont oubliées).
    capacity: usize,
}

impl<K: Hash + Eq + Clone> RateLimiter<K> {
    pub fn new(max: usize, window: Duration, capacity: usize) -> Self {
        Self {
            max,
            window,
            hits: HashMap::new(),
            capacity,
        }
    }

    /// Compte un événement; `false` s'il dépasse la limite.
    pub fn allow(&mut self, key: &K, now: u64) -> bool {
        if self.hits.len() >= self.capacity && !self.hits.contains_key(key) {
            // Ménage: oublie les clés sans événement récent.
            let window = self.window.as_secs();
            self.hits
                .retain(|_, q| q.back().is_some_and(|t| now.saturating_sub(*t) <= window));
            if self.hits.len() >= self.capacity {
                return false;
            }
        }
        let q = self.hits.entry(key.clone()).or_default();
        while q
            .front()
            .is_some_and(|t| now.saturating_sub(*t) >= self.window.as_secs())
        {
            q.pop_front();
        }
        if q.len() >= self.max {
            return false;
        }
        q.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nonce_is_accepted_once_then_forgotten_after_the_window() {
        let mut c = NonceCache::new(Duration::from_secs(300), 100);
        assert!(c.insert([1; 32], [1; 16], 1000));
        assert!(!c.insert([1; 32], [1; 16], 1100), "rejeu");
        assert!(c.insert([2; 32], [1; 16], 1100), "autre membre, même nonce");
        assert!(c.insert([1; 32], [2; 16], 1100), "autre nonce");
        // Hors fenêtre, l'horodatage de la requête serait de toute façon refusé: on peut oublier.
        assert!(c.insert([1; 32], [1; 16], 1000 + 301));
    }

    #[test]
    fn a_full_nonce_cache_refuses_instead_of_forgetting() {
        let mut c = NonceCache::new(Duration::from_secs(300), 3);
        for i in 0..3u8 {
            assert!(c.insert([i; 32], [0; 16], 10));
        }
        assert!(!c.insert([9; 32], [0; 16], 10), "plein: refus");
        assert!(!c.insert([0; 32], [0; 16], 10), "et toujours pas de rejeu");
        assert!(
            c.insert([9; 32], [0; 16], 10 + 400),
            "la place revient avec le temps"
        );
    }

    #[test]
    fn the_rate_limit_is_per_key_and_slides() {
        let mut r = RateLimiter::new(3, Duration::from_secs(60), 100);
        for t in [0, 1, 2] {
            assert!(r.allow(&"a", t));
        }
        assert!(!r.allow(&"a", 3), "quatrième dans la minute");
        assert!(r.allow(&"b", 3), "une autre clé n'est pas touchée");
        assert!(r.allow(&"a", 60), "la fenêtre glisse");
        assert!(r.allow(&"a", 61));
        assert!(r.allow(&"a", 62));
        assert!(!r.allow(&"a", 63), "trois événements récents (60, 61, 62)");
    }

    #[test]
    fn the_limiter_cannot_be_used_to_exhaust_memory() {
        let mut r = RateLimiter::new(5, Duration::from_secs(60), 10);
        for i in 0..10u32 {
            assert!(r.allow(&i, 0));
        }
        assert!(!r.allow(&99, 1), "table pleine de clés récentes: refus");
        assert!(
            r.allow(&99, 1000),
            "plus tard, le ménage libère de la place"
        );
    }
}

//! Types partagés par tous les contextes: temps, horloge, sérialisation canonique.
//!
//! Ce crate reste volontairement minuscule. Tout ce qui est propre à un contexte
//! (identité, communauté, bibliothèque…) vit dans le crate du contexte.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// Instant en secondes depuis l'epoch Unix (UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Timestamp(u64);

impl Timestamp {
    pub const fn from_secs(secs: u64) -> Self {
        Self(secs)
    }

    pub const fn as_secs(self) -> u64 {
        self.0
    }

    /// Ajoute une durée en secondes (saturant).
    pub const fn plus_secs(self, secs: u64) -> Self {
        Self(self.0.saturating_add(secs))
    }
}

/// Source de temps injectable, pour garder le domaine déterministe et testable.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// Horloge système.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Timestamp(secs)
    }
}

/// Horloge contrôlée, pour les tests.
#[derive(Debug)]
pub struct FixedClock(AtomicU64);

impl FixedClock {
    pub fn new(start: Timestamp) -> Self {
        Self(AtomicU64::new(start.0))
    }

    pub fn advance(&self, secs: u64) {
        self.0.fetch_add(secs, Ordering::SeqCst);
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp(self.0.load(Ordering::SeqCst))
    }
}

/// Sérialisation canonique (postcard): déterministe, donc adaptée aux signatures
/// et aux identifiants par contenu.
pub mod canonical {
    use serde::{de::DeserializeOwned, Serialize};

    #[derive(Debug, thiserror::Error)]
    #[error("sérialisation canonique invalide: {0}")]
    pub struct CanonicalError(#[from] postcard::Error);

    pub fn encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, CanonicalError> {
        Ok(postcard::to_stdvec(value)?)
    }

    pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CanonicalError> {
        Ok(postcard::from_bytes(bytes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_clock_advances() {
        let clock = FixedClock::new(Timestamp::from_secs(100));
        assert_eq!(clock.now().as_secs(), 100);
        clock.advance(50);
        assert_eq!(clock.now().as_secs(), 150);
    }

    #[test]
    fn canonical_roundtrip_is_deterministic() {
        let a = canonical::encode(&(1u32, "x", Timestamp::from_secs(7))).unwrap();
        let b = canonical::encode(&(1u32, "x", Timestamp::from_secs(7))).unwrap();
        assert_eq!(a, b);
        let back: (u32, String, Timestamp) = canonical::decode(&a).unwrap();
        assert_eq!(back, (1, "x".to_string(), Timestamp::from_secs(7)));
    }

    #[test]
    fn plus_secs_saturates() {
        assert_eq!(
            Timestamp::from_secs(u64::MAX).plus_secs(5).as_secs(),
            u64::MAX
        );
    }
}

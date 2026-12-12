//! Types shared by all contexts: time, clock, canonical serialization.
//!
//! This crate is deliberately tiny. Anything specific to a context
//! (identity, community, library...) lives in that context's crate.

pub mod memory;
mod sync;

use std::sync::atomic::{AtomicU64, Ordering};

pub use sync::{LockExt, RwLockExt};

use serde::{Deserialize, Serialize};

/// Instant in seconds since the Unix epoch (UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Timestamp(u64);

impl Timestamp {
    pub const fn from_secs(secs: u64) -> Self {
        Self(secs)
    }

    pub const fn as_secs(self) -> u64 {
        self.0
    }

    /// Adds a duration in seconds (saturating).
    pub const fn plus_secs(self, secs: u64) -> Self {
        Self(self.0.saturating_add(secs))
    }
}

/// Injectable time source, to keep the domain deterministic and testable.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// System clock.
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

/// Controlled clock, for tests.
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

/// Canonical serialization (postcard): deterministic, hence suited to signatures
/// and content-addressed identifiers.
pub mod canonical {
    use serde::{de::DeserializeOwned, Serialize};

    #[derive(Debug, thiserror::Error)]
    #[error("invalid canonical serialization: {0}")]
    pub struct CanonicalError(#[from] postcard::Error);

    pub fn encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, CanonicalError> {
        Ok(postcard::to_stdvec(value)?)
    }

    pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CanonicalError> {
        Ok(postcard::from_bytes(bytes)?)
    }

    /// Like [`decode`], but the whole input must be used. The format is positional, so this is
    /// how a stored value written in an older layout is told from one in the current layout.
    pub fn decode_exact<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CanonicalError> {
        let (value, rest) = postcard::take_from_bytes(bytes)?;
        if rest.is_empty() {
            Ok(value)
        } else {
            Err(postcard::Error::DeserializeBadEncoding.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_layout_is_told_from_the_current_one_by_using_all_the_bytes() {
        #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
        struct Old {
            name: String,
        }
        #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
        struct Current {
            name: String,
            more: Vec<u8>,
        }
        let old = canonical::encode(&Old { name: "a".into() }).unwrap();
        let current = canonical::encode(&Current {
            name: "a".into(),
            more: vec![7],
        })
        .unwrap();
        // The current layout leaves bytes over when read as the old one: not mistaken for it.
        assert!(canonical::decode_exact::<Old>(&current).is_err());
        assert_eq!(
            canonical::decode_exact::<Old>(&old).unwrap(),
            Old { name: "a".into() }
        );
        // Each is read back as itself, and the old one is not read as the current one.
        assert_eq!(
            canonical::decode_exact::<Current>(&current).unwrap().more,
            vec![7]
        );
        assert!(canonical::decode::<Current>(&old).is_err());
    }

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

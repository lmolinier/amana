//! Pairing codes: how a person connects a new device of their own (the phone app) to their
//! account without typing a key anywhere.
//!
//! Someone already signed in (the web page, or the administrator on the command line) asks for a
//! code. It is single-use and short-lived, and it is only kept in memory, as a hash: a restart
//! forgets pending codes, which is harmless for a few minutes' validity. Whoever presents a valid
//! code authorizes their device key for the account that issued it, with the same reach as a
//! device added by hand: that is why the code is short-lived and cannot be asked for from outside.

use std::sync::Mutex;

use amana_shared_kernel::LockExt;

use crate::{
    accounts::{code_hash, new_code},
    attempts::Attempts,
    NodeError,
};

/// Default validity of a pairing code.
pub const PAIRING_TTL_SECS: u64 = 600;
const MAX_PAIRING_TTL_SECS: u64 = 3600;
/// Codes waiting at once, per account and in total.
const MAX_PENDING_PER_ACCOUNT: usize = 5;
const MAX_PENDING: usize = 100;

struct Pending {
    code_hash: String,
    account: String,
    expires: u64,
}

#[derive(Default)]
pub(crate) struct Pairings {
    pending: Mutex<Vec<Pending>>,
    attempts: Attempts,
}

impl Pairings {
    /// A new code for `account`, valid for `ttl_secs` from `now` (unix seconds).
    pub(crate) fn issue(
        &self,
        account: &str,
        now: u64,
        ttl_secs: Option<u64>,
    ) -> Result<(String, u64), NodeError> {
        let ttl = ttl_secs.unwrap_or(PAIRING_TTL_SECS);
        if !(30..=MAX_PAIRING_TTL_SECS).contains(&ttl) {
            return Err(NodeError::Invalid(
                "a pairing code lasts between 30 seconds and 1 hour".into(),
            ));
        }
        let mut pending = self.pending.locked();
        pending.retain(|p| p.expires > now);
        if pending.len() >= MAX_PENDING
            || pending.iter().filter(|p| p.account == account).count() >= MAX_PENDING_PER_ACCOUNT
        {
            return Err(NodeError::Invalid(
                "too many pairing codes waiting: use one or let them expire".into(),
            ));
        }
        let code = new_code();
        pending.push(Pending {
            code_hash: code_hash(&code),
            account: account.to_string(),
            expires: now + ttl,
        });
        Ok((code, now + ttl))
    }

    /// Is a device without any right allowed to try a code?
    pub(crate) fn any_pending(&self, now: u64) -> bool {
        self.pending.locked().iter().any(|p| p.expires > now)
    }

    /// Uses the code: the account it was issued for. Guesses are limited per client key; the code
    /// has 80 bits, so no number of guesses reaches it, and no limit shared by everybody is
    /// needed (it would let a stranger stop everyone from pairing).
    pub(crate) fn redeem(&self, client: &str, code: &str, now: u64) -> Result<String, NodeError> {
        let key = format!("pairing:{client}");
        self.attempts.check(&key)?;
        let hash = code_hash(code);
        let mut pending = self.pending.locked();
        pending.retain(|p| p.expires > now);
        match pending.iter().position(|p| p.code_hash == hash) {
            Some(i) => Ok(pending.remove(i).account),
            None => {
                drop(pending);
                self.attempts.record(&key);
                Err(NodeError::Invalid(
                    "unknown or expired pairing code: ask for a new one".into(),
                ))
            }
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.pending.locked().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_works_once_for_its_account_and_is_ignoring_case_and_spaces() {
        let pairings = Pairings::default();
        let (code, expires) = pairings.issue("alice", 1000, None).unwrap();
        assert_eq!(expires, 1000 + PAIRING_TTL_SECS);
        assert!(pairings.any_pending(1000));
        let spaced = format!("  {}\n", code.to_uppercase());
        assert_eq!(pairings.redeem("k1", &spaced, 1001).unwrap(), "alice");
        assert!(pairings.redeem("k1", &code, 1002).is_err(), "single use");
        assert!(!pairings.any_pending(1002));
    }

    #[test]
    fn an_expired_code_is_refused_and_forgotten() {
        let pairings = Pairings::default();
        let (code, expires) = pairings.issue("alice", 1000, Some(60)).unwrap();
        assert!(pairings.redeem("k1", &code, expires).is_err());
        assert_eq!(pairings.len(), 0);
    }

    #[test]
    fn the_number_of_waiting_codes_is_bounded() {
        let pairings = Pairings::default();
        for _ in 0..MAX_PENDING_PER_ACCOUNT {
            pairings.issue("alice", 1000, None).unwrap();
        }
        assert!(pairings.issue("alice", 1000, None).is_err());
        assert!(pairings.issue("bob", 1000, None).is_ok(), "per account");
        // Once they expired, there is room again.
        assert!(pairings
            .issue("alice", 1000 + PAIRING_TTL_SECS, None)
            .is_ok());
    }

    #[test]
    fn a_duration_out_of_range_is_refused() {
        let pairings = Pairings::default();
        assert!(pairings.issue("alice", 0, Some(5)).is_err());
        assert!(pairings
            .issue("alice", 0, Some(MAX_PAIRING_TTL_SECS + 1))
            .is_err());
    }

    #[test]
    fn wrong_codes_block_the_guesser_only() {
        let pairings = Pairings::default();
        let (code, _) = pairings.issue("alice", 0, None).unwrap();
        for _ in 0..8 {
            assert!(pairings
                .redeem("thief", "0000-0000-0000-0000-0000", 1)
                .is_err());
        }
        // Blocked even with the right code: the limit is on the key, not on the code.
        assert!(pairings.redeem("thief", &code, 1).is_err());
        assert_eq!(pairings.redeem("owner", &code, 1).unwrap(), "alice");
    }
}

//! Shared state: sessions, failed sign-ins, the administrator's node.

use super::*;

// ----- State -----------------------------------------------------------------------------------

/// The address a request comes from. Behind the reverse proxy of the documentation (on the same
/// machine), every connection comes from the proxy: the address it appends to `X-Forwarded-For` is
/// then the client's, and the last one is the proxy's own entry (what a client sent before it is
/// not to be believed). From anywhere else the header is ignored.
pub(crate) fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> std::net::IpAddr {
    if !peer.ip().is_loopback() {
        return peer.ip();
    }
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(|last| last.trim().parse().ok())
        .unwrap_or(peer.ip())
}

/// Failed logins by key (account name, address), over a sliding window.
#[derive(Default)]
pub(crate) struct Attempts(Mutex<HashMap<String, Vec<Instant>>>);

impl Attempts {
    pub(crate) fn blocked(&self, key: &str) -> bool {
        let mut map = self.0.lock().expect("attempts lock");
        let Some(list) = map.get_mut(key) else {
            return false;
        };
        list.retain(|at| at.elapsed() < ATTEMPT_WINDOW);
        let blocked = list.len() >= MAX_ATTEMPTS;
        // Nothing is kept for a key that has no recent failure.
        if list.is_empty() {
            map.remove(key);
        }
        blocked
    }

    pub(crate) fn fail(&self, key: &str) {
        let mut map = self.0.lock().expect("attempts lock");
        if map.len() >= MAX_TRACKED_KEYS && !map.contains_key(key) {
            // Names made up by a client cannot make the table grow without end: forget the keys
            // whose failures are all old, and if it is still full, the oldest.
            map.retain(|_, list| list.iter().any(|at| at.elapsed() < ATTEMPT_WINDOW));
            if map.len() >= MAX_TRACKED_KEYS {
                let oldest = map
                    .iter()
                    .min_by_key(|(_, list)| list.last().copied())
                    .map(|(k, _)| k.clone());
                if let Some(oldest) = oldest {
                    map.remove(&oldest);
                }
            }
        }
        map.entry(key.to_string()).or_default().push(Instant::now());
    }
}

pub(crate) struct App {
    pub(crate) admin: Arc<Node>,
    pub(crate) sessions: Mutex<HashMap<String, Session>>,
    pub(crate) attempts: Attempts,
    /// Last audit of each account, to show the state of replication without redoing it.
    pub(crate) audits: Mutex<HashMap<String, (u64, AuditReport)>>,
}

pub(crate) struct Session {
    pub(crate) account: String,
    pub(crate) csrf: String,
    pub(crate) last_seen: Instant,
}

impl App {
    pub(crate) fn new(admin: Arc<Node>) -> Self {
        Self {
            admin,
            sessions: Mutex::default(),
            attempts: Attempts::default(),
            audits: Mutex::default(),
        }
    }

    pub(crate) fn throttle(&self, key: &str) -> Result<(), ApiError> {
        if self.attempts.blocked(key) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_attempts",
                "too many failed attempts: wait a few minutes",
            ));
        }
        Ok(())
    }

    pub(crate) fn failed(&self, key: &str) {
        self.attempts.fail(key);
    }

    pub(crate) fn open_session(&self, account: &str) -> (String, String) {
        let token = hex::encode(amana_crypto::random_bytes::<32>());
        let csrf = hex::encode(amana_crypto::random_bytes::<16>());
        let mut sessions = self.sessions.lock().expect("sessions lock");
        sessions.retain(|_, s| s.last_seen.elapsed() < SESSION_IDLE);
        if sessions.len() >= MAX_SESSIONS {
            if let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, s)| s.last_seen)
                .map(|(k, _)| k.clone())
            {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(
            token.clone(),
            Session {
                account: account.to_string(),
                csrf: csrf.clone(),
                last_seen: Instant::now(),
            },
        );
        (token, csrf)
    }
}

pub(crate) type Shared = Arc<App>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn behind_the_local_proxy_the_client_is_the_address_the_proxy_added() {
        let peer = |ip: &str| SocketAddr::new(ip.parse().unwrap(), 5000);
        let with = |xff: &str| {
            let mut h = HeaderMap::new();
            h.insert("x-forwarded-for", xff.parse().unwrap());
            h
        };
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        // From the proxy on this machine: the last entry is the proxy's.
        assert_eq!(
            client_ip(&with("198.51.100.4"), peer("127.0.0.1")),
            ip("198.51.100.4")
        );
        assert_eq!(
            client_ip(&with("6.6.6.6, 198.51.100.4"), peer("127.0.0.1")),
            ip("198.51.100.4")
        );
        // Not a proxy of ours, or nothing usable: the connection's own address.
        assert_eq!(
            client_ip(&with("6.6.6.6"), peer("203.0.113.9")),
            ip("203.0.113.9")
        );
        assert_eq!(
            client_ip(&HeaderMap::new(), peer("127.0.0.1")),
            ip("127.0.0.1")
        );
        assert_eq!(
            client_ip(&with("not an address"), peer("127.0.0.1")),
            ip("127.0.0.1")
        );
    }

    #[test]
    fn eight_failures_block_a_key_and_only_that_key() {
        let attempts = Attempts::default();
        for _ in 0..MAX_ATTEMPTS {
            assert!(!attempts.blocked("account:alice"));
            attempts.fail("account:alice");
        }
        assert!(attempts.blocked("account:alice"));
        assert!(!attempts.blocked("account:bob"));
    }

    /// Names made up by a client must not make the table grow without end.
    #[test]
    fn invented_names_cannot_grow_the_table_without_end() {
        let attempts = Attempts::default();
        for i in 0..MAX_TRACKED_KEYS + 500 {
            attempts.fail(&format!("account:{i}"));
        }
        assert_eq!(attempts.0.lock().unwrap().len(), MAX_TRACKED_KEYS);
        // A key that was never seen leaves nothing behind when asked about.
        assert!(!attempts.blocked("account:nobody"));
        assert!(!attempts.0.lock().unwrap().contains_key("account:nobody"));
    }
}

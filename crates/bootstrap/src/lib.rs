//! The **bootstrap list**: where a new node starts from.
//!
//! A node that has just been installed knows nobody. The list gives it a few always-on
//! directory nodes (to find members and other directory nodes) and relays (to cross NATs). It is a
//! JSON file in the repository, **signed by the CI** with a key whose public half is compiled into
//! the binary ([`PINNED_KEY`]): whoever serves the file (GitHub, a mirror, a proxy) cannot change
//! what it says, only withhold it.
//!
//! Safeguards, all checked by [`accept`]:
//!
//! - the signature (Ed25519, domain-separated) must be that of the pinned key;
//! - the list expires: a stale copy replayed later is refused, so a withheld update cannot hide
//!   the removal of a node forever;
//! - the `serial` never goes down: a node that saw serial *n* refuses an older list (rollback).
//!
//! The list only holds **hints**: tickets and URLs. Trust in a peer still comes from the
//! communities, and the connection authenticates the peer.

use std::{path::Path, time::Duration};

use amana_crypto::{Signature, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

/// Public key (hexadecimal) that signs the official list. The matching secret key is the
/// repository's `BOOTSTRAP_SIGNING_KEY` secret, used only by the CI.
pub const PINNED_KEY: &str = "f09994c80350aa60a81fc729be20661402cb000e253f236b405f94544d94f56e";
/// Where the official list is published.
pub const DEFAULT_URL: &str =
    "https://raw.githubusercontent.com/lmolinier/amana/main/bootstrap/list.json";

const CONTEXT: &str = "bootstrap-list/v1";
/// Most entries accepted in each list (a bound on what a signed file can make a node do).
pub const MAX_ENTRIES: usize = 64;
/// Largest list file.
pub const MAX_BYTES: u64 = 256 * 1024;

/// A relay offered to everyone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayEntry {
    /// `https://relay.example.org`
    pub url: String,
    /// `community` (run by Amana's community: preferred) or `public` (a third party's service,
    /// used as a last resort).
    #[serde(default = "default_kind")]
    pub kind: String,
}

fn default_kind() -> String {
    "community".into()
}

/// What the CI signs. `serial` and `issued_at` are set when signing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payload {
    pub version: u32,
    /// Increases with every signing: a node refuses a lower one than it has seen.
    pub serial: u64,
    /// Unix seconds.
    pub issued_at: u64,
    pub expires_at: u64,
    /// Directory nodes: `amana-peer:` tickets, or `<device id>@<host>:<port>` (the device's 64
    /// hexadecimal characters and a DNS name, looked up by the node when it uses the entry).
    #[serde(default)]
    pub directory_nodes: Vec<String>,
    #[serde(default)]
    pub relays: Vec<RelayEntry>,
}

/// The hand-edited source: what to publish, without the signing fields.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Source {
    #[serde(default)]
    pub directory_nodes: Vec<String>,
    #[serde(default)]
    pub relays: Vec<RelayEntry>,
}

/// The file as published.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedList {
    pub payload: Payload,
    /// Ed25519 signature (hexadecimal) of the payload.
    pub signature: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BootstrapError {
    #[error("unreadable list: {0}")]
    Malformed(String),
    #[error("the list is not signed by the expected key")]
    BadSignature,
    #[error("the list has expired")]
    Expired,
    #[error("the list is older than the one already known (serial {offered} < {known})")]
    Rollback { offered: u64, known: u64 },
    #[error("invalid list: {0}")]
    Invalid(&'static str),
    #[error("could not fetch the list: {0}")]
    Fetch(String),
}

/// Bytes that are signed: the payload re-encoded the same way on both sides.
fn signed_bytes(payload: &Payload) -> Vec<u8> {
    serde_json::to_vec(payload).expect("a payload is always serializable")
}

/// A ticket, or `<64 hexadecimal characters>@<host>:<port>`.
fn directory_node_ok(entry: &str) -> bool {
    if entry.len() > 2048 {
        return false;
    }
    if entry.starts_with("amana-peer:") {
        return true;
    }
    let Some((device, host)) = entry.split_once('@') else {
        return false;
    };
    let Some((name, port)) = host.rsplit_once(':') else {
        return false;
    };
    device.len() == 64
        && device.chars().all(|c| c.is_ascii_hexdigit())
        && !name.is_empty()
        && name.len() <= 253
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && port.parse::<u16>().is_ok_and(|p| p != 0)
}

fn check_shape(payload: &Payload) -> Result<(), BootstrapError> {
    if payload.version != 1 {
        return Err(BootstrapError::Invalid("unsupported version"));
    }
    if payload.directory_nodes.len() > MAX_ENTRIES || payload.relays.len() > MAX_ENTRIES {
        return Err(BootstrapError::Invalid("too many entries"));
    }
    if !payload.directory_nodes.iter().all(|t| directory_node_ok(t)) {
        return Err(BootstrapError::Invalid(
            "a directory node is neither a ticket nor device@host:port",
        ));
    }
    let relay_ok = |r: &RelayEntry| {
        (r.url.starts_with("https://") || r.url.starts_with("http://"))
            && r.url.len() <= 256
            && r.url.chars().all(|c| c.is_ascii_graphic())
            && matches!(r.kind.as_str(), "community" | "public")
    };
    if !payload.relays.iter().all(relay_ok) {
        return Err(BootstrapError::Invalid("a relay entry is invalid"));
    }
    Ok(())
}

/// Signs a list (CI side). `valid_for` is how long it stays acceptable; `now` becomes both the
/// issue date and the serial.
pub fn sign(
    source: Source,
    key: &SigningKey,
    now: u64,
    valid_for: Duration,
) -> Result<SignedList, BootstrapError> {
    let payload = Payload {
        version: 1,
        serial: now,
        issued_at: now,
        expires_at: now + valid_for.as_secs(),
        directory_nodes: source.directory_nodes,
        relays: source.relays,
    };
    check_shape(&payload)?;
    let signature = key.sign(CONTEXT, &signed_bytes(&payload));
    Ok(SignedList {
        payload,
        signature: hex::encode(signature.as_bytes()),
    })
}

/// Verifies a list against `key`, at time `now`, given the highest serial already seen.
pub fn accept(
    bytes: &[u8],
    key: &VerifyingKey,
    now: u64,
    known_serial: u64,
) -> Result<Payload, BootstrapError> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(BootstrapError::Malformed("too large".into()));
    }
    let list: SignedList =
        serde_json::from_slice(bytes).map_err(|e| BootstrapError::Malformed(e.to_string()))?;
    let signature: [u8; 64] = hex::decode(&list.signature)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| BootstrapError::Malformed("signature".into()))?;
    key.verify(
        CONTEXT,
        &signed_bytes(&list.payload),
        &Signature::from_bytes(signature),
    )
    .map_err(|_| BootstrapError::BadSignature)?;
    check_shape(&list.payload)?;
    if list.payload.expires_at <= now {
        return Err(BootstrapError::Expired);
    }
    if list.payload.serial < known_serial {
        return Err(BootstrapError::Rollback {
            offered: list.payload.serial,
            known: known_serial,
        });
    }
    Ok(list.payload)
}

/// The public key a list must be signed with.
pub fn pinned_key() -> VerifyingKey {
    parse_key(PINNED_KEY).expect("the pinned key is valid hexadecimal")
}

pub fn parse_key(hex_key: &str) -> Option<VerifyingKey> {
    let bytes: [u8; 32] = hex::decode(hex_key.trim()).ok()?.try_into().ok()?;
    Some(VerifyingKey::from_bytes(bytes))
}

/// Downloads the list at `url` (bounded in size and time).
pub fn fetch(url: &str) -> Result<Vec<u8>, BootstrapError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|e| BootstrapError::Fetch(e.to_string()))?;
    response
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .map_err(|e| BootstrapError::Fetch(e.to_string()))
}

/// What a node keeps between runs: the last list it accepted.
pub struct Cache<'a> {
    pub path: &'a Path,
}

impl Cache<'_> {
    /// The cached list, if it is still valid for `key` (an expired cache is still *read* so that
    /// its serial protects against rollback; see [`Cache::serial`]).
    pub fn load(&self, key: &VerifyingKey, now: u64) -> Option<Payload> {
        accept(&std::fs::read(self.path).ok()?, key, now, 0).ok()
    }

    /// Highest serial of the cached list, valid or not (signature checked).
    pub fn serial(&self, key: &VerifyingKey) -> u64 {
        let Ok(bytes) = std::fs::read(self.path) else {
            return 0;
        };
        // Accept as of the beginning of time: only the signature and shape count here.
        match accept(&bytes, key, 0, 0) {
            Ok(payload) => payload.serial,
            Err(_) => 0,
        }
    }

    pub fn store(&self, bytes: &[u8]) -> std::io::Result<()> {
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, self.path)
    }
}

/// Fetches the list, verifies it and keeps it in the cache. Returns the payload to use: the
/// fresh one, or the cached one if the network or the file failed.
pub fn refresh(
    url: &str,
    cache: &Cache<'_>,
    key: &VerifyingKey,
    now: u64,
) -> Result<Payload, BootstrapError> {
    let known = cache.serial(key);
    match fetch(url).and_then(|bytes| accept(&bytes, key, now, known).map(|p| (bytes, p))) {
        Ok((bytes, payload)) => {
            let _ = cache.store(&bytes);
            Ok(payload)
        }
        Err(error) => cache.load(key, now).ok_or(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Source {
        Source {
            directory_nodes: vec!["amana-peer:abc".into()],
            relays: vec![
                RelayEntry {
                    url: "https://relay.example.org".into(),
                    kind: "community".into(),
                },
                RelayEntry {
                    url: "https://use1-1.relay.n0.iroh-canary.iroh.link".into(),
                    kind: "public".into(),
                },
            ],
        }
    }

    fn signed(key: &SigningKey, now: u64) -> Vec<u8> {
        let list = sign(source(), key, now, Duration::from_secs(1000)).unwrap();
        serde_json::to_vec_pretty(&list).unwrap()
    }

    #[test]
    fn a_directory_node_is_a_ticket_or_a_device_at_a_name() {
        let device = "1e".repeat(32);
        for good in [
            "amana-peer:abc".to_string(),
            format!("{device}@amana.example.org:7653"),
            format!("{device}@node-1.example.org:1"),
        ] {
            assert!(directory_node_ok(&good), "{good}");
        }
        for bad in [
            "abc".to_string(),
            format!("{device}@example.org"),
            format!("{device}@example.org:0"),
            format!("{device}@exa mple.org:7653"),
            format!("{device}@:7653"),
            format!("{}@example.org:7653", "zz".repeat(32)),
            format!("{}@example.org:7653", "1e".repeat(31)),
            format!("{device}@https://example.org:7653"),
        ] {
            assert!(!directory_node_ok(&bad), "{bad}");
        }
    }

    #[test]
    fn a_signed_list_is_accepted_by_the_right_key_only() {
        let key = SigningKey::generate();
        let bytes = signed(&key, 5000);
        let payload = accept(&bytes, &key.verifying_key(), 5500, 0).unwrap();
        assert_eq!(payload.directory_nodes, ["amana-peer:abc"]);
        assert_eq!(payload.relays.len(), 2);
        let other = SigningKey::generate().verifying_key();
        assert_eq!(
            accept(&bytes, &other, 5500, 0).unwrap_err(),
            BootstrapError::BadSignature
        );
    }

    #[test]
    fn tampering_with_any_field_breaks_the_signature() {
        let key = SigningKey::generate();
        let text = String::from_utf8(signed(&key, 5000)).unwrap();
        for (from, to) in [
            ("amana-peer:abc", "amana-peer:evil"),
            ("relay.example.org", "relay.evil.org"),
            ("\"expires_at\": 6000", "\"expires_at\": 9999999"),
            ("\"serial\": 5000", "\"serial\": 9000"),
        ] {
            assert!(text.contains(from), "{from}");
            let forged = text.replace(from, to);
            assert_eq!(
                accept(forged.as_bytes(), &key.verifying_key(), 5500, 0).unwrap_err(),
                BootstrapError::BadSignature,
                "{from}"
            );
        }
    }

    #[test]
    fn an_expired_or_rolled_back_list_is_refused() {
        let key = SigningKey::generate();
        let verifying = key.verifying_key();
        let bytes = signed(&key, 5000);
        assert_eq!(
            accept(&bytes, &verifying, 6000, 0).unwrap_err(),
            BootstrapError::Expired
        );
        assert_eq!(
            accept(&bytes, &verifying, 5100, 5001).unwrap_err(),
            BootstrapError::Rollback {
                offered: 5000,
                known: 5001
            }
        );
        // The same serial again is fine (a refresh of the file we already have).
        assert!(accept(&bytes, &verifying, 5100, 5000).is_ok());
    }

    #[test]
    fn entries_are_bounded_and_checked_even_when_signed() {
        let key = SigningKey::generate();
        let mut bad = source();
        bad.directory_nodes = vec!["not a ticket".into()];
        assert!(sign(bad, &key, 1, Duration::from_secs(10)).is_err());
        let mut bad = source();
        bad.relays[0].url = "ftp://relay".into();
        assert!(sign(bad, &key, 1, Duration::from_secs(10)).is_err());
        let mut bad = source();
        bad.directory_nodes = vec!["amana-peer:x".into(); MAX_ENTRIES + 1];
        assert!(sign(bad, &key, 1, Duration::from_secs(10)).is_err());
        assert!(matches!(
            accept(b"not json", &key.verifying_key(), 1, 0),
            Err(BootstrapError::Malformed(_))
        ));
    }

    #[test]
    fn the_cache_keeps_the_last_list_and_its_serial_protects_against_rollback() {
        let key = SigningKey::generate();
        let verifying = key.verifying_key();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.json");
        let cache = Cache { path: &path };
        assert_eq!(cache.serial(&verifying), 0);
        assert!(cache.load(&verifying, 100).is_none());
        cache.store(&signed(&key, 5000)).unwrap();
        assert_eq!(cache.serial(&verifying), 5000);
        assert!(cache.load(&verifying, 5500).is_some());
        // Expired: no longer used, but its serial still counts.
        assert!(cache.load(&verifying, 7000).is_none());
        assert_eq!(cache.serial(&verifying), 5000);
    }

    #[test]
    fn the_pinned_key_is_valid_hexadecimal() {
        let _ = pinned_key();
    }

    fn repository_file(name: &str) -> Vec<u8> {
        std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../bootstrap")
                .join(name),
        )
        .unwrap()
    }

    #[test]
    fn the_source_file_of_the_repository_is_valid() {
        let source: Source = serde_json::from_slice(&repository_file("nodes.json")).unwrap();
        sign(source, &SigningKey::generate(), 1, Duration::from_secs(10)).unwrap();
    }

    /// The published list is signed by the key compiled into the binary (expiry aside: the CI
    /// renews it every week, a stale copy must not break the build).
    #[test]
    fn the_published_list_is_signed_by_the_pinned_key() {
        let bytes = repository_file("list.json");
        let list: SignedList = serde_json::from_slice(&bytes).unwrap();
        accept(&bytes, &pinned_key(), list.payload.issued_at, 0).unwrap();
    }
}

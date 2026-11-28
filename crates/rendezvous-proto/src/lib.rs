//! Rendezvous service protocol: what nodes and the server exchange, and how requests are
//! authenticated. No I/O: the server and the client both depend on it.
//!
//! # What the service is, and is not
//!
//! A **route directory**: "where to currently reach this member's devices". It is **not** a root
//! of trust. A route only contains hints (addresses, relay) and a device certificate signed by the
//! member; the client re-verifies everything, and the connection itself (QUIC, device key)
//! authenticates the peer. A malicious server can therefore refuse to answer or give wrong
//! addresses, but never make one device pass for another.
//!
//! # Authentication
//!
//! Each request is signed by the **member** key (Ed25519), with a timestamp and a nonce (replay
//! is refused server-side). The member is identified by its public key: no account to create, no
//! password. Social login will *link* to this key; it will not replace it.

use amana_crypto::{Signature, VerifyingKey};
use amana_identity::{DeviceCert, MemberId, MemberIdentity};
use amana_shared_kernel::{canonical, Timestamp};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};

pub const API_VERSION: u16 = 1;
const CONTEXT: &str = "amana/rendezvous/v1";

/// Clock skew tolerated between the client and the server.
pub const MAX_CLOCK_SKEW_SECS: u64 = 120;
/// Validity period of a published route: the client republishes before it expires.
pub const ROUTE_TTL_SECS: u64 = 900;
/// Devices a member may publish.
pub const MAX_DEVICES: usize = 8;
/// Addresses per route.
pub const MAX_ADDRS: usize = 8;
pub const MAX_URL_LEN: usize = 256;
/// Maximum size of a request body.
pub const MAX_BODY_BYTES: usize = 16 * 1024;

/// Requested operation (bound to the signature: a publish signature cannot be replayed as a
/// lookup).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Publish,
    Lookup,
}

impl Op {
    pub const fn path(self) -> &'static str {
        match self {
            Op::Publish => "/v1/routes/publish",
            Op::Lookup => "/v1/routes/lookup",
        }
    }
}

/// A signed request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// Member's public key, hex-encoded.
    pub member: String,
    /// Client timestamp (Unix seconds).
    pub ts: u64,
    /// 16 random bytes, hex-encoded: each request has a fresh one.
    pub nonce: String,
    /// Request body (postcard), base64 without padding.
    pub body: String,
    /// Ed25519 signature, hex-encoded.
    pub sig: String,
}

/// A route: how to reach one of the member's devices.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// Proves (member signature) that this device acts for the member.
    pub cert: DeviceCert,
    /// Relay to use (`https://relay.example.org`), if any.
    pub relay: Option<String>,
    /// Known direct addresses (`ip:port`).
    pub addrs: Vec<String>,
    /// When the device published this route (Unix seconds).
    pub published_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishRequest {
    pub routes: Vec<Route>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookupRequest {
    /// Member being looked up (public key, hex-encoded).
    pub member: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookupResponse {
    pub routes: Vec<Route>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishResponse {
    pub accepted: usize,
    /// How long the route keeps being served.
    pub ttl_secs: u64,
}

/// Error returned by the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Malformed or out-of-bounds request.
    Invalid,
    /// Signature, timestamp or nonce refused.
    Unauthorized,
    /// Too many requests.
    RateLimited,
    /// The server is full or the member has reached its quota.
    QuotaExceeded,
    /// The member is not admitted on this server.
    Forbidden,
    Internal,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtoError {
    #[error("malformed request: {0}")]
    Malformed(&'static str),
    #[error("clock too far off (more than {MAX_CLOCK_SKEW_SECS} s)")]
    ClockSkew,
    #[error("invalid signature")]
    BadSignature,
    #[error("invalid route: {0}")]
    InvalidRoute(&'static str),
}

pub fn member_to_hex(member: &MemberId) -> String {
    hex::encode(member.verifying_key().as_bytes())
}

pub fn member_from_hex(text: &str) -> Result<MemberId, ProtoError> {
    let bytes: [u8; 32] = hex::decode(text)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or(ProtoError::Malformed("member identifier"))?;
    Ok(MemberId::from_verifying_key(VerifyingKey::from_bytes(
        bytes,
    )))
}

/// Signed bytes: everything that changes the meaning of the request is bound to them.
fn signed_bytes(op: Op, member: &MemberId, ts: u64, nonce: &[u8; 16], body: &[u8]) -> Vec<u8> {
    canonical::encode(&(
        CONTEXT,
        op,
        member.verifying_key().as_bytes().to_vec(),
        ts,
        nonce.to_vec(),
        body.to_vec(),
    ))
    .expect("encoding of simple values")
}

/// Signs a request. `nonce` must be fresh for each request.
pub fn seal<T: Serialize>(
    identity: &MemberIdentity,
    op: Op,
    request: &T,
    now: Timestamp,
    nonce: [u8; 16],
) -> Envelope {
    let body = canonical::encode(request).expect("request encoding");
    let member = identity.id();
    let ts = now.as_secs();
    let sig = identity.sign(CONTEXT, &signed_bytes(op, &member, ts, &nonce, &body));
    Envelope {
        member: member_to_hex(&member),
        ts,
        nonce: hex::encode(nonce),
        body: URL_SAFE_NO_PAD.encode(&body),
        sig: hex::encode(sig.as_bytes()),
    }
}

/// A request whose signature and timestamp have been verified (replay is checked separately,
/// using the nonce).
#[derive(Debug, Clone)]
pub struct Verified {
    pub member: MemberId,
    pub nonce: [u8; 16],
    pub body: Vec<u8>,
}

impl Verified {
    pub fn decode<T: for<'de> Deserialize<'de>>(&self) -> Result<T, ProtoError> {
        canonical::decode(&self.body).map_err(|_| ProtoError::Malformed("body"))
    }
}

/// Verifies the envelope: shape, size, clock, signature.
pub fn open(envelope: &Envelope, op: Op, now: Timestamp) -> Result<Verified, ProtoError> {
    if envelope.body.len() > MAX_BODY_BYTES * 2 {
        return Err(ProtoError::Malformed("body too large"));
    }
    let member = member_from_hex(&envelope.member)?;
    let nonce: [u8; 16] = hex::decode(&envelope.nonce)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or(ProtoError::Malformed("nonce"))?;
    let body = URL_SAFE_NO_PAD
        .decode(&envelope.body)
        .map_err(|_| ProtoError::Malformed("body (base64)"))?;
    if body.len() > MAX_BODY_BYTES {
        return Err(ProtoError::Malformed("body too large"));
    }
    let skew = now.as_secs().abs_diff(envelope.ts);
    if skew > MAX_CLOCK_SKEW_SECS {
        return Err(ProtoError::ClockSkew);
    }
    let sig_bytes: [u8; 64] = hex::decode(&envelope.sig)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or(ProtoError::Malformed("signature"))?;
    let signature = Signature::from_bytes(sig_bytes);
    member
        .verify(
            CONTEXT,
            &signed_bytes(op, &member, envelope.ts, &nonce, &body),
            &signature,
        )
        .map_err(|_| ProtoError::BadSignature)?;
    Ok(Verified {
        member,
        nonce,
        body,
    })
}

impl Route {
    /// Is the route acceptable for this member at this instant? The certificate must be valid and
    /// signed by `member`; free-form fields are bounded.
    pub fn validate(&self, member: &MemberId, now: Timestamp) -> Result<(), ProtoError> {
        self.cert
            .verify(now)
            .map_err(|_| ProtoError::InvalidRoute("device certificate"))?;
        if self.cert.body.member != *member {
            return Err(ProtoError::InvalidRoute(
                "the certificate belongs to another member",
            ));
        }
        if self.addrs.len() > MAX_ADDRS {
            return Err(ProtoError::InvalidRoute("too many addresses"));
        }
        if self
            .addrs
            .iter()
            .any(|a| a.parse::<std::net::SocketAddr>().is_err())
        {
            return Err(ProtoError::InvalidRoute("unreadable address"));
        }
        if let Some(url) = &self.relay {
            let ok = url.len() <= MAX_URL_LEN
                && (url.starts_with("https://") || url.starts_with("http://"))
                && url.chars().all(|c| c.is_ascii_graphic());
            if !ok {
                return Err(ProtoError::InvalidRoute("relay URL"));
            }
        }
        if now.as_secs().abs_diff(self.published_at) > MAX_CLOCK_SKEW_SECS + ROUTE_TTL_SECS {
            return Err(ProtoError::InvalidRoute("publication date"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use amana_identity::{DeviceIdentity, MemberSeed};

    fn now() -> Timestamp {
        Timestamp::from_secs(1_000_000)
    }

    fn route(member: &MemberIdentity, at: u64) -> Route {
        let device = DeviceIdentity::generate();
        Route {
            cert: member
                .certify_device(device.id(), "nas", now(), None)
                .unwrap(),
            relay: Some("https://relay.example.org".into()),
            addrs: vec!["203.0.113.7:7653".into()],
            published_at: at,
        }
    }

    #[test]
    fn a_sealed_request_opens_and_decodes() {
        let alice = MemberSeed::generate().identity();
        let req = LookupRequest {
            member: member_to_hex(&alice.id()),
        };
        let env = seal(&alice, Op::Lookup, &req, now(), [7; 16]);
        let ok = open(&env, Op::Lookup, now()).unwrap();
        assert_eq!(ok.member, alice.id());
        assert_eq!(ok.nonce, [7; 16]);
        assert_eq!(ok.decode::<LookupRequest>().unwrap(), req);
    }

    #[test]
    fn every_part_of_the_request_is_bound_to_the_signature() {
        let alice = MemberSeed::generate().identity();
        let bob = MemberSeed::generate().identity();
        let req = LookupRequest { member: "x".into() };
        let env = seal(&alice, Op::Lookup, &req, now(), [1; 16]);
        // Another operation: refused (a request cannot be replayed as another).
        assert_eq!(
            open(&env, Op::Publish, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        // Another member, another timestamp, another nonce, another body.
        let mut e = env.clone();
        e.member = member_to_hex(&bob.id());
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        let mut e = env.clone();
        e.ts += 1;
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        let mut e = env.clone();
        e.nonce = hex::encode([2u8; 16]);
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        let other = seal(
            &alice,
            Op::Lookup,
            &LookupRequest { member: "y".into() },
            now(),
            [1; 16],
        );
        let mut e = env.clone();
        e.body = other.body;
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        // A signature from another member.
        let mut e = env;
        e.sig = seal(&bob, Op::Lookup, &req, now(), [1; 16]).sig;
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
    }

    #[test]
    fn clock_skew_and_malformed_fields_are_rejected() {
        let alice = MemberSeed::generate().identity();
        let env = seal(
            &alice,
            Op::Lookup,
            &LookupRequest { member: "x".into() },
            now(),
            [1; 16],
        );
        let late = Timestamp::from_secs(now().as_secs() + MAX_CLOCK_SKEW_SECS + 1);
        assert_eq!(
            open(&env, Op::Lookup, late).unwrap_err(),
            ProtoError::ClockSkew
        );
        let early = Timestamp::from_secs(now().as_secs() - MAX_CLOCK_SKEW_SECS - 1);
        assert_eq!(
            open(&env, Op::Lookup, early).unwrap_err(),
            ProtoError::ClockSkew
        );
        let just = Timestamp::from_secs(now().as_secs() + MAX_CLOCK_SKEW_SECS);
        assert!(open(&env, Op::Lookup, just).is_ok());
        for mutate in [
            |e: &mut Envelope| e.member = "zz".into(),
            |e: &mut Envelope| e.member = "ab".repeat(31),
            |e: &mut Envelope| e.nonce = "00".into(),
            |e: &mut Envelope| e.sig = "00".repeat(63),
            |e: &mut Envelope| e.body = "!!not base64!!".into(),
            |e: &mut Envelope| e.body = "a".repeat(MAX_BODY_BYTES * 3),
        ] {
            let mut e = env.clone();
            mutate(&mut e);
            assert!(
                matches!(open(&e, Op::Lookup, now()), Err(ProtoError::Malformed(_))),
                "{e:?}"
            );
        }
    }

    #[test]
    fn routes_must_carry_a_valid_certificate_of_the_publishing_member() {
        let alice = MemberSeed::generate().identity();
        let mallory = MemberSeed::generate().identity();
        let good = route(&alice, now().as_secs());
        assert!(good.validate(&alice.id(), now()).is_ok());
        // Another member's certificate.
        assert!(matches!(
            route(&mallory, now().as_secs()).validate(&alice.id(), now()),
            Err(ProtoError::InvalidRoute(m)) if m.contains("another member")
        ));
        // Forged certificate.
        let mut forged = good.clone();
        forged.cert.body.name = "pirate".into();
        assert!(forged.validate(&alice.id(), now()).is_err());
        // Expired certificate.
        let mut r = good.clone();
        r.cert = alice
            .certify_device(r.cert.body.device, "nas", Timestamp::from_secs(1), Some(10))
            .unwrap();
        assert!(r.validate(&alice.id(), now()).is_err());
    }

    #[test]
    fn free_fields_are_bounded() {
        let alice = MemberSeed::generate().identity();
        let base = route(&alice, now().as_secs());
        let bad = |f: fn(&mut Route)| {
            let mut r = base.clone();
            f(&mut r);
            assert!(r.validate(&alice.id(), now()).is_err());
        };
        bad(|r| r.addrs = vec!["1.2.3.4:1".into(); MAX_ADDRS + 1]);
        bad(|r| r.addrs = vec!["not an address".into()]);
        bad(|r| r.relay = Some("ftp://relay".into()));
        bad(|r| r.relay = Some(format!("https://{}", "a".repeat(MAX_URL_LEN))));
        bad(|r| r.relay = Some("https://re lay".into()));
        bad(|r| r.published_at = 5);
        let mut ok = base;
        ok.addrs = vec!["[2001:db8::1]:7653".into(), "10.0.0.2:1".into()];
        ok.relay = None;
        assert!(ok.validate(&alice.id(), now()).is_ok());
    }

    #[test]
    fn member_ids_roundtrip_as_hex() {
        let alice = MemberSeed::generate().identity();
        let hex = member_to_hex(&alice.id());
        assert_eq!(hex.len(), 64);
        assert_eq!(member_from_hex(&hex).unwrap(), alice.id());
        assert!(member_from_hex("nope").is_err());
    }
}

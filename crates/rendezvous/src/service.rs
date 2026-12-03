//! The service's use cases: publish one's routes, look up a member's routes.
//!
//! All the policy (authentication, replay, quotas, rate limiting, admission) lives here, with no
//! network or disk: directly testable. The HTTP layer only transports.

use std::{
    collections::HashSet,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use amana_identity::MemberId;
use amana_rendezvous_proto::{
    member_from_hex, open, ApiError, Envelope, ErrorCode, LookupRequest, LookupResponse, Op,
    ProtoError, PublishRequest, PublishResponse, Verified, MAX_DEVICES, ROUTE_TTL_SECS,
};
use amana_shared_kernel::Clock;

use crate::{
    limits::{NonceCache, RateLimiter},
    store::{Store, StoreError},
};

#[derive(Clone, Debug)]
pub struct Config {
    /// Maximum number of known members.
    pub max_members: usize,
    /// Requests per minute per member.
    pub member_rate_per_minute: usize,
    /// Requests per minute per IP address (even before verifying the signature).
    pub ip_rate_per_minute: usize,
    /// If present, only these members are admitted (private server, e.g. a family's).
    pub allow: Option<HashSet<MemberId>>,
    /// A member silent for longer than this is forgotten.
    pub forget_after: Duration,
    /// A lookup is reserved to members that published their own routes on this server (the
    /// default for a central service). A node serving the directory among many others cannot ask
    /// that of a visitor, whose own routes live on other nodes: it turns this off and relies on
    /// the signature and on its rate limits.
    pub require_known: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_members: 10_000,
            member_rate_per_minute: 30,
            ip_rate_per_minute: 120,
            allow: None,
            forget_after: Duration::from_secs(30 * 24 * 3600),
            require_known: true,
        }
    }
}

pub struct Service {
    store: Box<dyn Store>,
    clock: Arc<dyn Clock>,
    config: Config,
    nonces: Mutex<NonceCache>,
    by_member: Mutex<RateLimiter<[u8; 32]>>,
    by_ip: Mutex<RateLimiter<IpAddr>>,
}

fn error(code: ErrorCode, message: impl Into<String>) -> ApiError {
    ApiError {
        code,
        message: message.into(),
    }
}

fn from_proto(e: ProtoError) -> ApiError {
    match e {
        ProtoError::Malformed(_) | ProtoError::InvalidRoute(_) => {
            error(ErrorCode::Invalid, e.to_string())
        }
        ProtoError::ClockSkew | ProtoError::BadSignature => {
            error(ErrorCode::Unauthorized, e.to_string())
        }
    }
}

fn from_store(e: StoreError) -> ApiError {
    match e {
        StoreError::Full | StoreError::TooManyDevices => {
            error(ErrorCode::QuotaExceeded, e.to_string())
        }
        // The detail stays in the logs, not with the client.
        StoreError::Backend(detail) => {
            tracing::error!("storage: {detail}");
            error(ErrorCode::Internal, "internal error")
        }
    }
}

impl Service {
    pub fn new(store: Box<dyn Store>, clock: Arc<dyn Clock>, config: Config) -> Self {
        let window = Duration::from_secs(60);
        Self {
            nonces: Mutex::new(NonceCache::new(
                Duration::from_secs(2 * amana_rendezvous_proto::MAX_CLOCK_SKEW_SECS + 60),
                200_000,
            )),
            by_member: Mutex::new(RateLimiter::new(
                config.member_rate_per_minute,
                window,
                100_000,
            )),
            by_ip: Mutex::new(RateLimiter::new(config.ip_rate_per_minute, window, 100_000)),
            store,
            clock,
            config,
        }
    }

    /// Per-IP-address limit. Called by the HTTP layer **before** reading the body, so that even
    /// malformed requests count.
    pub fn check_ip(&self, ip: IpAddr) -> Result<(), ApiError> {
        let now = self.clock.now();
        if self.by_ip.lock().expect("lock").allow(&ip, now.as_secs()) {
            Ok(())
        } else {
            Err(error(ErrorCode::RateLimited, "too many requests"))
        }
    }

    /// Common checks, from cheapest to most expensive.
    fn gate(&self, env: &Envelope, op: Op, ip: Option<IpAddr>) -> Result<Verified, ApiError> {
        let now = self.clock.now();
        if let Some(ip) = ip {
            self.check_ip(ip)?;
        }
        let verified = open(env, op, now).map_err(from_proto)?;
        if let Some(allow) = &self.config.allow {
            if !allow.contains(&verified.member) {
                return Err(error(
                    ErrorCode::Forbidden,
                    "member not admitted on this server",
                ));
            }
        }
        let member_bytes = *verified.member.verifying_key().as_bytes();
        if !self
            .nonces
            .lock()
            .expect("lock")
            .insert(member_bytes, verified.nonce, now.as_secs())
        {
            return Err(error(
                ErrorCode::Unauthorized,
                "request already received (replay)",
            ));
        }
        if !self
            .by_member
            .lock()
            .expect("lock")
            .allow(&member_bytes, now.as_secs())
        {
            return Err(error(ErrorCode::RateLimited, "too many requests"));
        }
        Ok(verified)
    }

    /// Publishes the routes of some of a member's devices (the other devices are left untouched;
    /// a route that is not republished expires on its own).
    pub fn publish(&self, env: &Envelope, ip: Option<IpAddr>) -> Result<PublishResponse, ApiError> {
        let verified = self.gate(env, Op::Publish, ip)?;
        let request: PublishRequest = verified.decode().map_err(from_proto)?;
        if request.routes.is_empty() || request.routes.len() > MAX_DEVICES {
            return Err(error(
                ErrorCode::Invalid,
                format!("between 1 and {MAX_DEVICES} devices"),
            ));
        }
        let now = self.clock.now();
        let mut devices = HashSet::new();
        for route in &request.routes {
            route.validate(&verified.member, now).map_err(from_proto)?;
            if !devices.insert(route.cert.body.device) {
                return Err(error(ErrorCode::Invalid, "duplicate device"));
            }
        }
        self.store
            .upsert_routes(
                &verified.member,
                &request.routes,
                now.as_secs(),
                now.as_secs() + ROUTE_TTL_SECS,
                self.config.max_members,
                MAX_DEVICES,
            )
            .map_err(from_store)?;
        Ok(PublishResponse {
            accepted: request.routes.len(),
            ttl_secs: ROUTE_TTL_SECS,
        })
    }

    /// Looks up a member's routes. Reserved to members known to the server: the directory is not
    /// open to anyone (it gives out IP addresses).
    pub fn lookup(&self, env: &Envelope, ip: Option<IpAddr>) -> Result<LookupResponse, ApiError> {
        let verified = self.gate(env, Op::Lookup, ip)?;
        if self.config.require_known
            && !self.store.is_known(&verified.member).map_err(from_store)?
        {
            return Err(error(ErrorCode::Forbidden, "publish your own routes first"));
        }
        let request: LookupRequest = verified.decode().map_err(from_proto)?;
        let target = member_from_hex(&request.member).map_err(from_proto)?;
        let routes = self
            .store
            .routes_of(&target, self.clock.now().as_secs())
            .map_err(from_store)?;
        Ok(LookupResponse { routes })
    }

    /// Periodic maintenance: expired routes, forgotten members.
    pub fn purge(&self) -> usize {
        let now = self.clock.now().as_secs();
        let forget_before = now.saturating_sub(self.config.forget_after.as_secs());
        self.store.purge(now, forget_before).unwrap_or(0)
    }

    /// (known members, valid routes)
    pub fn stats(&self) -> (usize, usize) {
        self.store
            .counts(self.clock.now().as_secs())
            .unwrap_or((0, 0))
    }
}

//! Le cas d'usage du service: publier ses routes, chercher celles d'un membre.
//!
//! Toute la politique (authentification, rejeu, quotas, limitation de débit, admission) est ici,
//! sans réseau ni disque: testable directement. La couche HTTP ne fait que transporter.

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
    /// Membres connus au plus.
    pub max_members: usize,
    /// Requêtes par minute et par membre.
    pub member_rate_per_minute: usize,
    /// Requêtes par minute et par adresse IP (avant même de vérifier la signature).
    pub ip_rate_per_minute: usize,
    /// Si présent, seuls ces membres sont admis (serveur privé, par exemple celui d'une famille).
    pub allow: Option<HashSet<MemberId>>,
    /// Un membre silencieux depuis plus longtemps est oublié.
    pub forget_after: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_members: 10_000,
            member_rate_per_minute: 30,
            ip_rate_per_minute: 120,
            allow: None,
            forget_after: Duration::from_secs(30 * 24 * 3600),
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
        // Le détail reste dans les journaux, pas chez le client.
        StoreError::Backend(detail) => {
            tracing::error!("stockage: {detail}");
            error(ErrorCode::Internal, "erreur interne")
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

    /// Limite par adresse IP. Appelée par la couche HTTP **avant** de lire le corps, pour que même
    /// les requêtes mal formées comptent.
    pub fn check_ip(&self, ip: IpAddr) -> Result<(), ApiError> {
        let now = self.clock.now();
        if self.by_ip.lock().expect("verrou").allow(&ip, now.as_secs()) {
            Ok(())
        } else {
            Err(error(ErrorCode::RateLimited, "trop de requêtes"))
        }
    }

    /// Contrôles communs, dans l'ordre du moins coûteux au plus coûteux.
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
                    "membre non admis sur ce serveur",
                ));
            }
        }
        let member_bytes = *verified.member.verifying_key().as_bytes();
        if !self
            .nonces
            .lock()
            .expect("verrou")
            .insert(member_bytes, verified.nonce, now.as_secs())
        {
            return Err(error(ErrorCode::Unauthorized, "requête déjà reçue (rejeu)"));
        }
        if !self
            .by_member
            .lock()
            .expect("verrou")
            .allow(&member_bytes, now.as_secs())
        {
            return Err(error(ErrorCode::RateLimited, "trop de requêtes"));
        }
        Ok(verified)
    }

    /// Publie les routes de certains appareils d'un membre (les autres appareils ne sont pas
    /// touchés; une route non republiée expire d'elle-même).
    pub fn publish(&self, env: &Envelope, ip: Option<IpAddr>) -> Result<PublishResponse, ApiError> {
        let verified = self.gate(env, Op::Publish, ip)?;
        let request: PublishRequest = verified.decode().map_err(from_proto)?;
        if request.routes.is_empty() || request.routes.len() > MAX_DEVICES {
            return Err(error(
                ErrorCode::Invalid,
                format!("entre 1 et {MAX_DEVICES} appareils"),
            ));
        }
        let now = self.clock.now();
        let mut devices = HashSet::new();
        for route in &request.routes {
            route.validate(&verified.member, now).map_err(from_proto)?;
            if !devices.insert(route.cert.body.device) {
                return Err(error(ErrorCode::Invalid, "appareil en double"));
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

    /// Cherche les routes d'un membre. Réservé aux membres connus du serveur: l'annuaire n'est pas
    /// ouvert au premier venu (il donne des adresses IP).
    pub fn lookup(&self, env: &Envelope, ip: Option<IpAddr>) -> Result<LookupResponse, ApiError> {
        let verified = self.gate(env, Op::Lookup, ip)?;
        if !self.store.is_known(&verified.member).map_err(from_store)? {
            return Err(error(
                ErrorCode::Forbidden,
                "publiez d'abord vos propres routes",
            ));
        }
        let request: LookupRequest = verified.decode().map_err(from_proto)?;
        let target = member_from_hex(&request.member).map_err(from_proto)?;
        let routes = self
            .store
            .routes_of(&target, self.clock.now().as_secs())
            .map_err(from_store)?;
        Ok(LookupResponse { routes })
    }

    /// Entretien périodique: routes expirées, membres oubliés.
    pub fn purge(&self) -> usize {
        let now = self.clock.now().as_secs();
        let forget_before = now.saturating_sub(self.config.forget_after.as_secs());
        self.store.purge(now, forget_before).unwrap_or(0)
    }

    /// (membres connus, routes valides)
    pub fn stats(&self) -> (usize, usize) {
        self.store
            .counts(self.clock.now().as_secs())
            .unwrap_or((0, 0))
    }
}

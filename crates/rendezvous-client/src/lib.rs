//! Client du service de rendez-vous (synchrone: le nœud pilote ses propres tâches).
//!
//! Le client **ne fait confiance à rien** de ce que le serveur renvoie: chaque route reçue est
//! revalidée (certificat d'appareil signé par le membre cherché), et celles qui ne le sont pas
//! sont écartées. Un serveur peut donc refuser de répondre ou fournir de mauvaises adresses, pas
//! faire passer un appareil pour un autre.

use std::time::Duration;

use amana_crypto::random_bytes;
use amana_identity::{MemberId, MemberIdentity};
use amana_rendezvous_proto::{
    member_to_hex, seal, ApiError, LookupRequest, LookupResponse, Op, PublishRequest,
    PublishResponse, Route,
};
use amana_shared_kernel::Timestamp;
use serde::de::DeserializeOwned;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// Le serveur est injoignable ou n'a pas répondu à temps.
    #[error("service de rendez-vous injoignable: {0}")]
    Network(String),
    /// Le serveur a refusé la requête.
    #[error("refusé par le service ({:?}): {}", .0.code, .0.message)]
    Api(ApiError),
    /// Réponse incompréhensible.
    #[error("réponse invalide du service: {0}")]
    Protocol(String),
}

pub struct Client {
    base: String,
    agent: ureq::Agent,
}

impl Client {
    /// `base`: `https://rendezvous.exemple.org` (ou `http://127.0.0.1:8080` en local).
    pub fn new(base: &str) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            // Les erreurs HTTP portent un corps JSON qu'on veut lire.
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            base: base.trim_end_matches('/').to_string(),
            agent,
        }
    }

    fn call<T: DeserializeOwned>(
        &self,
        identity: &MemberIdentity,
        op: Op,
        request: &impl serde::Serialize,
        now: Timestamp,
    ) -> Result<T, ClientError> {
        let envelope = seal(identity, op, request, now, random_bytes::<16>());
        let mut response = self
            .agent
            .post(&format!("{}{}", self.base, op.path()))
            .send_json(&envelope)
            .map_err(|e| ClientError::Network(e.to_string()))?;
        if response.status().is_success() {
            return response
                .body_mut()
                .read_json()
                .map_err(|e| ClientError::Protocol(e.to_string()));
        }
        match response.body_mut().read_json::<ApiError>() {
            Ok(api) => Err(ClientError::Api(api)),
            Err(_) => Err(ClientError::Protocol(format!(
                "HTTP {} sans détail",
                response.status()
            ))),
        }
    }

    /// Publie la route de certains appareils de ce membre (les autres appareils ne sont pas
    /// touchés; une route non republiée expire d'elle-même).
    pub fn publish(
        &self,
        identity: &MemberIdentity,
        routes: Vec<Route>,
        now: Timestamp,
    ) -> Result<PublishResponse, ClientError> {
        self.call(identity, Op::Publish, &PublishRequest { routes }, now)
    }

    /// Cherche les routes d'un membre. Seules celles dont le certificat est valide et signé par ce
    /// membre sont renvoyées.
    pub fn lookup(
        &self,
        identity: &MemberIdentity,
        member: &MemberId,
        now: Timestamp,
    ) -> Result<Vec<Route>, ClientError> {
        let response: LookupResponse = self.call(
            identity,
            Op::Lookup,
            &LookupRequest {
                member: member_to_hex(member),
            },
            now,
        )?;
        Ok(response
            .routes
            .into_iter()
            .filter(|r| r.validate(member, now).is_ok())
            .collect())
    }
}

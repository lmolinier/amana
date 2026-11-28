//! Rendezvous service client (synchronous: the node drives its own tasks).
//!
//! The client **trusts nothing** the server returns: every route received is re-validated
//! (device certificate signed by the member being looked up), and those that fail are discarded.
//! A server can therefore refuse to answer or supply wrong addresses, but not make one device
//! pass for another.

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
    /// The server is unreachable or did not answer in time.
    #[error("rendezvous service unreachable: {0}")]
    Network(String),
    /// The server refused the request.
    #[error("refused by the service ({:?}): {}", .0.code, .0.message)]
    Api(ApiError),
    /// Unintelligible response.
    #[error("invalid response from the service: {0}")]
    Protocol(String),
}

pub struct Client {
    base: String,
    agent: ureq::Agent,
}

impl Client {
    /// `base`: `https://rendezvous.example.org` (or `http://127.0.0.1:8080` locally).
    pub fn new(base: &str) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            // HTTP errors carry a JSON body that we want to read.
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
                "HTTP {} without detail",
                response.status()
            ))),
        }
    }

    /// Publishes the route of some of this member's devices (the other devices are left
    /// untouched; a route that is not republished expires on its own).
    pub fn publish(
        &self,
        identity: &MemberIdentity,
        routes: Vec<Route>,
        now: Timestamp,
    ) -> Result<PublishResponse, ClientError> {
        self.call(identity, Op::Publish, &PublishRequest { routes }, now)
    }

    /// Looks up a member's routes. Only those whose certificate is valid and signed by that member
    /// are returned.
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

//! HTTP transport of the service (axum). No policy here: we decode, call the service, and
//! translate the error into an HTTP status code.

use std::{net::SocketAddr, sync::Arc};

use amana_rendezvous_proto::{ApiError, Envelope, ErrorCode, MAX_BODY_BYTES};
use axum::{
    extract::{ConnectInfo, DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};

use crate::service::Service;

#[derive(Clone)]
pub struct AppState {
    pub service: Arc<Service>,
    /// Behind a reverse proxy: the client's address is in `X-Forwarded-For`. Enable only if the
    /// server is reachable solely through that proxy (otherwise anyone can spoof an address and
    /// bypass rate limiting).
    pub trust_proxy: bool,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/routes/publish", post(publish))
        .route("/v1/routes/lookup", post(lookup))
        // Three times the useful size: the envelope is JSON with base64.
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES * 3))
        // Per-address limit: before the body is read, so also for malformed requests.
        .layer(middleware::from_fn_with_state(state.clone(), limit_by_ip))
        .with_state(state)
}

fn client_ip(state: &AppState, peer: SocketAddr, headers: &HeaderMap) -> std::net::IpAddr {
    if state.trust_proxy {
        if let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next_back()) // last hop: the one OUR proxy saw
            .and_then(|v| v.trim().parse().ok())
        {
            return ip;
        }
    }
    peer.ip()
}

async fn limit_by_ip(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let ip = client_ip(&state, peer, request.headers());
    match state.service.check_ip(ip) {
        Ok(()) => next.run(request).await,
        Err(e) => Failure(e).into_response(),
    }
}

struct Failure(ApiError);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let status = match self.0.code {
            ErrorCode::Invalid => StatusCode::BAD_REQUEST,
            ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
            ErrorCode::Forbidden => StatusCode::FORBIDDEN,
            ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::QuotaExceeded => StatusCode::INSUFFICIENT_STORAGE,
            ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(self.0)).into_response()
    }
}

async fn publish(
    State(state): State<AppState>,
    Json(envelope): Json<Envelope>,
) -> Result<Response, Failure> {
    // The address has already been counted by `limit_by_ip`.
    let service = state.service.clone();
    let result = tokio::task::spawn_blocking(move || service.publish(&envelope, None))
        .await
        .map_err(|_| internal())?;
    result.map(|r| Json(r).into_response()).map_err(Failure)
}

async fn lookup(
    State(state): State<AppState>,
    Json(envelope): Json<Envelope>,
) -> Result<Response, Failure> {
    // The address has already been counted by `limit_by_ip`.
    let service = state.service.clone();
    let result = tokio::task::spawn_blocking(move || service.lookup(&envelope, None))
        .await
        .map_err(|_| internal())?;
    result.map(|r| Json(r).into_response()).map_err(Failure)
}

fn internal() -> Failure {
    Failure(ApiError {
        code: ErrorCode::Internal,
        message: "internal error".into(),
    })
}

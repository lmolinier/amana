//! Transport HTTP du service (axum). Aucune politique ici: on décode, on appelle le service, on
//! traduit l'erreur en code HTTP.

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
    /// Derrière un proxy inverse: l'adresse du client est dans `X-Forwarded-For`. À n'activer que
    /// si le serveur n'est joignable que par ce proxy (sinon n'importe qui peut usurper une
    /// adresse et contourner la limitation de débit).
    pub trust_proxy: bool,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/routes/publish", post(publish))
        .route("/v1/routes/lookup", post(lookup))
        // Trois fois la taille utile: l'enveloppe est du JSON avec du base64.
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES * 3))
        // Limite par adresse: avant la lecture du corps, donc aussi pour les requêtes mal formées.
        .layer(middleware::from_fn_with_state(state.clone(), limit_by_ip))
        .with_state(state)
}

fn client_ip(state: &AppState, peer: SocketAddr, headers: &HeaderMap) -> std::net::IpAddr {
    if state.trust_proxy {
        if let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next_back()) // dernier saut: celui que NOTRE proxy a vu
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
    // L'adresse a déjà été comptée par `limit_by_ip`.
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
    // L'adresse a déjà été comptée par `limit_by_ip`.
    let service = state.service.clone();
    let result = tokio::task::spawn_blocking(move || service.lookup(&envelope, None))
        .await
        .map_err(|_| internal())?;
    result.map(|r| Json(r).into_response()).map_err(Failure)
}

fn internal() -> Failure {
    Failure(ApiError {
        code: ErrorCode::Internal,
        message: "erreur interne".into(),
    })
}

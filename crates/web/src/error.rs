//! Errors of the API and the way to run node calls off the async threads.

use super::*;

// ----- Errors ----------------------------------------------------------------------------------

pub(crate) struct ApiError {
    pub(crate) status: StatusCode,
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    pub(crate) fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
    }
}

impl From<NodeError> for ApiError {
    fn from(error: NodeError) -> Self {
        let status = match error.code() {
            "wrong_passphrase" => StatusCode::UNAUTHORIZED,
            "forbidden" => StatusCode::FORBIDDEN,
            "not_found" => StatusCode::NOT_FOUND,
            "exists" | "conflict" => StatusCode::CONFLICT,
            "invalid" => StatusCode::BAD_REQUEST,
            "quota" => StatusCode::INSUFFICIENT_STORAGE,
            "account_locked" => StatusCode::LOCKED,
            "network" => StatusCode::BAD_GATEWAY,
            "unavailable" => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, error.code(), error.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "error": self.code, "message": self.message })),
        )
            .into_response()
    }
}

pub(crate) type ApiResult<T> = Result<Json<T>, ApiError>;

/// How many node calls the web interface runs at once. Each one is a thread, and on a small machine
/// with a slow disk a page that asks for dozens of things must queue, not open dozens of threads.
const MAX_CALLS: usize = 8;
static CALLS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_CALLS);

/// Runs blocking node work on a plain thread, outside the async runtime, a few at a time.
pub(crate) async fn on_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    let permit = CALLS.acquire().await.map_err(|_| ApiError::internal())?;
    let (tx, rx) = oneshot::channel();
    // A thread that cannot be started (no memory left) is an answer, not a panic.
    std::thread::Builder::new()
        .name("amana-web-call".into())
        .spawn(move || {
            let _permit = permit;
            let _ = tx.send(work());
        })
        .map_err(|e| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                e.to_string(),
            )
        })?;
    rx.await.map_err(|_| ApiError::internal())
}

/// Like [`on_thread`], for work that returns a node result.
pub(crate) async fn node_call<T: Serialize + Send + 'static>(
    work: impl FnOnce() -> Result<T, NodeError> + Send + 'static,
) -> ApiResult<T> {
    Ok(Json(on_thread(work).await??))
}

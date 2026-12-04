//! Web interface of the daemon.
//!
//! One page, served by `amanad --web <address>`, where a person signs in with their account name
//! and passphrase, registers the devices (CLI, phone…) that act for the same account, browses and
//! edits their spaces, and manages what they share and how it is replicated.
//!
//! Everything goes through the [`Node`] API, the same one the CLI and the remote channel use: the
//! web server holds no key and has no authority of its own. A session belongs to one account
//! (`admin` is the daemon's own node); it is a random token in an `HttpOnly`, `SameSite=Strict`
//! cookie, and every request that changes something must repeat the session's CSRF token.
//!
//! The page is a Vue application (`ui/`, built with Vite into `dist/`, which is committed so that
//! building the daemon needs no Node.js; `npm run build` in `ui/` refreshes it).
//!
//! The server speaks plain HTTP: bind it to a loopback address, or put a reverse proxy that
//! terminates TLS in front of it.

use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use amana_node::{
    AuditReport, EnrollInfo, EnrollmentInfo, NetInfo, Node, NodeError, RemoteClientInfo,
    ADMIN_ACCOUNT, DEFAULT_AUDIT_SAMPLE,
};
use axum::{
    body::Body,
    extract::{ConnectInfo, FromRequestParts, Query, State},
    http::{header, request::Parts, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use bytes::Bytes;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

const COOKIE: &str = "web_session";
const CSRF_HEADER: &str = "x-csrf-token";
/// A session ends after this much inactivity.
const SESSION_IDLE: Duration = Duration::from_secs(8 * 3600);
/// Failed sign-ins tolerated, per account and per address, within the window.
/// Most keys (account names, addresses) whose failed logins are remembered at once.
const MAX_TRACKED_KEYS: usize = 10_000;
const MAX_ATTEMPTS: usize = 8;

const ATTEMPT_WINDOW: Duration = Duration::from_secs(600);
const MAX_SESSIONS: usize = 256;

const INDEX_HTML: &str = include_str!("../dist/index.html");
const APP_JS: &str = include_str!("../dist/app.js");
const APP_CSS: &str = include_str!("../dist/app.css");

/// The brand files, from the kit (`assets/brand/web`, copied by the build into `dist`).
const BRAND_FILES: [(&str, &str, &[u8]); 10] = [
    (
        "/favicon.svg",
        "image/svg+xml",
        include_bytes!("../dist/favicon.svg"),
    ),
    (
        "/favicon.ico",
        "image/x-icon",
        include_bytes!("../dist/favicon.ico"),
    ),
    (
        "/apple-touch-icon.png",
        "image/png",
        include_bytes!("../dist/apple-touch-icon.png"),
    ),
    (
        "/icon-192.png",
        "image/png",
        include_bytes!("../dist/icon-192.png"),
    ),
    (
        "/icon-512.png",
        "image/png",
        include_bytes!("../dist/icon-512.png"),
    ),
    (
        "/icon-maskable-512.png",
        "image/png",
        include_bytes!("../dist/icon-maskable-512.png"),
    ),
    (
        "/site.webmanifest",
        "application/manifest+json",
        include_bytes!("../dist/site.webmanifest"),
    ),
    (
        "/logo-horizontal-light.svg",
        "image/svg+xml",
        include_bytes!("../dist/logo-horizontal-light.svg"),
    ),
    (
        "/logo-horizontal-dark.svg",
        "image/svg+xml",
        include_bytes!("../dist/logo-horizontal-dark.svg"),
    ),
    (
        "/outfit-600.woff2",
        "font/woff2",
        include_bytes!("../dist/outfit-600.woff2"),
    ),
];

/// Serves the web interface on `listener` until `shutdown` becomes true.
///
/// Blocks: run it on a thread of its own. It builds its own async runtime, and runs every node
/// operation on a plain thread (the node's network calls must not run inside a runtime).
pub fn serve(admin: Arc<Node>, listener: TcpListener, shutdown: Arc<AtomicBool>) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("amana-web")
        .build()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let app = router(Arc::new(App::new(admin)));
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            while !shutdown.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
    })
}

// ----- State -----------------------------------------------------------------------------------

/// The address a request comes from. Behind the reverse proxy of the documentation (on the same
/// machine), every connection comes from the proxy: the address it appends to `X-Forwarded-For` is
/// then the client's, and the last one is the proxy's own entry (what a client sent before it is
/// not to be believed). From anywhere else the header is ignored.
fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> std::net::IpAddr {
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
struct Attempts(Mutex<HashMap<String, Vec<Instant>>>);

impl Attempts {
    fn blocked(&self, key: &str) -> bool {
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

    fn fail(&self, key: &str) {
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

struct App {
    admin: Arc<Node>,
    sessions: Mutex<HashMap<String, Session>>,
    attempts: Attempts,
    /// Last audit of each account, to show the state of replication without redoing it.
    audits: Mutex<HashMap<String, (u64, AuditReport)>>,
}

struct Session {
    account: String,
    csrf: String,
    last_seen: Instant,
}

impl App {
    fn new(admin: Arc<Node>) -> Self {
        Self {
            admin,
            sessions: Mutex::default(),
            attempts: Attempts::default(),
            audits: Mutex::default(),
        }
    }

    fn throttle(&self, key: &str) -> Result<(), ApiError> {
        if self.attempts.blocked(key) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_attempts",
                "too many failed attempts: wait a few minutes",
            ));
        }
        Ok(())
    }

    fn failed(&self, key: &str) {
        self.attempts.fail(key);
    }

    fn open_session(&self, account: &str) -> (String, String) {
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

type Shared = Arc<App>;

// ----- Errors ----------------------------------------------------------------------------------

struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn internal() -> Self {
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

type ApiResult<T> = Result<Json<T>, ApiError>;

/// Runs blocking node work on a plain thread, outside the async runtime.
async fn on_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.await.map_err(|_| ApiError::internal())
}

/// Like [`on_thread`], for work that returns a node result.
async fn node_call<T: Serialize + Send + 'static>(
    work: impl FnOnce() -> Result<T, NodeError> + Send + 'static,
) -> ApiResult<T> {
    Ok(Json(on_thread(work).await??))
}

// ----- Authentication --------------------------------------------------------------------------

/// A signed-in request: whose account, and which node serves it.
struct Ctx {
    app: Shared,
    account: String,
    node: Arc<Node>,
    csrf: String,
}

fn cookie_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_string())
}

/// A browser sends `Origin` on cross-site and on state-changing requests: it must be this very
/// host (this also stops DNS-rebinding pages from driving the interface).
fn origin_is_ours(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let origin = origin.to_str().ok().and_then(|o| o.split_once("://"));
    match (origin, host) {
        (Some((_, origin_host)), Some(host)) => origin_host == host,
        _ => false,
    }
}

impl FromRequestParts<Shared> for Ctx {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &Shared) -> Result<Self, ApiError> {
        let unauthorized =
            || ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
        if !origin_is_ours(&parts.headers) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "request from another origin",
            ));
        }
        let token = cookie_of(&parts.headers).ok_or_else(unauthorized)?;
        let (account, csrf) = {
            let mut sessions = app.sessions.lock().expect("sessions lock");
            let session = sessions.get_mut(&token).ok_or_else(unauthorized)?;
            if session.last_seen.elapsed() >= SESSION_IDLE {
                sessions.remove(&token);
                return Err(unauthorized());
            }
            session.last_seen = Instant::now();
            (session.account.clone(), session.csrf.clone())
        };
        let safe = matches!(parts.method, Method::GET | Method::HEAD);
        if !safe
            && parts.headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok()) != Some(csrf.as_str())
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "csrf",
                "missing or wrong CSRF token",
            ));
        }
        let node = app.admin.account_node(&account).ok_or_else(|| {
            ApiError::new(
                StatusCode::LOCKED,
                "account_locked",
                format!("the account {account} is locked: sign in again to unlock it"),
            )
        })?;
        Ok(Ctx {
            app: app.clone(),
            account,
            node,
            csrf,
        })
    }
}

impl Ctx {
    fn is_admin(&self) -> bool {
        self.account == ADMIN_ACCOUNT
    }

    fn require_admin(&self) -> Result<(), ApiError> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "reserved to the administrator",
            ))
        }
    }
}

// ----- Router ----------------------------------------------------------------------------------

fn router(app: Shared) -> Router {
    let mut router = Router::new();
    for (path, content_type, bytes) in BRAND_FILES {
        router = router.route(
            path,
            get(move || async move {
                (
                    [
                        (header::CONTENT_TYPE, content_type),
                        (header::CACHE_CONTROL, "public, max-age=3600"),
                    ],
                    bytes,
                )
            }),
        );
    }
    router
        .route("/", get(index))
        .route(
            "/app.js",
            get(|| async { asset(APP_JS, "text/javascript") }),
        )
        .route("/app.css", get(|| async { asset(APP_CSS, "text/css") }))
        .route("/api/session", get(session_info))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/register", post(register))
        .route("/api/overview", get(overview))
        .route("/api/devices", get(devices).post(add_device))
        .route("/api/devices/{prefix}", delete(remove_device))
        .route("/api/spaces", get(spaces).post(create_space))
        .route("/api/files", get(list_files).delete(remove_file))
        .route("/api/files/mkdir", post(mkdir))
        .route("/api/files/mv", post(mv))
        .route("/api/files/upload", put(upload))
        .route("/api/files/download", get(download))
        .route("/api/photos", get(photos))
        .route("/api/photos/thumbnail", get(photo_thumbnail))
        .route("/api/files/history", get(history))
        .route("/api/shares", get(shares))
        .route("/api/shares/accounts", post(share_with_accounts))
        .route("/api/shares/accounts/remove", post(unshare_accounts))
        .route("/api/shares/member", post(share_with_member))
        .route("/api/shares/revoke", post(revoke_reader))
        .route("/api/sync", post(sync))
        .route("/api/audit", post(audit))
        .route(
            "/api/admin/accounts",
            get(admin_accounts).post(admin_create_account),
        )
        .with_state(app)
}

fn asset(body: &'static str, content_type: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

async fn index() -> Response {
    let mut response = asset(INDEX_HTML, "text/html; charset=utf-8");
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
             img-src 'self' data: blob:; font-src 'self'; manifest-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'",
        ),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

// ----- Session ---------------------------------------------------------------------------------

#[derive(Serialize)]
struct SessionInfo {
    account: String,
    admin: bool,
    csrf: String,
}

async fn session_info(ctx: Ctx) -> Json<SessionInfo> {
    Json(SessionInfo {
        admin: ctx.is_admin(),
        account: ctx.account,
        csrf: ctx.csrf,
    })
}

#[derive(Deserialize)]
struct LoginBody {
    account: String,
    passphrase: String,
}

fn secure_cookie(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

async fn login(
    State(app): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Result<Response, ApiError> {
    if !origin_is_ours(&headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "request from another origin",
        ));
    }
    let account = body.account.trim().to_lowercase();
    let keys = [
        format!("account:{account}"),
        format!("addr:{}", client_ip(&headers, peer)),
    ];
    for key in &keys {
        app.throttle(key)?;
    }
    let admin = app.admin.clone();
    let name = account.clone();
    let result = on_thread(move || admin.login(&name, &body.passphrase)).await?;
    if let Err(error) = result {
        if matches!(error, NodeError::WrongPassphrase) {
            for key in &keys {
                app.failed(key);
            }
        }
        return Err(error.into());
    }
    let (token, csrf) = app.open_session(&account);
    let mut cookie = format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/");
    if secure_cookie(&headers) {
        cookie.push_str("; Secure");
    }
    let info = SessionInfo {
        admin: account == ADMIN_ACCOUNT,
        account,
        csrf,
    };
    Ok(([(header::SET_COOKIE, cookie)], Json(info)).into_response())
}

async fn logout(State(app): State<Shared>, headers: HeaderMap) -> Result<Response, ApiError> {
    if !origin_is_ours(&headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "request from another origin",
        ));
    }
    if let Some(token) = cookie_of(&headers) {
        app.sessions.lock().expect("sessions lock").remove(&token);
    }
    let expired = format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    Ok(([(header::SET_COOKIE, expired)], Json(json!({}))).into_response())
}

#[derive(Deserialize)]
struct RegisterBody {
    code: String,
    passphrase: String,
    device_key: String,
    #[serde(default)]
    label: String,
}

/// First contact of a new person: the single-use code the administrator gave them, the
/// passphrase they choose, and the key of their first device.
async fn register(
    State(app): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<RegisterBody>,
) -> ApiResult<EnrollInfo> {
    if !origin_is_ours(&headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "request from another origin",
        ));
    }
    // Guessing a code is limited per address: the key sent in the request is the guesser's to
    // choose, and a limit shared by everybody would let one visitor stop everyone from enrolling.
    let key = format!("register:{}", client_ip(&headers, peer));
    app.throttle(&key)?;
    let admin = app.admin.clone();
    let label = body.label.trim().to_string();
    let info = on_thread(move || {
        let info = admin.account_enroll(&body.device_key, &body.code, &body.passphrase)?;
        // The enrollment authorized the key under the account's name: give it its label.
        if !label.is_empty() {
            if let Some(node) = admin.account_node(&info.account) {
                node.remote_authorize(&body.device_key, &label)?;
            }
        }
        Ok::<_, NodeError>(info)
    })
    .await?;
    let info = info.inspect_err(|_| app.failed(&key))?;
    Ok(Json(info))
}

// ----- Overview --------------------------------------------------------------------------------

#[derive(Serialize)]
struct CommunityView {
    #[serde(flatten)]
    summary: amana_node::CommunitySummary,
    members: Vec<amana_node::MemberDto>,
}

#[derive(Serialize)]
struct Overview {
    account: String,
    admin: bool,
    status: amana_node::StatusInfo,
    usage: amana_node::UsageInfo,
    net: Option<NetInfo>,
    net_error: Option<String>,
    communities: Vec<CommunityView>,
}

async fn overview(ctx: Ctx) -> ApiResult<Overview> {
    let node = ctx.node.clone();
    let account = ctx.account.clone();
    let admin = ctx.is_admin();
    let view = on_thread(move || {
        let (net, net_error) = match node.net_info() {
            Ok(net) => (Some(net), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let communities = node
            .communities()
            .into_iter()
            .map(|summary| {
                let members = node.community_members(&summary.name).unwrap_or_default();
                CommunityView { summary, members }
            })
            .collect();
        Overview {
            account,
            admin,
            status: node.status(),
            usage: node.usage(),
            net,
            net_error,
            communities,
        }
    })
    .await?;
    Ok(Json(view))
}

// ----- Devices ---------------------------------------------------------------------------------

async fn devices(ctx: Ctx) -> Json<Vec<RemoteClientInfo>> {
    Json(ctx.node.remote_clients())
}

#[derive(Deserialize)]
struct DeviceBody {
    key: String,
    label: String,
}

/// Registers a device (its key, shown by `amana remote init` or by the phone app) for this
/// account. A key belongs to one account of the daemon.
async fn add_device(ctx: Ctx, Json(body): Json<DeviceBody>) -> ApiResult<RemoteClientInfo> {
    let admin = ctx.app.admin.clone();
    let node = ctx.node.clone();
    let account = ctx.account.clone();
    node_call(move || {
        let key = body.key.trim().to_lowercase();
        if let Some(owner) = admin.device_owner(&key) {
            if owner != account {
                return Err(NodeError::Invalid(
                    "this device key already belongs to another account".into(),
                ));
            }
        }
        node.remote_authorize(&key, &body.label)
    })
    .await
}

async fn remove_device(
    ctx: Ctx,
    axum::extract::Path(prefix): axum::extract::Path<String>,
) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.remote_revoke(&prefix).map(|()| json!({}))).await
}

// ----- Spaces and files ------------------------------------------------------------------------

async fn spaces(ctx: Ctx) -> Json<Vec<amana_node::SpaceSummary>> {
    Json(ctx.node.spaces())
}

#[derive(Deserialize)]
struct NewSpace {
    name: String,
}

async fn create_space(ctx: Ctx, Json(body): Json<NewSpace>) -> ApiResult<amana_node::SpaceSummary> {
    let node = ctx.node.clone();
    node_call(move || node.create_space(body.name.trim())).await
}

#[derive(Deserialize)]
struct Target {
    space: String,
    #[serde(default)]
    path: String,
}

async fn list_files(ctx: Ctx, Query(t): Query<Target>) -> ApiResult<Vec<amana_node::EntryDto>> {
    let node = ctx.node.clone();
    node_call(move || node.list(&t.space, &t.path)).await
}

async fn photos(ctx: Ctx, Query(t): Query<Target>) -> ApiResult<Vec<amana_photos::Photo>> {
    let node = ctx.node.clone();
    node_call(move || amana_photos::list_photos(&node, &t.space)).await
}

#[derive(Deserialize)]
struct ThumbnailQuery {
    space: String,
    hash: String,
}

/// The thumbnail of a picture, by the hash of its content. Not kept by the browser: the picture
/// is as private as the rest of the space.
async fn photo_thumbnail(ctx: Ctx, Query(q): Query<ThumbnailQuery>) -> Result<Response, ApiError> {
    let node = ctx.node.clone();
    let bytes =
        tokio::task::spawn_blocking(move || amana_photos::read_thumbnail(&node, &q.space, &q.hash))
            .await
            .ok()
            .flatten()
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "not_found", "no thumbnail"))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

async fn history(ctx: Ctx, Query(t): Query<Target>) -> ApiResult<Vec<amana_node::VersionDto>> {
    let node = ctx.node.clone();
    node_call(move || node.history(&t.space)).await
}

async fn remove_file(ctx: Ctx, Query(t): Query<Target>) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.remove(&t.space, &t.path).map(|()| json!({}))).await
}

async fn mkdir(ctx: Ctx, Json(t): Json<Target>) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.make_dir(&t.space, &t.path).map(|()| json!({}))).await
}

#[derive(Deserialize)]
struct Move {
    space: String,
    from: String,
    to: String,
}

async fn mv(ctx: Ctx, Json(m): Json<Move>) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.rename(&m.space, &m.from, &m.to).map(|()| json!({}))).await
}

/// A blocking `Read` over the body of a request, fed by an async task.
struct BodyReader {
    chunks: mpsc::Receiver<io::Result<Bytes>>,
    current: Bytes,
}

impl Read for BodyReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.current.is_empty() {
            match self.chunks.blocking_recv() {
                Some(chunk) => self.current = chunk?,
                None => return Ok(0),
            }
        }
        let n = out.len().min(self.current.len());
        out[..n].copy_from_slice(&self.current.split_to(n));
        Ok(n)
    }
}

async fn upload(
    ctx: Ctx,
    Query(t): Query<Target>,
    body: Body,
) -> ApiResult<amana_node::FileSummary> {
    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(4);
    tokio::spawn(async move {
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            if tx.send(chunk.map_err(io::Error::other)).await.is_err() {
                break;
            }
        }
    });
    let reader = BodyReader {
        chunks: rx,
        current: Bytes::new(),
    };
    let node = ctx.node.clone();
    // Only owned spaces accept writes, so this never waits for the network.
    node_call(move || node.add_file(&t.space, &t.path, reader)).await
}

enum Piece {
    Data(Bytes),
    Failed(ApiError),
}

/// A `Write` that hands what it receives to the response body.
struct BodyWriter(mpsc::Sender<Piece>);

impl Write for BodyWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0
            .blocking_send(Piece::Data(Bytes::copy_from_slice(data)))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "client gone"))?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The name a download is saved under: the last path component, safe in a header.
fn download_name(path: &str) -> String {
    let name: String = path
        .rsplit('/')
        .next()
        .unwrap_or("file")
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '"' | '\\' | ';') {
                '_'
            } else {
                c
            }
        })
        .collect();
    if name.is_empty() {
        "file".into()
    } else {
        name
    }
}

async fn download(ctx: Ctx, Query(t): Query<Target>) -> Result<Response, ApiError> {
    let (tx, mut rx) = mpsc::channel::<Piece>(4);
    let node = ctx.node.clone();
    let (space, path) = (t.space.clone(), t.path.clone());
    std::thread::spawn(move || {
        let mut writer = BodyWriter(tx.clone());
        if let Err(error) = node.read_file(&space, &path, &mut writer) {
            let _ = tx.blocking_send(Piece::Failed(error.into()));
        }
    });
    // The first piece tells whether the file can be read at all: report an error properly
    // instead of a body that stops half-way.
    let first = match rx.recv().await {
        Some(Piece::Failed(error)) => return Err(error),
        Some(Piece::Data(bytes)) => Some(bytes),
        None => None,
    };
    let rest = futures_util::stream::unfold(rx, |mut rx| async move {
        match rx.recv().await {
            Some(Piece::Data(bytes)) => Some((Ok::<_, io::Error>(bytes), rx)),
            Some(Piece::Failed(error)) => Some((Err(io::Error::other(error.message)), rx)),
            None => None,
        }
    });
    let head = futures_util::stream::iter(first.map(Ok::<_, io::Error>));
    let disposition = format!("attachment; filename=\"{}\"", download_name(&t.path));
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        ],
        Body::from_stream(head.chain(rest)),
    )
        .into_response())
}

// ----- Shares ----------------------------------------------------------------------------------

#[derive(Serialize)]
struct SpaceShare {
    #[serde(flatten)]
    space: amana_node::SpaceSummary,
    /// Who can read it (own spaces only).
    readers: Vec<amana_node::ReaderInfo>,
    /// Reliable hosts holding it, from the last audit.
    copies: Option<amana_node::SpaceCopies>,
}

#[derive(Serialize)]
struct AccountName {
    name: String,
    state: String,
}

#[derive(Serialize)]
struct SharesView {
    spaces: Vec<SpaceShare>,
    /// Other accounts of this daemon, to share with.
    accounts: Vec<AccountName>,
    /// When the last audit ran (Unix seconds), and what it found.
    audited_at: Option<u64>,
    audit: Option<AuditReport>,
    replication_wanted: usize,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

async fn shares(ctx: Ctx) -> ApiResult<SharesView> {
    let node = ctx.node.clone();
    let admin = ctx.app.admin.clone();
    let account = ctx.account.clone();
    let last = ctx
        .app
        .audits
        .lock()
        .expect("audits lock")
        .get(&account)
        .cloned();
    let view = on_thread(move || {
        let spaces = node
            .spaces()
            .into_iter()
            .map(|space| {
                let readers = if space.owned {
                    node.family_readers(&account, &space.name)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let copies = last.as_ref().and_then(|(_, report)| {
                    report
                        .spaces
                        .iter()
                        .find(|c| c.space == space.name)
                        .cloned()
                });
                SpaceShare {
                    space,
                    readers,
                    copies,
                }
            })
            .collect();
        let accounts = admin
            .accounts_info()
            .map(|info| {
                info.accounts
                    .into_iter()
                    .filter(|a| a.name != account && a.state != "pending")
                    .map(|a| AccountName {
                        name: a.name,
                        state: a.state,
                    })
                    .chain((account != ADMIN_ACCOUNT).then(|| AccountName {
                        name: ADMIN_ACCOUNT.into(),
                        state: "open".into(),
                    }))
                    .collect()
            })
            .unwrap_or_default();
        SharesView {
            spaces,
            accounts,
            audited_at: last.as_ref().map(|(at, _)| *at),
            audit: last.map(|(_, report)| report),
            replication_wanted: node.replication_factor(),
        }
    })
    .await?;
    Ok(Json(view))
}

#[derive(Deserialize)]
struct ShareBody {
    space: String,
    accounts: Vec<String>,
    #[serde(default)]
    history: bool,
}

async fn share_with_accounts(
    ctx: Ctx,
    Json(b): Json<ShareBody>,
) -> ApiResult<amana_node::ShareReport> {
    let (node, owner) = (ctx.app.admin.clone(), ctx.account.clone());
    node_call(move || node.family_share(&owner, &b.space, &b.accounts, b.history)).await
}

async fn unshare_accounts(
    ctx: Ctx,
    Json(b): Json<ShareBody>,
) -> ApiResult<amana_node::ShareReport> {
    let (node, owner) = (ctx.app.admin.clone(), ctx.account.clone());
    node_call(move || node.family_unshare(&owner, &b.space, &b.accounts)).await
}

#[derive(Deserialize)]
struct MemberShareBody {
    space: String,
    member_token: String,
    #[serde(default)]
    history: bool,
}

/// Shares with someone outside the daemon: the grant to hand over to them.
async fn share_with_member(
    ctx: Ctx,
    Json(b): Json<MemberShareBody>,
) -> ApiResult<amana_node::ShareInfo> {
    let node = ctx.node.clone();
    node_call(move || node.share_space(&b.space, b.member_token.trim(), b.history)).await
}

#[derive(Deserialize)]
struct RevokeBody {
    space: String,
    member: String,
}

async fn revoke_reader(
    ctx: Ctx,
    Json(b): Json<RevokeBody>,
) -> ApiResult<Vec<amana_node::RegrantDto>> {
    let node = ctx.node.clone();
    node_call(move || node.revoke_reader(&b.space, &b.member)).await
}

async fn sync(ctx: Ctx) -> ApiResult<amana_node::SyncReport> {
    let node = ctx.node.clone();
    node_call(move || node.sync_now()).await
}

async fn audit(ctx: Ctx) -> ApiResult<AuditReport> {
    let node = ctx.node.clone();
    let report = on_thread(move || node.audit_now(DEFAULT_AUDIT_SAMPLE)).await??;
    ctx.app
        .audits
        .lock()
        .expect("audits lock")
        .insert(ctx.account, (now_secs(), report.clone()));
    Ok(Json(report))
}

// ----- Administration --------------------------------------------------------------------------

async fn admin_accounts(ctx: Ctx) -> ApiResult<Vec<amana_node::AccountInfo>> {
    ctx.require_admin()?;
    let node = ctx.node.clone();
    node_call(move || node.accounts_info().map(|info| info.accounts)).await
}

#[derive(Deserialize)]
struct NewAccount {
    name: String,
}

/// Reserves an account and returns the enrollment token to hand to its future owner.
async fn admin_create_account(ctx: Ctx, Json(b): Json<NewAccount>) -> ApiResult<EnrollmentInfo> {
    ctx.require_admin()?;
    let node = ctx.node.clone();
    node_call(move || node.account_create(b.name.trim(), None, None)).await
}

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

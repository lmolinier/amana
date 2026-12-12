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
        // Thumbnails are read on blocking threads, each one waiting for the disk: a gallery that
        // asks for hundreds at once must queue.
        .max_blocking_threads(8)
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

mod admin;
mod auth;
mod error;
mod files;
mod maintenance;
mod shares;
mod state;

use admin::*;
use auth::*;
use error::*;
use files::*;
use maintenance::*;
use shares::*;
use state::*;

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
        .route("/.well-known/amana", get(well_known))
        .route("/api/session", get(session_info))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/register", post(register))
        .route("/api/overview", get(overview))
        .route("/api/devices", get(devices).post(add_device))
        .route("/api/devices/pair", post(pair_device))
        .route("/api/devices/{prefix}", delete(remove_device))
        .route(
            "/api/devices/{prefix}/unlock-key",
            delete(remove_unlock_key),
        )
        .route("/api/spaces", get(spaces).post(create_space))
        .route("/api/files", get(list_files).delete(remove_file))
        .route("/api/files/mkdir", post(mkdir))
        .route("/api/files/mv", post(mv))
        .route("/api/files/upload", put(upload))
        .route("/api/files/upload-many", put(upload_many))
        .route("/api/files/download", get(download))
        .route("/api/files/stream", get(stream))
        .route("/api/photos", get(photos))
        .route("/api/photos/motion", get(photo_motion))
        .route("/api/photos/place", get(photo_place))
        .route("/api/photos/thumbnail", get(photo_thumbnail))
        .route("/api/files/history", get(history))
        .route("/api/shares", get(shares))
        .route("/api/shares/accounts", post(share_with_accounts))
        .route("/api/shares/accounts/remove", post(unshare_accounts))
        .route("/api/shares/member", post(share_with_member))
        .route("/api/shares/revoke", post(revoke_reader))
        .route("/api/spaces/delete", post(delete_space))
        .route("/api/maintenance", get(maintenance))
        .route("/api/maintenance/verify", post(verify))
        .route("/api/maintenance/gc", post(gc))
        .route("/api/maintenance/pack", post(pack))
        .route("/api/maintenance/rescan", post(rescan))
        .route("/api/maintenance/jobs", get(jobs))
        .route("/api/maintenance/jobs/index", get(jobs_index))
        .route("/api/maintenance/jobs/rebuild", post(jobs_rebuild))
        .route("/api/maintenance/jobs/pause", post(jobs_pause))
        .route("/api/maintenance/jobs/resume", post(jobs_resume))
        .route("/api/maintenance/retention", post(set_retention))
        .route("/api/maintenance/limits", post(set_limits))
        .route("/api/maintenance/limits/remove", post(remove_limit_window))
        .route("/api/shares/forget", post(forget_space))
        .route("/api/shares/accept", post(accept_grant))
        .route("/api/shares/pull", post(pull_space))
        .route("/api/identity", get(identity))
        .route("/api/peers", post(add_peer))
        .route("/api/communities/join", post(join_community))
        .route("/api/communities/inspect", post(inspect_join))
        .route("/api/communities/admit", post(admit_to_community))
        .route("/api/communities/accept", post(accept_welcome))
        .route("/api/communities/export", post(export_roster))
        .route("/api/communities/import", post(import_roster))
        .route("/api/peers/remove", post(remove_peer))
        .route("/api/communities", post(create_community))
        .route("/api/communities/invite", post(invite_to_community))
        .route("/api/communities/leave", post(leave_community))
        .route(
            "/api/communities/members/promote",
            post(promote_community_member),
        )
        .route(
            "/api/communities/members/demote",
            post(demote_community_member),
        )
        .route(
            "/api/communities/members/remove",
            post(remove_community_member),
        )
        .route("/api/sync", post(sync))
        .route("/api/audit", post(audit))
        .route(
            "/api/admin/accounts",
            get(admin_accounts).post(admin_create_account),
        )
        .route("/api/admin/accounts/remove", post(admin_remove_account))
        .route(
            "/api/admin/accounts/quota",
            get(admin_account_quota).post(admin_set_account_quota),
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
             img-src 'self' data: blob:; media-src 'self'; font-src 'self'; manifest-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'",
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

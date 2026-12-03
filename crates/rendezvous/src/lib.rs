//! The rendezvous service: a route directory (where to reach a member's devices).
//!
//! It keeps **no user data and no secrets**: only addresses and device certificates (signed by
//! the member), which expire after fifteen minutes. See `amana-rendezvous-proto` for what it is
//! and is not.

#[cfg(feature = "server")]
mod http;
mod limits;
mod service;
mod store;

#[cfg(feature = "server")]
pub use http::{router, AppState};
pub use limits::{NonceCache, RateLimiter};
pub use service::{Config, Service};
#[cfg(feature = "server")]
pub use store::SqliteStore;
pub use store::{MemoryStore, Store, StoreError};

#[cfg(feature = "server")]
use std::{net::SocketAddr, sync::Arc, time::Duration};

/// Runs the HTTP server on `listener` until `shutdown` completes. Also performs the periodic
/// directory cleanup.
#[cfg(feature = "server")]
pub async fn serve(
    listener: tokio::net::TcpListener,
    service: Arc<Service>,
    trust_proxy: bool,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let purger = {
        let service = service.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(300));
            loop {
                tick.tick().await;
                let svc = service.clone();
                let _ = tokio::task::spawn_blocking(move || svc.purge()).await;
            }
        })
    };
    let app = router(AppState {
        service,
        trust_proxy,
    })
    .into_make_service_with_connect_info::<SocketAddr>();
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await;
    purger.abort();
    result
}

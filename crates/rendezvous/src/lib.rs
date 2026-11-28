//! The rendezvous service: a route directory (where to reach a member's devices).
//!
//! It keeps **no user data and no secrets**: only addresses and device certificates (signed by
//! the member), which expire after fifteen minutes. See `amana-rendezvous-proto` for what it is
//! and is not.

mod http;
mod limits;
mod service;
mod store;

pub use http::{router, AppState};
pub use service::{Config, Service};
pub use store::{SqliteStore, Store, StoreError};

use std::{net::SocketAddr, sync::Arc, time::Duration};

/// Runs the HTTP server on `listener` until `shutdown` completes. Also performs the periodic
/// directory cleanup.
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

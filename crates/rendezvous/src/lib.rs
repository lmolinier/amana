//! Le service de rendez-vous: un annuaire de routes (où joindre les appareils d'un membre).
//!
//! Il ne garde **aucune donnée ni aucun secret** d'utilisateur: seulement des adresses et des
//! certificats d'appareil (signés par le membre), qui expirent en quinze minutes. Voir
//! `amana-rendezvous-proto` pour ce qu'il est et n'est pas.

mod http;
mod limits;
mod service;
mod store;

pub use http::{router, AppState};
pub use service::{Config, Service};
pub use store::{SqliteStore, Store, StoreError};

use std::{net::SocketAddr, sync::Arc, time::Duration};

/// Lance le serveur HTTP sur `listener` jusqu'à ce que `shutdown` se termine. Fait aussi le
/// ménage périodique de l'annuaire.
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

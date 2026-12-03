//! Route directory channel (ALPN `route-directory/1`): lets **any** endpoint ask a node that serves the
//! directory where to reach a member, and publish its own routes.
//!
//! Unlike the data channel it needs no trust relationship: the directory only handles route
//! records that are signed by their member and re-verified by whoever reads them (see
//! `amana-rendezvous-proto`), and it carries no chunk, no version, no key. The transport still
//! authenticates the endpoint, so a handler can rate-limit per device.
//!
//! Wire format, one bidirectional stream per request, `u32` big-endian lengths:
//! `client → server: len | request`, `server → client: len | response`.

use std::{fmt, sync::Arc, time::Duration};

use amana_identity::DeviceId;
use iroh::endpoint::Connection;
use tokio::time::timeout;
use tracing::debug;

use crate::{
    control::{read_frame, write_frame},
    NetError,
};

/// Protocol identifier of the directory channel.
pub const DIRECTORY_ALPN: &[u8] = b"route-directory/1";
/// Largest request or response.
pub const MAX_DIRECTORY_MESSAGE: usize = 64 * 1024;
/// Requests served on one connection before it is closed (a client reconnects for more).
const MAX_REQUESTS_PER_CONNECTION: usize = 16;
/// Longest a connection may stay open.
const CONNECTION_LIFETIME: Duration = Duration::from_secs(60);

/// What the node does with directory requests.
pub trait DirectoryHandler: Send + Sync {
    /// Answers one request. Blocking (called on a blocking thread). The reply is an opaque
    /// message: errors are part of it.
    fn handle(&self, peer: &DeviceId, request: &[u8]) -> Vec<u8>;
}

/// The handler as stored in the network configuration (with a `Debug` that hides it).
#[derive(Clone)]
pub struct DirectoryHook(pub Arc<dyn DirectoryHandler>);

impl fmt::Debug for DirectoryHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DirectoryHook(..)")
    }
}

/// Serves the requests of one incoming connection.
pub(crate) async fn serve_directory(
    conn: Connection,
    hook: Arc<dyn DirectoryHandler>,
    stall: Duration,
) {
    let peer = DeviceId::from_bytes(*conn.remote_id().as_bytes());
    let work = async {
        for _ in 0..MAX_REQUESTS_PER_CONNECTION {
            let Ok((mut send, mut recv)) = conn.accept_bi().await else {
                return;
            };
            let Ok(request) = read_frame(&mut recv, MAX_DIRECTORY_MESSAGE, stall).await else {
                return;
            };
            let handler = hook.clone();
            let reply = tokio::task::spawn_blocking(move || handler.handle(&peer, &request))
                .await
                .unwrap_or_default();
            if reply.len() > MAX_DIRECTORY_MESSAGE
                || write_frame(&mut send, &reply, stall).await.is_err()
                || send.finish().is_err()
            {
                return;
            }
            // Let the client read the answer before the connection can be closed.
            let _ = timeout(stall, send.stopped()).await;
        }
    };
    if timeout(CONNECTION_LIFETIME, work).await.is_err() {
        debug!("directory connection took too long");
    }
    conn.close(0u32.into(), b"done");
}

/// One request/response exchange as a client.
pub(crate) async fn directory_exchange(
    conn: &Connection,
    request: &[u8],
    stall: Duration,
) -> Result<Vec<u8>, NetError> {
    if request.len() > MAX_DIRECTORY_MESSAGE {
        return Err(NetError::TooLarge);
    }
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| NetError::Connect(e.to_string()))?;
    write_frame(&mut send, request, stall).await?;
    send.finish()
        .map_err(|e| NetError::Connect(e.to_string()))?;
    read_frame(&mut recv, MAX_DIRECTORY_MESSAGE, stall).await
}

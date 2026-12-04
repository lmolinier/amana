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

/// The request that asks "which address do you see me from?": answered by the transport itself
/// (the handler never sees it), with the caller's `ip:port` as text. It is what a node behind a
/// router needs to learn its public address, with no relay involved.
pub(crate) const OBSERVE_REQUEST: &[u8] = b"observe-address";

/// What the node does with directory requests.
pub trait DirectoryHandler: Send + Sync {
    /// Answers one request. Blocking (called on a blocking thread). The reply is an opaque
    /// message: errors are part of it. `ip` is the address the peer is seen from, when the link is
    /// direct (none through a relay): it is what a limit per address needs.
    fn handle(&self, peer: &DeviceId, ip: Option<std::net::IpAddr>, request: &[u8]) -> Vec<u8>;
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
            let reply = if request == OBSERVE_REQUEST {
                observed_address(&conn)
                    .map(|a| a.to_string().into_bytes())
                    .unwrap_or_default()
            } else {
                let handler = hook.clone();
                let ip = observed_address(&conn).map(|a| a.ip());
                tokio::task::spawn_blocking(move || handler.handle(&peer, ip, &request))
                    .await
                    .unwrap_or_default()
            };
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

/// The address a connection's peer is seen from: the selected path if it is a direct one, else
/// any direct path (a connection through a relay has none).
fn observed_address(conn: &Connection) -> Option<std::net::SocketAddr> {
    use iroh::TransportAddr;
    let paths = conn.paths();
    let ip = |p: &iroh::endpoint::Path<'_>| match p.remote_addr() {
        TransportAddr::Ip(a) => Some(*a),
        _ => None,
    };
    paths
        .iter()
        .filter(|p| p.is_selected())
        .find_map(|p| ip(&p))
        .or_else(|| paths.iter().find_map(|p| ip(&p)))
}

/// Asks the node on the other end of `conn` which address it sees us from.
pub(crate) async fn observe_exchange(
    conn: &Connection,
    stall: Duration,
) -> Result<Option<std::net::SocketAddr>, NetError> {
    let reply = directory_exchange(conn, OBSERVE_REQUEST, stall).await?;
    Ok(std::str::from_utf8(&reply)
        .ok()
        .and_then(|t| t.parse().ok()))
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

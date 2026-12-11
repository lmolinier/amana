//! Remote control channel (ALPN `amana-ctl/1`): lets an **authorized** device (a thin client, for
//! example a CLI on a laptop) send requests to this node and stream file bytes in either direction.
//!
//! The transport authenticates the client by its device key (QUIC). Whether that key may control
//! the node is the [`ControlHandler`]'s decision (an explicit allowlist, unrelated to community
//! membership: a family member must not be able to drive your daemon).
//!
//! Wire format, one bidirectional stream per request, all integers big-endian `u32`:
//!
//! ```text
//! client → server   len | request bytes | has_upload (u8) | [len | bytes]* | 0     (if has_upload)
//! server → client   len | response bytes | has_download (u8) | [len | bytes]* | 0  (if has_download)
//! ```
//!
//! A download that ends without its terminating `0` frame (a read error on the server) is reset,
//! never presented as complete.

use std::{
    fmt,
    io::{self, Read, Write},
    sync::Arc,
    time::Duration,
};

use amana_identity::DeviceId;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::{sync::mpsc, time::timeout};
use tracing::{debug, info};

use crate::NetError;

/// Protocol identifier of the control channel.
pub const CONTROL_ALPN: &[u8] = b"amana-ctl/1";
/// Largest request or response message.
pub const MAX_CONTROL_MESSAGE: usize = 4 * 1024 * 1024;
/// Size of a body frame.
const BODY_FRAME: usize = 256 * 1024;
/// Frames buffered between the stream and the blocking reader/writer.
const PIPELINE: usize = 4;

/// What the node does with control requests.
pub trait ControlHandler: Send + Sync {
    /// May this device send control requests? Checked for every request, so a revocation takes
    /// effect on open connections.
    fn authorize(&self, client: &DeviceId) -> bool;

    /// Handles one request. Blocking (called on a blocking thread). `upload` yields the bytes the
    /// client streams after the request (empty if it sent none).
    fn handle(
        &self,
        client: &DeviceId,
        request: &[u8],
        upload: &mut dyn Read,
    ) -> Result<ControlReply, String>;
}

/// A handler's answer: a message, and optionally bytes to stream to the client.
pub struct ControlReply {
    pub response: Vec<u8>,
    pub download: Option<Box<dyn Read + Send>>,
}

/// The handler as stored in the network configuration (with a `Debug` that hides it).
#[derive(Clone)]
pub struct ControlHook(pub Arc<dyn ControlHandler>);

impl fmt::Debug for ControlHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ControlHook(..)")
    }
}

// ----- Framing -------------------------------------------------------------------------------

async fn write_all(send: &mut SendStream, bytes: &[u8], stall: Duration) -> Result<(), NetError> {
    timeout(stall, send.write_all(bytes))
        .await
        .map_err(|_| NetError::Timeout)?
        .map_err(|e| NetError::Connect(e.to_string()))
}

pub(crate) async fn write_frame(
    send: &mut SendStream,
    bytes: &[u8],
    stall: Duration,
) -> Result<(), NetError> {
    write_all(send, &(bytes.len() as u32).to_be_bytes(), stall).await?;
    write_all(send, bytes, stall).await
}

async fn read_exact(
    recv: &mut RecvStream,
    buf: &mut [u8],
    stall: Duration,
) -> Result<(), NetError> {
    timeout(stall, recv.read_exact(buf))
        .await
        .map_err(|_| NetError::Timeout)?
        .map_err(|e| NetError::Connect(e.to_string()))
}

pub(crate) async fn read_frame(
    recv: &mut RecvStream,
    max: usize,
    stall: Duration,
) -> Result<Vec<u8>, NetError> {
    let mut len = [0u8; 4];
    read_exact(recv, &mut len, stall).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(NetError::TooLarge);
    }
    // The buffer grows with what arrives: a peer that announces 4 MiB and sends nothing holds
    // one slice of memory, not the whole frame.
    let mut buf = Vec::with_capacity(len.min(FRAME_SLICE));
    while buf.len() < len {
        let start = buf.len();
        buf.resize((start + FRAME_SLICE).min(len), 0);
        read_exact(recv, &mut buf[start..], stall).await?;
    }
    Ok(buf)
}

/// What is read, and allocated, at a time while a frame arrives.
const FRAME_SLICE: usize = 64 * 1024;

async fn read_flag(recv: &mut RecvStream, stall: Duration) -> Result<bool, NetError> {
    let mut b = [0u8; 1];
    read_exact(recv, &mut b, stall).await?;
    match b[0] {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(NetError::Protocol("invalid flag".into())),
    }
}

/// Sends the bytes of a blocking reader as body frames (`0`-terminated). A read error resets the
/// stream: the other side sees a failure, not a short body.
async fn send_body(
    send: &mut SendStream,
    reader: Box<dyn Read + Send>,
    stall: Duration,
) -> Result<(), NetError> {
    let (tx, mut rx) = mpsc::channel::<io::Result<Vec<u8>>>(PIPELINE);
    tokio::task::spawn_blocking(move || {
        let mut reader = reader;
        loop {
            let mut buf = vec![0u8; BODY_FRAME];
            let mut filled = 0;
            while filled < buf.len() {
                match reader.read(&mut buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) => {
                        let _ = tx.blocking_send(Err(e));
                        return;
                    }
                }
            }
            buf.truncate(filled);
            let last = filled == 0;
            if tx.blocking_send(Ok(buf)).is_err() || last {
                return;
            }
        }
    });
    while let Some(next) = rx.recv().await {
        match next {
            Ok(buf) if buf.is_empty() => break,
            Ok(buf) => write_frame(send, &buf, stall).await?,
            Err(e) => {
                let _ = send.reset(1u32.into());
                return Err(NetError::Io(e));
            }
        }
    }
    write_all(send, &0u32.to_be_bytes(), stall).await
}

/// Reads body frames into a channel feeding a blocking reader. The body ends with an empty
/// frame; any other end (stall, connection lost) is passed to the reader as an error, so that it
/// does not take a cut body for a complete one (a truncated file would be published).
async fn pump_body_into(
    recv: &mut RecvStream,
    tx: mpsc::Sender<io::Result<Vec<u8>>>,
    stall: Duration,
) -> Result<(), NetError> {
    loop {
        let frame = match read_frame(recv, BODY_FRAME, stall).await {
            Ok(frame) => frame,
            Err(e) => {
                let _ = tx
                    .send(Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("upload interrupted: {e}"),
                    )))
                    .await;
                return Err(e);
            }
        };
        if frame.is_empty() {
            return Ok(());
        }
        // The consumer may stop reading (an error on its side): then we stop pumping.
        if tx.send(Ok(frame)).await.is_err() {
            return Ok(());
        }
    }
}

/// A blocking `Read` over frames received through a channel.
struct ChannelReader {
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
    current: Vec<u8>,
    pos: usize,
}

impl ChannelReader {
    fn new(rx: mpsc::Receiver<io::Result<Vec<u8>>>) -> Self {
        Self {
            rx,
            current: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos >= self.current.len() {
            match self.rx.blocking_recv() {
                Some(frame) => {
                    self.current = frame?;
                    self.pos = 0;
                }
                None => return Ok(0),
            }
        }
        let n = out.len().min(self.current.len() - self.pos);
        out[..n].copy_from_slice(&self.current[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

// ----- Server side ---------------------------------------------------------------------------

/// Serves control requests on an accepted connection until the client closes it.
pub(crate) async fn serve_control(
    conn: Connection,
    handler: Arc<dyn ControlHandler>,
    stall: Duration,
    sessions: Arc<crate::debug::ControlSessions>,
) {
    let client = DeviceId::from_bytes(*conn.remote_id().as_bytes());
    let entry = sessions.begin(&conn, client);
    let authorized = handler.authorize(&client);
    entry.set_authorized(authorized);
    if !authorized {
        info!(device = %client, "control connection refused: device not authorized");
        conn.close(1u32.into(), b"not authorized");
        entry.end();
        return;
    }
    info!(device = %client, paths = %crate::debug::summary(&entry.paths()), "control connection");
    while let Ok((send, recv)) = conn.accept_bi().await {
        entry.request();
        let handler = handler.clone();
        tokio::spawn(async move {
            if let Err(e) = serve_request(send, recv, handler, client, stall).await {
                debug!("control request ended: {e}");
            }
        });
    }
    entry.end();
    info!(device = %client, requests = entry.requests.load(std::sync::atomic::Ordering::Relaxed),
        paths = %crate::debug::summary(&entry.paths()), "control connection closed");
}

async fn serve_request(
    mut send: SendStream,
    mut recv: RecvStream,
    handler: Arc<dyn ControlHandler>,
    client: DeviceId,
    stall: Duration,
) -> Result<(), NetError> {
    let request = read_frame(&mut recv, MAX_CONTROL_MESSAGE, stall).await?;
    let has_upload = read_flag(&mut recv, stall).await?;
    // Revocation takes effect immediately, even on an open connection.
    if !handler.authorize(&client) {
        let _ = send.reset(2u32.into());
        return Ok(());
    }

    let (tx, rx) = mpsc::channel::<io::Result<Vec<u8>>>(PIPELINE);
    let work = {
        let handler = handler.clone();
        tokio::task::spawn_blocking(move || {
            let mut upload = ChannelReader::new(rx);
            handler.handle(&client, &request, &mut upload)
        })
    };
    let pump = async {
        if has_upload {
            pump_body_into(&mut recv, tx, stall).await
        } else {
            drop(tx);
            Ok(())
        }
    };
    let (outcome, pumped) = tokio::join!(work, pump);
    pumped?;
    let reply = match outcome {
        Ok(Ok(reply)) => reply,
        Ok(Err(message)) => {
            // The handler's own error is carried as a message by convention; a handler that
            // wants a structured error encodes it in `response`. Here: a plain failure.
            let _ = send.reset(3u32.into());
            return Err(NetError::Protocol(message));
        }
        Err(e) => {
            let _ = send.reset(3u32.into());
            return Err(NetError::Protocol(format!("handler failed: {e}")));
        }
    };

    write_frame(&mut send, &reply.response, stall).await?;
    match reply.download {
        Some(reader) => {
            write_all(&mut send, &[1], stall).await?;
            send_body(&mut send, reader, stall).await?;
        }
        None => write_all(&mut send, &[0], stall).await?,
    }
    send.finish()
        .map_err(|e| NetError::Protocol(e.to_string()))?;
    // Let the client read everything before the stream is dropped.
    let _ = timeout(stall, send.stopped()).await;
    Ok(())
}

// ----- Client side ---------------------------------------------------------------------------

/// A connection to a node's control channel.
#[derive(Clone)]
pub struct ControlClient {
    conn: Connection,
    stall: Duration,
}

impl ControlClient {
    /// The paths of this connection (the selected one is the one in use): where the node was
    /// reached, directly or through the relay.
    pub fn paths(&self) -> Vec<crate::PathInfo> {
        crate::debug::describe_paths(&self.conn)
    }

    pub(crate) fn new(conn: Connection, stall: Duration) -> Self {
        Self { conn, stall }
    }

    /// Sends one request. `upload` is streamed after it; a downloaded body is written to
    /// `download`. Returns the response message.
    pub async fn call(
        &self,
        request: &[u8],
        upload: Option<Box<dyn Read + Send>>,
        download: Option<Box<dyn Write + Send>>,
    ) -> Result<Vec<u8>, NetError> {
        let stall = self.stall;
        let (mut send, mut recv) = timeout(stall, self.conn.open_bi())
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(|e| NetError::Connect(e.to_string()))?;
        write_frame(&mut send, request, stall).await?;
        match upload {
            Some(reader) => {
                write_all(&mut send, &[1], stall).await?;
                send_body(&mut send, reader, stall).await?;
            }
            None => write_all(&mut send, &[0], stall).await?,
        }
        send.finish()
            .map_err(|e| NetError::Protocol(e.to_string()))?;

        let response = read_frame(&mut recv, MAX_CONTROL_MESSAGE, stall).await?;
        if read_flag(&mut recv, stall).await? {
            let Some(sink) = download else {
                return Err(NetError::Protocol(
                    "the node sent a body nobody asked for".into(),
                ));
            };
            let (tx, mut rx) = mpsc::channel::<io::Result<Vec<u8>>>(PIPELINE);
            let writer = tokio::task::spawn_blocking(move || -> io::Result<()> {
                let mut sink = sink;
                while let Some(frame) = rx.blocking_recv() {
                    sink.write_all(&frame?)?;
                }
                sink.flush()
            });
            let pumped = pump_body_into(&mut recv, tx, stall).await;
            let written = writer
                .await
                .map_err(|e| NetError::Protocol(e.to_string()))?;
            pumped?;
            written?;
        }
        Ok(response)
    }

    /// Closes the connection: the calls under way on it fail at once, instead of waiting for the
    /// silence of a network that is gone to time out.
    pub fn close(&self) {
        self.conn.close(0u32.into(), b"bye");
    }
}

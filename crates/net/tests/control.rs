//! The remote control channel: authorization, request/response, streaming in both directions.

mod common;

use std::{
    io::{self, Cursor, Read, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use amana_identity::DeviceId;
use amana_net::{ControlHandler, ControlReply, NetError};
use common::{blob, FakeNode};

/// Test handler. The first bytes of the request choose the behaviour.
struct Echo {
    allowed: Mutex<Vec<DeviceId>>,
    open: AtomicBool,
    /// What the `record` requests found when they read their upload: bytes, or the error.
    recorded: Mutex<Vec<Result<usize, String>>>,
}

impl Echo {
    fn new(allowed: Vec<DeviceId>) -> Arc<Self> {
        Arc::new(Self {
            allowed: Mutex::new(allowed),
            open: AtomicBool::new(false),
            recorded: Mutex::new(Vec::new()),
        })
    }
}

struct Failing(usize);

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0 == 0 {
            return Err(io::Error::other("disk failure"));
        }
        let n = buf.len().min(self.0).min(1000);
        buf[..n].fill(7);
        self.0 -= n;
        Ok(n)
    }
}

/// An upload whose source gives `0` bytes, then waits a little (long enough for the node to have
/// started handling the request) and fails.
struct Stumbling(usize);

impl Read for Stumbling {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0 == 0 {
            std::thread::sleep(Duration::from_millis(300));
            return Err(io::Error::other("the phone lost its source"));
        }
        let n = buf.len().min(self.0).min(1000);
        buf[..n].fill(7);
        self.0 -= n;
        Ok(n)
    }
}

impl ControlHandler for Echo {
    fn authorize(&self, client: &DeviceId) -> bool {
        self.open.load(Ordering::SeqCst) || self.allowed.lock().unwrap().contains(client)
    }

    fn handle(
        &self,
        _client: &DeviceId,
        request: &[u8],
        upload: &mut dyn Read,
    ) -> Result<ControlReply, String> {
        match request {
            // Answers with the request, and streams the upload back.
            b"echo" => {
                let mut data = Vec::new();
                upload.read_to_end(&mut data).map_err(|e| e.to_string())?;
                Ok(ControlReply {
                    response: format!("got {} bytes", data.len()).into_bytes(),
                    download: Some(Box::new(Cursor::new(data))),
                })
            }
            // Counts the upload without keeping it.
            b"count" => {
                let n = io::copy(upload, &mut io::sink()).map_err(|e| e.to_string())?;
                Ok(ControlReply {
                    response: n.to_string().into_bytes(),
                    download: None,
                })
            }
            // Streams 3 MiB without reading the upload at all.
            b"generate" => Ok(ControlReply {
                response: b"generated".to_vec(),
                download: Some(Box::new(Cursor::new(blob(3 << 20, 5)))),
            }),
            // Reads the whole upload and notes how it ended, as a node does before it publishes.
            b"record" => {
                let mut data = Vec::new();
                let read = upload
                    .read_to_end(&mut data)
                    .map(|_| data.len())
                    .map_err(|e| e.to_string());
                self.recorded.lock().unwrap().push(read.clone());
                read.map(|n| ControlReply {
                    response: n.to_string().into_bytes(),
                    download: None,
                })
            }
            b"fail" => Err("the handler refuses".into()),
            // A download that breaks halfway.
            b"break" => Ok(ControlReply {
                response: b"starting".to_vec(),
                download: Some(Box::new(Failing(500_000))),
            }),
            _ => Ok(ControlReply {
                response: request.to_vec(),
                download: None,
            }),
        }
    }
}

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Rig {
    server: amana_net::Network,
    client: amana_net::Network,
    handler: Arc<Echo>,
    client_device: DeviceId,
}

async fn rig() -> Rig {
    let (nas, laptop) = (FakeNode::new(), FakeNode::new());
    let client_device = laptop.device_id();
    let handler = Echo::new(vec![client_device]);
    let server = nas.start_controlled(handler.clone()).await;
    // The client is a plain network endpoint with its own device key.
    let client = laptop.start().await;
    Rig {
        server,
        client,
        handler,
        client_device,
    }
}

impl Rig {
    async fn control(&self) -> amana_net::ControlClient {
        self.client
            .connect_control(self.server.addr())
            .await
            .expect("control connection")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn small_requests_get_answers() {
    let rig = rig().await;
    let ctl = rig.control().await;
    assert_eq!(ctl.call(b"hello", None, None).await.unwrap(), b"hello");
    // Many requests on one connection, concurrently.
    let calls = (0..20).map(|i| {
        let ctl = ctl.clone();
        async move {
            ctl.call(format!("msg{i}").as_bytes(), None, None)
                .await
                .unwrap()
        }
    });
    let answers = futures_join(calls).await;
    for (i, a) in answers.iter().enumerate() {
        assert_eq!(a, format!("msg{i}").as_bytes());
    }
}

async fn futures_join<F: std::future::Future>(it: impl Iterator<Item = F>) -> Vec<F::Output> {
    let handles: Vec<_> = it.collect();
    let mut out = Vec::new();
    for h in handles {
        out.push(h.await);
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn large_bodies_stream_in_both_directions() {
    let rig = rig().await;
    let ctl = rig.control().await;
    let data = blob(20 << 20, 9);

    // Upload only: 20 MiB counted by the handler.
    let n = ctl
        .call(b"count", Some(Box::new(Cursor::new(data.clone()))), None)
        .await
        .unwrap();
    assert_eq!(n, (20u64 << 20).to_string().into_bytes());

    // Upload and download of the same bytes.
    let got = Arc::new(Mutex::new(Vec::new()));
    let response = ctl
        .call(
            b"echo",
            Some(Box::new(Cursor::new(data.clone()))),
            Some(Box::new(Sink(got.clone()))),
        )
        .await
        .unwrap();
    assert_eq!(response, format!("got {} bytes", data.len()).into_bytes());
    assert_eq!(*got.lock().unwrap(), data);

    // Download only (the handler never reads the upload).
    let got = Arc::new(Mutex::new(Vec::new()));
    ctl.call(b"generate", None, Some(Box::new(Sink(got.clone()))))
        .await
        .unwrap();
    assert_eq!(*got.lock().unwrap(), blob(3 << 20, 5));
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_bodies_and_empty_requests_work() {
    let rig = rig().await;
    let ctl = rig.control().await;
    assert_eq!(ctl.call(b"", None, None).await.unwrap(), b"");
    let got = Arc::new(Mutex::new(Vec::new()));
    let r = ctl
        .call(
            b"echo",
            Some(Box::new(Cursor::new(Vec::new()))),
            Some(Box::new(Sink(got.clone()))),
        )
        .await
        .unwrap();
    assert_eq!(r, b"got 0 bytes");
    assert!(got.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unauthorized_device_is_refused() {
    let rig = rig().await;
    rig.handler.allowed.lock().unwrap().clear();
    let ctl = rig.control().await; // the QUIC handshake succeeds…
    let err = ctl.call(b"hello", None, None).await.unwrap_err(); // …the node then refuses
    assert!(
        matches!(
            err,
            NetError::Connect(_) | NetError::Timeout | NetError::Protocol(_)
        ),
        "{err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_a_device_takes_effect_on_an_open_connection() {
    let rig = rig().await;
    let ctl = rig.control().await;
    assert_eq!(ctl.call(b"ping", None, None).await.unwrap(), b"ping");
    rig.handler
        .allowed
        .lock()
        .unwrap()
        .retain(|d| *d != rig.client_device);
    assert!(
        ctl.call(b"ping", None, None).await.is_err(),
        "revoked mid-connection"
    );
    // Authorizing it again restores access (with a fresh connection).
    rig.handler.allowed.lock().unwrap().push(rig.client_device);
    let ctl = rig.control().await;
    assert_eq!(ctl.call(b"ping", None, None).await.unwrap(), b"ping");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_without_a_handler_refuses_control_connections() {
    let (nas, laptop) = (FakeNode::new(), FakeNode::new());
    let server = nas.start().await; // no control handler
    let client = laptop.start().await;
    let result = async {
        let ctl = client.connect_control(server.addr()).await?;
        ctl.call(b"hello", None, None).await
    }
    .await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn handler_failures_and_broken_downloads_are_errors_never_short_successes() {
    let rig = rig().await;
    let ctl = rig.control().await;
    assert!(ctl.call(b"fail", None, None).await.is_err());
    // The handler reads 500 kB then fails: the client must see an error, not a short file.
    let got = Arc::new(Mutex::new(Vec::new()));
    let err = ctl
        .call(b"break", None, Some(Box::new(Sink(got.clone()))))
        .await;
    assert!(err.is_err(), "a truncated download must not look complete");
    // The connection is still usable afterwards.
    assert_eq!(ctl.call(b"ok", None, None).await.unwrap(), b"ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_nobody_asked_for_is_a_protocol_error() {
    let rig = rig().await;
    let ctl = rig.control().await;
    let err = ctl.call(b"generate", None, None).await.unwrap_err();
    assert!(matches!(err, NetError::Protocol(_)), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_requests_are_refused() {
    let rig = rig().await;
    let ctl = rig.control().await;
    let huge = vec![0u8; amana_net::MAX_CONTROL_MESSAGE + 1];
    assert!(ctl.call(&huge, None, None).await.is_err());
    // A refused request does not poison the connection.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(ctl.call(b"ok", None, None).await.unwrap(), b"ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_cut_halfway_is_an_error_for_the_handler_never_a_short_file() {
    let rig = rig().await;
    let ctl = rig.control().await;
    // The client's source fails after 500 kB, once the node is handling the request: the stream
    // is cut without its closing frame.
    let result = ctl
        .call(b"record", Some(Box::new(Stumbling(500_000))), None)
        .await;
    assert!(result.is_err());
    // The handler must have seen an error, not a (short) end of file it would publish.
    let mut seen = None;
    for _ in 0..200 {
        if let Some(r) = rig.handler.recorded.lock().unwrap().first().cloned() {
            seen = Some(r);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let seen = seen.unwrap_or_else(|| {
        panic!(
            "never finished; recorded={:?}",
            rig.handler.recorded.lock().unwrap()
        )
    });
    assert!(seen.is_err(), "a cut upload looked complete: {seen:?}");
    // A whole upload still goes through.
    let whole = ctl
        .call(
            b"record",
            Some(Box::new(Cursor::new(blob(300_000, 1)))),
            None,
        )
        .await
        .unwrap();
    assert_eq!(whole, b"300000");
}

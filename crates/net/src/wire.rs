//! Message format: one request per stream, one message per direction, prefixed by its length.
//!
//! Two protections, for bad networks as well as malicious peers:
//!
//! - **Size is bounded before allocating**: a peer cannot make us reserve more memory than the
//!   frame limit.
//! - **Timeouts measure stagnation, not duration.** A slow but alive transfer must not fail; a
//!   stalled transfer must fail fast. Each read or write is therefore bounded by a timeout on
//!   *lack of progress* (`stall`), not by a total timeout.
//!
//! Large objects (multi-MiB chunks) travel **in resumable pieces**: after an interruption, we
//! restart from the byte where we stopped rather than from zero.

use std::time::Duration;

use amana_community::{CommunityId, CommunityUpdate};
use amana_crypto::Hash;
use amana_library::{Head, SpaceId};
use amana_storage::ChunkId;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

use crate::{Hello, NetError};

/// Application protocol negotiated via ALPN during the connection.
pub const ALPN: &[u8] = b"amana/1";
pub const PROTOCOL_VERSION: u16 = 4;

/// Maximum frame between authenticated peers (one chunk piece + margin).
pub const MAX_FRAME: usize = 4 * 1024 * 1024;
/// Maximum frame before authentication.
pub const MAX_HELLO_FRAME: usize = 256 * 1024;
/// Size of a chunk piece. Small: an interruption costs only one piece, and a slow link visibly
/// makes progress.
pub const PART_SIZE: usize = 512 * 1024;
/// Maximum size of an accepted chunk (beyond it, refuse: no legitimate chunk is that big).
pub const MAX_CHUNK_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_HAVE_IDS: usize = 4096;
/// Identifiers per `ListHosted` page, and per `DropChunks` message.
pub const MAX_LIST_IDS: usize = 4096;
/// Maximum window of a presence challenge.
pub const MAX_PROOF_LEN: u32 = 256 * 1024;
pub const MAX_HEADS_PER_MESSAGE: usize = 512;
pub const MAX_ROSTER_UPDATES: usize = 10_000;

/// Bytes read or written between two progress checks.
const IO_SLICE: usize = 32 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    /// First message of a connection, on the first stream.
    Hello(Hello),
    /// A piece of a chunk: bytes `[offset, offset + max_len)`.
    GetChunk {
        id: ChunkId,
        offset: u64,
        max_len: u32,
    },
    /// Which of these chunks does the peer host **for us**? (Hosts only.)
    HaveChunks {
        ids: Vec<ChunkId>,
    },
    /// A piece of a chunk to host. `offset` must be where the host currently is: if it is
    /// elsewhere (resuming after an interruption), it answers where to resume.
    PutChunk {
        id: ChunkId,
        total: u64,
        offset: u64,
        bytes: Vec<u8>,
    },
    /// Latest version of this space that the peer hosts **for us**. (Hosts only.)
    HeadTip {
        space: SpaceId,
    },
    /// Versions of a space with a number strictly greater than `after_seq` (all if `None`).
    GetHeads {
        space: SpaceId,
        after_seq: Option<u64>,
    },
    PutHeads {
        heads: Vec<Head>,
    },
    GetRoster {
        community: CommunityId,
    },
    PushRoster {
        community: CommunityId,
        updates: Vec<CommunityUpdate>,
    },
    HostingStatus,
    /// Page of the chunks the peer hosts **for us**, by increasing identifier, starting after
    /// `after` (exclusive). (Hosts only.)
    ListHosted {
        after: Option<ChunkId>,
        limit: u32,
    },
    /// Asks the host to forget these chunks, hosted **for us** (no longer referenced by any of
    /// our versions). A chunk it does not have is ignored. (Hosts only.)
    DropChunks {
        ids: Vec<ChunkId>,
    },
    /// Presence challenge: prove that you hold **right now** the bytes `[offset, offset+len)` of
    /// this chunk hosted for us. The proof depends on `nonce` (drawn at random for each
    /// challenge): it can be neither precomputed nor replayed. (Hosts only.)
    Challenge {
        id: ChunkId,
        nonce: [u8; 32],
        offset: u64,
        len: u32,
    },
    /// Asks the host to forget the versions of a space it hosts **for us** (the space was
    /// deleted). Appended last: the wire format is positional. (Hosts only.)
    DropSpace {
        space: SpaceId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorKind {
    NotAuthorized,
    QuotaExceeded,
    Invalid,
    Conflict,
    TooLarge,
    Internal,
    /// Transfers suspended (rate limit at zero or time window closed): retry later.
    Busy,
}

/// A chunk piece and the chunk's total size.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChunkPart {
    pub total: u64,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

/// Progress of a chunk upload at the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutProgress {
    /// Next byte expected by the host.
    pub next_offset: u64,
    /// The chunk is complete, verified and hosted.
    pub complete: bool,
    /// It was not hosted before this upload (only meaningful if `complete`).
    pub newly: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Response {
    Hello(Hello),
    /// The requested piece, or `None` if the peer does not have this chunk.
    Chunk(Option<ChunkPart>),
    Have(Vec<bool>),
    Put(PutProgress),
    Stored,
    /// Answer to a challenge: the proof, or `None` if the chunk is not (or no longer) hosted intact.
    Proof(Option<Hash>),
    /// A page of hosted identifiers; `more` if any remain after the last.
    HostedList {
        ids: Vec<ChunkId>,
        more: bool,
    },
    /// Number of chunks actually removed.
    Dropped(usize),
    Tip(Option<(u64, Hash)>),
    Heads(Vec<Head>),
    Roster(Vec<CommunityUpdate>),
    Applied {
        applied: usize,
        rejected: usize,
    },
    Hosting {
        used: u64,
        quota: u64,
    },
    Error {
        kind: ErrorKind,
        message: String,
    },
}

impl Response {
    pub fn error(kind: ErrorKind, message: impl Into<String>) -> Self {
        Response::Error {
            kind,
            message: message.into(),
        }
    }
}

/// Writes a frame. Each slice must go through in less than `stall`: a peer that stops reading
/// (or a severed link) makes the write fail instead of blocking it indefinitely.
pub async fn write_frame<W, T>(writer: &mut W, value: &T, stall: Duration) -> Result<(), NetError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = amana_shared_kernel::canonical::encode(value)
        .map_err(|e| NetError::Protocol(e.to_string()))?;
    if bytes.len() > MAX_FRAME {
        return Err(NetError::TooLarge);
    }
    timeout(stall, writer.write_all(&(bytes.len() as u32).to_be_bytes()))
        .await
        .map_err(|_| NetError::Timeout)??;
    for slice in bytes.chunks(IO_SLICE) {
        timeout(stall, writer.write_all(slice))
            .await
            .map_err(|_| NetError::Timeout)??;
    }
    timeout(stall, writer.flush())
        .await
        .map_err(|_| NetError::Timeout)??;
    Ok(())
}

/// Reads a frame of at most `max` bytes. Each slice must arrive in less than `stall`.
pub async fn read_frame<R, T>(reader: &mut R, max: usize, stall: Duration) -> Result<T, NetError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len = [0u8; 4];
    timeout(stall, reader.read_exact(&mut len))
        .await
        .map_err(|_| NetError::Timeout)??;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(NetError::TooLarge);
    }
    // The buffer grows with what arrives, not with what the peer announced.
    let mut buf = Vec::with_capacity(len.min(IO_SLICE));
    while buf.len() < len {
        let start = buf.len();
        buf.resize((start + IO_SLICE).min(len), 0);
        timeout(stall, reader.read_exact(&mut buf[start..]))
            .await
            .map_err(|_| NetError::Timeout)??;
    }
    amana_shared_kernel::canonical::decode(&buf).map_err(|e| NetError::Protocol(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STALL: Duration = Duration::from_secs(2);

    #[tokio::test]
    async fn frames_roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let request = Request::HaveChunks {
            ids: vec![ChunkId::of(b"x"), ChunkId::of(b"y")],
        };
        write_frame(&mut a, &request, STALL).await.unwrap();
        let back: Request = read_frame(&mut b, MAX_FRAME, STALL).await.unwrap();
        match back {
            Request::HaveChunks { ids } => assert_eq!(ids.len(), 2),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn large_frames_cross_a_small_pipe_in_slices() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let part = ChunkPart {
            total: 3_000_000,
            offset: 0,
            bytes: vec![7u8; 1_000_000],
        };
        let writer =
            tokio::spawn(
                async move { write_frame(&mut a, &Response::Chunk(Some(part)), STALL).await },
            );
        let back: Response = read_frame(&mut b, MAX_FRAME, STALL).await.unwrap();
        writer.await.unwrap().unwrap();
        match back {
            Response::Chunk(Some(p)) => assert_eq!(p.bytes.len(), 1_000_000),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn oversized_frames_are_refused_before_allocation() {
        let (mut a, mut b) = tokio::io::duplex(64);
        // A peer announces 3 GiB: we refuse without reading or allocating.
        a.write_all(&(3_000_000_000u32).to_be_bytes())
            .await
            .unwrap();
        let err = read_frame::<_, Request>(&mut b, MAX_FRAME, STALL)
            .await
            .unwrap_err();
        assert!(matches!(err, NetError::TooLarge), "{err}");
        // The pre-authentication limit is stricter.
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&((MAX_HELLO_FRAME + 1) as u32).to_be_bytes())
            .await
            .unwrap();
        assert!(matches!(
            read_frame::<_, Request>(&mut b, MAX_HELLO_FRAME, STALL).await,
            Err(NetError::TooLarge)
        ));
    }

    #[tokio::test]
    async fn garbage_and_truncation_are_errors_not_panics() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&5u32.to_be_bytes()).await.unwrap();
        a.write_all(&[0xFF; 5]).await.unwrap();
        assert!(read_frame::<_, Request>(&mut b, MAX_FRAME, STALL)
            .await
            .is_err());

        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&100u32.to_be_bytes()).await.unwrap();
        a.write_all(&[1, 2, 3]).await.unwrap();
        drop(a); // stream cut mid-message
        assert!(read_frame::<_, Request>(&mut b, MAX_FRAME, STALL)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_silent_peer_times_out_instead_of_hanging() {
        let (_keep_open, mut b) = tokio::io::duplex(64);
        let started = std::time::Instant::now();
        let err = read_frame::<_, Request>(&mut b, MAX_FRAME, Duration::from_millis(300))
            .await
            .unwrap_err();
        assert!(matches!(err, NetError::Timeout), "{err}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn a_trickling_peer_is_not_a_stalled_peer() {
        // The timeout measures lack of progress, not duration: 12 slices spaced 120 ms apart
        // (1.4 s in total) pass with a stall timeout of 400 ms.
        let (mut a, mut b) = tokio::io::duplex(1 << 20);
        let payload = Response::Chunk(Some(ChunkPart {
            total: 400_000,
            offset: 0,
            bytes: vec![1u8; 400_000],
        }));
        let encoded = amana_shared_kernel::canonical::encode(&payload).unwrap();
        let writer = tokio::spawn(async move {
            a.write_all(&(encoded.len() as u32).to_be_bytes())
                .await
                .unwrap();
            for slice in encoded.chunks(encoded.len() / 12 + 1) {
                a.write_all(slice).await.unwrap();
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        });
        let started = std::time::Instant::now();
        let got: Response = read_frame(&mut b, MAX_FRAME, Duration::from_millis(400))
            .await
            .expect("a slow but continuous stream must not fail");
        writer.await.unwrap();
        assert!(started.elapsed() > Duration::from_millis(1000));
        assert!(matches!(got, Response::Chunk(Some(_))));
    }

    #[tokio::test]
    async fn a_peer_that_stops_midway_times_out() {
        let (mut a, mut b) = tokio::io::duplex(1 << 16);
        a.write_all(&1000u32.to_be_bytes()).await.unwrap();
        a.write_all(&[0u8; 100]).await.unwrap(); // then nothing more, connection left open
        let err = read_frame::<_, Request>(&mut b, MAX_FRAME, Duration::from_millis(300))
            .await
            .unwrap_err();
        assert!(matches!(err, NetError::Timeout), "{err}");
        drop(a);
    }
}

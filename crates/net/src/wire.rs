//! Format des messages: une requête par flux, un message par sens, précédé de sa longueur.
//!
//! Deux protections, pour les mauvais réseaux comme pour les pairs malveillants:
//!
//! - **La taille est bornée avant d'allouer**: un pair ne peut pas nous faire réserver plus de
//!   mémoire que la limite de la trame.
//! - **Les délais mesurent la stagnation, pas la durée.** Un transfert lent mais vivant ne doit
//!   pas échouer; un transfert immobile doit échouer vite. Chaque lecture ou écriture est donc
//!   bornée par un délai d'*absence de progrès* (`stall`), pas par un délai total.
//!
//! Les gros objets (chunks de plusieurs Mio) circulent **par morceaux reprenables**: en cas de
//! coupure, on repart de l'octet où l'on s'est arrêté plutôt que de zéro.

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

/// Protocole applicatif négocié par ALPN pendant la connexion.
pub const ALPN: &[u8] = b"amana/1";
pub const PROTOCOL_VERSION: u16 = 4;

/// Trame maximale entre pairs authentifiés (un morceau de chunk + marge).
pub const MAX_FRAME: usize = 4 * 1024 * 1024;
/// Trame maximale avant authentification.
pub const MAX_HELLO_FRAME: usize = 256 * 1024;
/// Taille d'un morceau de chunk. Petit: une coupure ne coûte qu'un morceau, et un lien lent
/// progresse visiblement.
pub const PART_SIZE: usize = 512 * 1024;
/// Taille maximale d'un chunk accepté (au-delà, refus: aucun chunk légitime n'est aussi gros).
pub const MAX_CHUNK_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_HAVE_IDS: usize = 4096;
/// Identifiants par page de `ListHosted`, et par message `DropChunks`.
pub const MAX_LIST_IDS: usize = 4096;
/// Fenêtre maximale d'un défi de présence.
pub const MAX_PROOF_LEN: u32 = 256 * 1024;
pub const MAX_HEADS_PER_MESSAGE: usize = 512;
pub const MAX_ROSTER_UPDATES: usize = 10_000;

/// Octets lus ou écrits entre deux vérifications de progression.
const IO_SLICE: usize = 32 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    /// Premier message d'une connexion, sur le premier flux.
    Hello(Hello),
    /// Un morceau d'un chunk: octets `[offset, offset + max_len)`.
    GetChunk {
        id: ChunkId,
        offset: u64,
        max_len: u32,
    },
    /// Lesquels de ces chunks le pair héberge-t-il **pour nous** ? (Hôtes seulement.)
    HaveChunks {
        ids: Vec<ChunkId>,
    },
    /// Un morceau d'un chunk à héberger. `offset` doit être l'endroit où en est l'hébergeur:
    /// s'il en est ailleurs (reprise après une coupure), il répond où reprendre.
    PutChunk {
        id: ChunkId,
        total: u64,
        offset: u64,
        bytes: Vec<u8>,
    },
    /// Dernière version de cet espace que le pair héberge **pour nous**. (Hôtes seulement.)
    HeadTip {
        space: SpaceId,
    },
    /// Versions d'un espace de numéro strictement supérieur à `after_seq` (toutes si `None`).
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
    /// Page des chunks que le pair héberge **pour nous**, par identifiant croissant, à partir de
    /// `after` (exclu). (Hôtes seulement.)
    ListHosted {
        after: Option<ChunkId>,
        limit: u32,
    },
    /// Demande à l'hébergeur d'oublier ces chunks, hébergés **pour nous** (ils ne sont plus
    /// référencés par aucune de nos versions). Un chunk qu'il n'a pas est ignoré. (Hôtes seulement.)
    DropChunks {
        ids: Vec<ChunkId>,
    },
    /// Défi de présence: prouver qu'on détient **maintenant** les octets `[offset, offset+len)` de
    /// ce chunk hébergé pour nous. La preuve dépend de `nonce` (tiré au hasard à chaque défi):
    /// elle ne peut ni être précalculée ni rejouée. (Hôtes seulement.)
    Challenge {
        id: ChunkId,
        nonce: [u8; 32],
        offset: u64,
        len: u32,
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
    /// Transferts suspendus (limite de débit à zéro ou plage horaire fermée): réessayer plus tard.
    Busy,
}

/// Un morceau de chunk et la taille totale du chunk.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChunkPart {
    pub total: u64,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

/// Où en est un dépôt de chunk chez l'hébergeur.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutProgress {
    /// Prochain octet attendu par l'hébergeur.
    pub next_offset: u64,
    /// Le chunk est complet, vérifié et hébergé.
    pub complete: bool,
    /// Il n'était pas hébergé avant ce dépôt (seulement significatif si `complete`).
    pub newly: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Response {
    Hello(Hello),
    /// Le morceau demandé, ou `None` si le pair n'a pas ce chunk.
    Chunk(Option<ChunkPart>),
    Have(Vec<bool>),
    Put(PutProgress),
    Stored,
    /// Réponse à un défi: la preuve, ou `None` si le chunk n'est pas (ou plus) hébergé intact.
    Proof(Option<Hash>),
    /// Une page d'identifiants hébergés; `more` s'il en reste après le dernier.
    HostedList {
        ids: Vec<ChunkId>,
        more: bool,
    },
    /// Nombre de chunks effectivement supprimés.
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

/// Écrit une trame. Chaque tranche doit passer en moins de `stall`: un pair qui ne lit plus
/// (ou un lien coupé) fait échouer l'écriture au lieu de la bloquer indéfiniment.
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

/// Lit une trame de `max` octets au plus. Chaque tranche doit arriver en moins de `stall`.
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
    let mut buf = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        let end = (filled + IO_SLICE).min(len);
        timeout(stall, reader.read_exact(&mut buf[filled..end]))
            .await
            .map_err(|_| NetError::Timeout)??;
        filled = end;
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
        // Un pair annonce 3 Gio: on refuse sans lire ni allouer.
        a.write_all(&(3_000_000_000u32).to_be_bytes())
            .await
            .unwrap();
        let err = read_frame::<_, Request>(&mut b, MAX_FRAME, STALL)
            .await
            .unwrap_err();
        assert!(matches!(err, NetError::TooLarge), "{err}");
        // La limite d'avant authentification est plus stricte.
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
        drop(a); // flux coupé en plein message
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
        // Le délai mesure l'absence de progrès, pas la durée: 12 tranches espacées de 120 ms
        // (1,4 s au total) passent avec un délai de stagnation de 400 ms.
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
            .expect("un flux lent mais continu ne doit pas échouer");
        writer.await.unwrap();
        assert!(started.elapsed() > Duration::from_millis(1000));
        assert!(matches!(got, Response::Chunk(Some(_))));
    }

    #[tokio::test]
    async fn a_peer_that_stops_midway_times_out() {
        let (mut a, mut b) = tokio::io::duplex(1 << 16);
        a.write_all(&1000u32.to_be_bytes()).await.unwrap();
        a.write_all(&[0u8; 100]).await.unwrap(); // puis plus rien, connexion ouverte
        let err = read_frame::<_, Request>(&mut b, MAX_FRAME, Duration::from_millis(300))
            .await
            .unwrap_err();
        assert!(matches!(err, NetError::Timeout), "{err}");
        drop(a);
    }
}

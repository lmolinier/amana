//! Le port par lequel le réseau accède aux données du nœud.
//!
//! `amana-net` ne connaît ni le disque ni l'état du nœud: il appelle ce trait. Les méthodes
//! sont synchrones et rapides (accès locaux); le réseau les exécute hors de ses tâches
//! asynchrones.

use amana_community::{CommunityId, CommunityUpdate};
use amana_crypto::Hash;
use amana_identity::{DeviceId, MemberId};
use amana_library::{Head, SpaceId};
use amana_storage::ChunkId;

use crate::{wire::PutProgress, AuthError, Hello, PeerAccess};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error("non autorisé")]
    NotAuthorized,
    #[error("quota d'hébergement dépassé ({used} octets utilisés sur {quota})")]
    QuotaExceeded { used: u64, quota: u64 },
    #[error("requête invalide: {0}")]
    Invalid(String),
    #[error("conflit")]
    Conflict,
    #[error("erreur interne: {0}")]
    Internal(String),
}

pub trait Backend: Send + Sync + 'static {
    /// Notre propre message d'ouverture.
    fn hello(&self) -> Hello;

    /// Décide ce que `remote` (authentifié par le transport) peut faire, d'après son `hello`.
    fn authorize(&self, remote: &DeviceId, hello: &Hello) -> Result<PeerAccess, AuthError>;

    /// L'accès accordé tient-il toujours ? Appelé à chaque requête: une révocation coupe
    /// aussi les connexions déjà ouvertes.
    fn revalidate(&self, access: &PeerAccess) -> bool;

    /// Ce pair peut-il lire les versions de cet espace ?
    fn may_read_space(&self, access: &PeerAccess, space: &SpaceId) -> bool;

    fn get_chunk(&self, id: &ChunkId) -> Result<Option<Vec<u8>>, BackendError>;

    /// Un morceau d'un chunk: `(taille totale, octets [offset, offset + len))`. `None` si absent.
    /// L'implémentation doit éviter de lire tout le chunk à chaque morceau.
    fn get_chunk_range(
        &self,
        id: &ChunkId,
        offset: u64,
        len: usize,
    ) -> Result<Option<(u64, Vec<u8>)>, BackendError>;

    /// Lesquels de ces chunks hébergeons-nous **pour `owner`** ? Un chunk simplement présent dans
    /// notre cache ne compte pas: l'hébergement est un engagement (il compte dans le quota).
    fn have_chunks(&self, owner: &MemberId, ids: &[ChunkId]) -> Result<Vec<bool>, BackendError>;

    /// Page (triée) des chunks hébergés pour `owner`, après `after` exclu: au plus `limit`
    /// identifiants, et `true` s'il en reste.
    fn list_hosted(
        &self,
        owner: &MemberId,
        after: Option<&ChunkId>,
        limit: usize,
    ) -> Result<(Vec<ChunkId>, bool), BackendError>;

    /// Oublie ces chunks hébergés pour `owner`. Renvoie combien ont été supprimés.
    fn drop_hosted(&self, owner: &MemberId, ids: &[ChunkId]) -> Result<usize, BackendError>;

    /// Preuve de présence d'un chunk hébergé pour `owner`: voir [`crate::challenge_proof`].
    ///
    /// `None` si le chunk n'est pas hébergé, ou s'il est altéré sur le disque (l'hébergeur le
    /// supprime alors: l'hébergement doit pouvoir se réparer). `Invalid` si la fenêtre dépasse le
    /// chunk.
    fn prove_chunk(
        &self,
        owner: &MemberId,
        id: &ChunkId,
        nonce: &[u8; 32],
        offset: u64,
        len: u32,
    ) -> Result<Option<amana_crypto::Hash>, BackendError>;

    /// Reçoit un morceau d'un chunk à héberger pour `owner`.
    ///
    /// Les morceaux arrivent dans l'ordre; si `offset` n'est pas l'endroit où l'on en est (reprise
    /// après une coupure), on répond simplement où reprendre. Quand le chunk est complet, son hash
    /// est vérifié avant de l'héberger. Le quota est réservé dès le premier morceau.
    fn put_chunk_part(
        &self,
        owner: &MemberId,
        id: ChunkId,
        total: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<PutProgress, BackendError>;

    /// Dernière version de cet espace que nous hébergeons **pour `owner`**.
    fn head_tip(
        &self,
        owner: &MemberId,
        space: &SpaceId,
    ) -> Result<Option<(u64, Hash)>, BackendError>;

    fn heads_after(
        &self,
        space: &SpaceId,
        after_seq: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Head>, BackendError>;

    /// Héberge des versions pour `owner` (déjà vérifiées par le réseau: signature, auteur).
    fn put_heads(&self, owner: &MemberId, heads: &[Head]) -> Result<(), BackendError>;

    fn roster(&self, community: &CommunityId) -> Result<Vec<CommunityUpdate>, BackendError>;
    /// Applique des mises à jour d'annuaire. Renvoie (appliquées, refusées).
    fn apply_roster(
        &self,
        community: &CommunityId,
        updates: Vec<CommunityUpdate>,
    ) -> Result<(usize, usize), BackendError>;

    /// (octets utilisés, quota) de l'hébergement offert à `owner`.
    fn hosting_status(&self, owner: &MemberId) -> (u64, u64);
}

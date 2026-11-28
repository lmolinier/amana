//! Objets de transfert: ce que le nœud montre à ses clients (CLI, interface web).
//!
//! Ils ne contiennent jamais de clé ni de secret.

use amana_community::{Community, Role};
use amana_identity::MemberId;
use amana_library::{EntryInfo, EntryKind, FileInfo, HeadInfo, Space};
use amana_shared_kernel::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusInfo {
    pub member_id: String,
    pub fingerprint: String,
    pub spaces: usize,
    pub communities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceSummary {
    pub name: String,
    pub id: String,
    /// `true` si ce nœud est propriétaire (peut écrire).
    pub owned: bool,
    pub epoch: u32,
}

impl SpaceSummary {
    pub(crate) fn of(name: &str, space: &Space, me: &MemberId) -> Self {
        Self {
            name: name.to_string(),
            id: space.id().to_string(),
            owned: space.is_owned_by(me),
            epoch: space.current_epoch().as_u32(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSummary {
    pub size: u64,
    pub chunks: usize,
    pub content_hash: String,
    pub modified: u64,
}

impl From<FileInfo> for FileSummary {
    fn from(info: FileInfo) -> Self {
        Self {
            size: info.size,
            chunks: info.chunk_count,
            content_hash: info.content_hash.to_string(),
            modified: info.modified.as_secs(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryDto {
    pub name: String,
    /// `"file"` ou `"dir"`.
    pub kind: String,
    pub size: Option<u64>,
    pub modified: Option<u64>,
}

impl From<EntryInfo> for EntryDto {
    fn from(e: EntryInfo) -> Self {
        Self {
            name: e.name,
            kind: match e.kind {
                EntryKind::File => "file",
                EntryKind::Directory => "dir",
            }
            .to_string(),
            size: e.size,
            modified: e.modified.map(Timestamp::as_secs),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionDto {
    pub version: String,
    pub seq: u64,
    pub timestamp: u64,
    pub author: String,
}

impl From<HeadInfo> for VersionDto {
    fn from(h: HeadInfo) -> Self {
        Self {
            version: h.version.to_string(),
            seq: h.seq,
            timestamp: h.timestamp.as_secs(),
            author: h.author.short(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommunitySummary {
    pub name: String,
    pub id: String,
    pub members: usize,
    /// Rôle de ce nœud: `"admin"`, `"member"` ou `"revoked"`.
    pub my_role: String,
}

impl CommunitySummary {
    pub(crate) fn of(community: &Community, me: &MemberId, now: Timestamp) -> Self {
        Self {
            name: community.name().to_string(),
            id: community.id().to_string(),
            members: community.roster(now).len(),
            my_role: if community.is_revoked(me, now) {
                "revoked"
            } else {
                match community.role_of(me, now) {
                    Some(Role::Admin) => "admin",
                    _ => "member",
                }
            }
            .to_string(),
        }
    }
}

/// Identité publique de ce nœud, à communiquer pour recevoir un partage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityInfo {
    pub member_id: String,
    pub fingerprint: String,
    /// Jeton `amana-member:…` à transmettre à qui veut vous partager un espace.
    pub member_token: String,
}

/// Un jeton à transmettre, avec la consigne qui l'accompagne.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenInfo {
    pub token: String,
    pub note: String,
}

/// Résultat de `community join`: la demande à renvoyer à l'administrateur.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinStarted {
    pub token: String,
    /// Empreinte de ce nœud, à annoncer à l'administrateur par un autre canal.
    pub fingerprint: String,
    pub community: String,
}

/// Ce que l'administrateur doit vérifier avant d'admettre un demandeur.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinInfo {
    pub fingerprint: String,
    /// Nom de la communauté visée, si elle est connue de ce nœud.
    pub community: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberDto {
    pub member_id: String,
    pub role: String,
    pub is_me: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub applied: usize,
    pub rejected: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReaderDto {
    pub member_id: String,
    pub fingerprint: String,
}

/// Partage créé: le jeton à transmettre et l'empreinte du destinataire à vérifier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareInfo {
    pub token: String,
    pub recipient_fingerprint: String,
}

/// Nouveau partage à remettre à un lecteur resté, après une rotation de clé.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegrantDto {
    pub member_id: String,
    pub fingerprint: String,
    pub token: String,
}

/// Un pair connu.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    /// Identifiant réseau de l'appareil (clé publique en hexadécimal).
    pub device: String,
    /// Membre auquel il appartient, connu après une connexion réussie.
    pub member: Option<String>,
    pub label: String,
    pub connected: bool,
    /// Ce pair accepte-t-il de nous héberger ?
    pub can_host: bool,
    /// Chemin de la connexion en cours: `direct`, `relais` ou `inconnu`.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetInfo {
    pub device: String,
    /// Billet `amana-peer:…` à donner pour qu'un autre nœud se connecte à celui-ci.
    pub ticket: String,
    pub addresses: Vec<String>,
    /// Relais de traversée de NAT utilisé, s'il y en a un.
    #[serde(default)]
    pub relay: Option<String>,
    /// Adresses joignables depuis Internet (redirection automatique ou manuelle).
    #[serde(default)]
    pub public_addresses: Vec<String>,
    /// Service de rendez-vous configuré, et l'état de la dernière publication.
    #[serde(default)]
    pub rendezvous: Option<RendezvousStatus>,
    pub peers: Vec<PeerInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RendezvousStatus {
    pub url: String,
    /// Dernière publication réussie (secondes Unix).
    pub last_published: Option<u64>,
    /// Dernière erreur, si la dernière tentative a échoué.
    pub last_error: Option<String>,
}

/// Résultat de la réplication d'un espace chez un hébergeur.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostReport {
    pub host: String,
    pub space: String,
    pub heads_sent: usize,
    pub chunks_sent: usize,
    pub bytes_sent: u64,
    /// Rien à envoyer: l'hébergeur a déjà la dernière version.
    pub skipped: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub peers_reached: usize,
    pub unreachable: Vec<String>,
    pub rosters_applied: usize,
    pub heads_fetched: usize,
    pub replications: Vec<HostReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullReport {
    pub heads_fetched: usize,
    pub chunks_fetched: usize,
    pub already_local: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedOwner {
    pub member: String,
    pub used: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostingInfo {
    /// Quota offert à chaque membre, en octets.
    pub quota: u64,
    pub owners: Vec<HostedOwner>,
}

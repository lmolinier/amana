//! Qui est le pair en face, et qu'a-t-il le droit de faire ?

use amana_community::{CommunityId, MembershipCert};
use amana_identity::{DeviceCert, DeviceId, MemberId};
use serde::{Deserialize, Serialize};

use crate::wire::PROTOCOL_VERSION;

/// Message d'ouverture, échangé dans les deux sens au début de chaque connexion.
///
/// Il prouve **qui** parle: l'appareil (clé du transport) appartient à un membre (certificat
/// d'appareil signé par ce membre), qui appartient à des communautés (certificats signés par
/// leurs administrateurs).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hello {
    pub version: u16,
    pub device: DeviceCert,
    pub memberships: Vec<MembershipCert>,
}

impl Hello {
    pub fn new(device: DeviceCert, memberships: Vec<MembershipCert>) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            device,
            memberships,
        }
    }
}

/// Ce qu'un pair authentifié peut faire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerAccess {
    pub member: MemberId,
    pub device: DeviceId,
    /// Communautés que nous avons en commun, certificat vérifié.
    pub communities: Vec<CommunityId>,
    /// Ce pair est un lecteur de l'un de **mes** espaces (partage reçu).
    pub reads_my_spaces: bool,
    /// Je lis au moins un espace dont ce pair est propriétaire.
    pub owns_spaces_i_read: bool,
    /// Autre appareil du **même membre que moi** (par exemple mon téléphone).
    pub same_member: bool,
}

impl PeerAccess {
    pub fn is_community_member(&self) -> bool {
        !self.communities.is_empty()
    }

    /// Lire les chunks et les versions que je détiens.
    pub fn can_read(&self) -> bool {
        self.same_member || self.is_community_member() || self.reads_my_spaces
    }

    /// Me confier des chunks à héberger (sauvegarde croisée).
    pub fn can_host(&self) -> bool {
        self.same_member || self.is_community_member()
    }

    /// Puis-je demander des chunks et des versions à ce pair ? (Côté client; à ne pas confondre
    /// avec [`PeerAccess::can_read`], qui dit ce que **lui** peut lire chez **moi**.)
    pub fn can_fetch_from(&self) -> bool {
        self.same_member || self.is_community_member() || self.owns_spaces_i_read
    }

    pub fn shares_community(&self, community: &CommunityId) -> bool {
        self.communities.contains(community)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("version de protocole non prise en charge: {0}")]
    UnsupportedVersion(u16),
    #[error("certificat d'appareil invalide")]
    InvalidDeviceCert,
    #[error("le certificat ne correspond pas à l'appareil connecté")]
    DeviceMismatch,
    #[error("aucune relation de confiance avec ce pair")]
    NotAuthorized,
}

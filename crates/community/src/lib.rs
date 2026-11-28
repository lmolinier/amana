//! Contexte **Community**: le cercle de confiance.
//!
//! Une communauté décide *qui a le droit d'héberger et d'échanger des chunks*. Elle ne
//! donne aucun accès aux données: celui-ci passe par les clés d'espaces (contexte
//! Library).
//!
//! # Modèle de confiance
//!
//! - Le **fondateur** est la racine de confiance (comme une autorité de certification).
//!   L'identifiant de la communauté est calculé depuis sa clé publique, le nom et un
//!   nonce: on ne peut pas le falsifier sans changer d'identifiant.
//! - Le fondateur nomme les **administrateurs**. Un administrateur peut inviter,
//!   admettre et retirer des membres ordinaires. Seul le fondateur retire un
//!   administrateur, et personne ne retire le fondateur.
//! - Chaque membre détient un [`MembershipCert`] signé par un administrateur. Les pairs se
//!   vérifient entre eux avec [`Community::authorize_peer`], sans serveur central.
//! - Les révocations sont **monotones**: une clé révoquée ne peut pas revenir.
//!
//! # Invitation
//!
//! 1. Un administrateur crée une [`Invitation`] (jeton secret à usage unique, à transmettre
//!    hors bande, par exemple en QR).
//! 2. Le futur membre répond par une [`JoinRequest`] qui prouve la connaissance du jeton
//!    et la possession de sa clé.
//! 3. L'administrateur compare l'empreinte du demandeur
//!    ([`amana_identity::MemberPublic::fingerprint`]) avec celle annoncée à voix haute
//!    ou par QR, puis appelle [`Community::admit`].
//! 4. Le nouveau membre vérifie le certificat reçu avec [`Community::join`].

mod community;
mod error;
mod model;

pub use community::{Community, CommunityEvent, CommunityUpdate};
pub use error::CommunityError;
pub use model::{
    CommunityId, CommunityRoot, Invitation, JoinRequest, JoinRequestBody, MembershipBody,
    MembershipCert, Revocation, RevocationBody, Role,
};

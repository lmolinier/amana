//! Contexte **Identity**: qui est qui, et avec quelles clés.
//!
//! - [`MemberSeed`]: secret racine d'un membre, sauvegardable en 24 mots (BIP39).
//! - [`MemberIdentity`]: clés dérivées de la graine (signature + échange).
//! - [`MemberPublic`] / [`MemberId`]: ce que les autres voient.
//! - [`DeviceIdentity`] / [`DeviceCert`]: un appareil reçoit un certificat signé par le
//!   membre; sa perte se traite en révoquant l'appareil, sans changer d'identité.

mod device;
mod error;
mod member;
mod seed;

pub use device::{DeviceCert, DeviceCertBody, DeviceId, DeviceIdentity};
pub use error::IdentityError;
pub use member::{MemberId, MemberIdentity, MemberPublic};
pub use seed::MemberSeed;

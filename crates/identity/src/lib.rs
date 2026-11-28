//! Contexte **Identity**: who is who, and with which keys.
//!
//! - [`MemberSeed`]: a member's root secret, backed up as 24 words (BIP39).
//! - [`MemberIdentity`]: keys derived from the seed (signing + exchange).
//! - [`MemberPublic`] / [`MemberId`]: what others see.
//! - [`DeviceIdentity`] / [`DeviceCert`]: a device receives a certificate signed by the
//!   member; losing it is handled by revoking the device, without changing identity.

mod device;
mod error;
mod member;
mod seed;

pub use device::{DeviceCert, DeviceCertBody, DeviceId, DeviceIdentity};
pub use error::IdentityError;
pub use member::{MemberId, MemberIdentity, MemberPublic};
pub use seed::MemberSeed;

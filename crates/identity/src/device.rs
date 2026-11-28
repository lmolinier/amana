use amana_crypto::{Signature, SigningKey, VerifyingKey};
use amana_shared_kernel::{canonical, Timestamp};
use serde::{Deserialize, Serialize};

use crate::{IdentityError, MemberId, MemberIdentity};

const CTX_DEVICE_CERT: &str = "amana/v1/device-cert";
const MAX_NAME_LEN: usize = 64;

/// Identifiant d'un appareil: sa clé publique de signature (aussi son identité réseau).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DeviceId(VerifyingKey);

impl DeviceId {
    pub const fn from_verifying_key(key: VerifyingKey) -> Self {
        Self(key)
    }

    /// Depuis les octets de la clé publique (par exemple l'identifiant d'un transport réseau).
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(VerifyingKey::from_bytes(bytes))
    }

    pub const fn verifying_key(&self) -> &VerifyingKey {
        &self.0
    }
}

impl std::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

/// Clé d'un appareil. Sur mobile, elle vit dans le Keystore ou la Secure Enclave;
/// ce type est la version logicielle utilisée par le daemon et la CLI.
#[derive(Clone)]
pub struct DeviceIdentity {
    signing: SigningKey,
}

impl DeviceIdentity {
    pub fn generate() -> Self {
        Self {
            signing: SigningKey::generate(),
        }
    }

    /// Reconstruit une clé d'appareil depuis sa graine (conservée chiffrée par le nœud).
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_seed(seed),
        }
    }

    /// Graine de la clé, pour la conserver chiffrée ou la donner à un transport réseau.
    pub fn expose_seed(&self) -> &[u8; 32] {
        self.signing.expose_seed()
    }

    pub fn id(&self) -> DeviceId {
        DeviceId(self.signing.verifying_key())
    }

    pub fn sign(&self, context: &str, message: &[u8]) -> Signature {
        self.signing.sign(context, message)
    }
}

/// Contenu signé d'un certificat d'appareil.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCertBody {
    pub member: MemberId,
    pub device: DeviceId,
    pub name: String,
    pub issued_at: Timestamp,
    pub expires_at: Option<Timestamp>,
}

/// Certificat: « ce membre autorise cet appareil à agir pour lui ».
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCert {
    pub body: DeviceCertBody,
    pub signature: Signature,
}

impl DeviceCert {
    /// Vérifie la signature du membre et la validité temporelle.
    pub fn verify(&self, now: Timestamp) -> Result<(), IdentityError> {
        let bytes = canonical::encode(&self.body).map_err(|_| IdentityError::Encoding)?;
        self.body
            .member
            .verify(CTX_DEVICE_CERT, &bytes, &self.signature)?;
        if let Some(exp) = self.body.expires_at {
            if now >= exp {
                return Err(IdentityError::Expired);
            }
        }
        Ok(())
    }
}

impl MemberIdentity {
    /// Émet un certificat pour un appareil. `ttl_secs = None` signifie sans expiration.
    pub fn certify_device(
        &self,
        device: DeviceId,
        name: &str,
        now: Timestamp,
        ttl_secs: Option<u64>,
    ) -> Result<DeviceCert, IdentityError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_LEN {
            return Err(IdentityError::InvalidDeviceName);
        }
        let body = DeviceCertBody {
            member: self.id(),
            device,
            name: name.to_string(),
            issued_at: now,
            expires_at: ttl_secs.map(|t| now.plus_secs(t)),
        };
        let bytes = canonical::encode(&body).map_err(|_| IdentityError::Encoding)?;
        let signature = self.sign(CTX_DEVICE_CERT, &bytes);
        Ok(DeviceCert { body, signature })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemberSeed;

    fn now() -> Timestamp {
        Timestamp::from_secs(1_000)
    }

    #[test]
    fn a_device_key_is_rebuilt_from_its_seed() {
        let a = DeviceIdentity::generate();
        let b = DeviceIdentity::from_seed(*a.expose_seed());
        assert_eq!(a.id(), b.id());
        assert_eq!(
            DeviceId::from_bytes(*a.id().verifying_key().as_bytes()),
            a.id()
        );
    }

    #[test]
    fn issued_certificate_verifies() {
        let alice = MemberSeed::generate().identity();
        let phone = DeviceIdentity::generate();
        let cert = alice
            .certify_device(phone.id(), "Téléphone de Alice", now(), None)
            .unwrap();
        assert!(cert.verify(now()).is_ok());
        assert_eq!(cert.body.member, alice.id());
        assert_eq!(cert.body.device, phone.id());
    }

    #[test]
    fn tampered_certificate_is_rejected() {
        let alice = MemberSeed::generate().identity();
        let mut cert = alice
            .certify_device(DeviceIdentity::generate().id(), "NAS", now(), None)
            .unwrap();
        cert.body.name = "Autre".into();
        assert_eq!(cert.verify(now()), Err(IdentityError::InvalidSignature));
    }

    #[test]
    fn certificate_cannot_be_reassigned_to_another_device() {
        let alice = MemberSeed::generate().identity();
        let mut cert = alice
            .certify_device(DeviceIdentity::generate().id(), "NAS", now(), None)
            .unwrap();
        cert.body.device = DeviceIdentity::generate().id();
        assert!(cert.verify(now()).is_err());
    }

    #[test]
    fn forged_by_another_member_is_rejected() {
        let alice = MemberSeed::generate().identity();
        let eve = MemberSeed::generate().identity();
        let mut cert = eve
            .certify_device(DeviceIdentity::generate().id(), "NAS", now(), None)
            .unwrap();
        cert.body.member = alice.id();
        assert!(cert.verify(now()).is_err());
    }

    #[test]
    fn expiry_is_enforced() {
        let alice = MemberSeed::generate().identity();
        let cert = alice
            .certify_device(DeviceIdentity::generate().id(), "NAS", now(), Some(60))
            .unwrap();
        assert!(cert.verify(now().plus_secs(59)).is_ok());
        assert_eq!(
            cert.verify(now().plus_secs(60)),
            Err(IdentityError::Expired)
        );
    }

    #[test]
    fn device_name_is_validated() {
        let alice = MemberSeed::generate().identity();
        let id = DeviceIdentity::generate().id();
        assert!(alice.certify_device(id, "   ", now(), None).is_err());
        assert!(alice
            .certify_device(id, &"x".repeat(65), now(), None)
            .is_err());
    }
}

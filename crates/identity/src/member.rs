use std::fmt;

use amana_crypto::{
    kdf, seal, ExchangePublic, ExchangeSecret, Hash, Signature, SigningKey, SymmetricKey,
    VerifyingKey,
};
use serde::{Deserialize, Serialize};

use crate::{IdentityError, MemberSeed};

const LABEL_SIGNING: &str = "amana/v1/member/signing";
const LABEL_EXCHANGE: &str = "amana/v1/member/exchange";
const LABEL_SPACE_ROOT: &str = "amana/v1/member/space-root";
const LABEL_LOCAL_ROOT: &str = "amana/v1/member/local-root";

/// Identifiant d'un membre: sa clé publique de signature.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MemberId(VerifyingKey);

impl MemberId {
    pub const fn from_verifying_key(key: VerifyingKey) -> Self {
        Self(key)
    }

    pub const fn verifying_key(&self) -> &VerifyingKey {
        &self.0
    }

    /// Vérifie une signature produite par ce membre.
    pub fn verify(
        &self,
        context: &str,
        message: &[u8],
        signature: &Signature,
    ) -> Result<(), IdentityError> {
        self.0
            .verify(context, message, signature)
            .map_err(|_| IdentityError::InvalidSignature)
    }

    /// Forme courte pour les logs et l'affichage (8 caractères hexadécimaux).
    pub fn short(&self) -> String {
        hex_prefix(self.0.as_bytes())
    }
}

impl fmt::Debug for MemberId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MemberId({})", self.short())
    }
}

impl fmt::Display for MemberId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// Ce que les autres doivent connaître d'un membre pour lui parler en confiance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberPublic {
    pub id: MemberId,
    pub exchange: ExchangePublic,
}

impl MemberPublic {
    /// Empreinte à comparer à voix haute ou par QR lors d'une invitation:
    /// 8 groupes de 4 caractères hexadécimaux.
    pub fn fingerprint(&self) -> String {
        let h = Hash::of_parts(&[
            b"amana/v1/fingerprint",
            self.id.verifying_key().as_bytes(),
            self.exchange.as_bytes(),
        ]);
        h.as_bytes()[..16]
            .chunks(2)
            .map(hex::encode)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Clés d'un membre, dérivées de sa [`MemberSeed`].
#[derive(Clone)]
pub struct MemberIdentity {
    signing: SigningKey,
    exchange: ExchangeSecret,
    space_root: SymmetricKey,
    local_root: SymmetricKey,
}

impl MemberIdentity {
    pub(crate) fn from_seed(seed: &MemberSeed) -> Self {
        Self {
            signing: SigningKey::from_seed(kdf::derive_bytes(seed.as_bytes(), LABEL_SIGNING)),
            exchange: ExchangeSecret::from_seed(kdf::derive_bytes(seed.as_bytes(), LABEL_EXCHANGE)),
            space_root: kdf::derive_symmetric_key(seed.as_bytes(), LABEL_SPACE_ROOT),
            local_root: kdf::derive_symmetric_key(seed.as_bytes(), LABEL_LOCAL_ROOT),
        }
    }

    /// Clé pour protéger les données **locales** de ce membre (état du nœud) au repos.
    ///
    /// Dérivée de la graine, elle ne quitte jamais l'appareil: elle chiffre des fichiers
    /// que personne d'autre ne doit lire. `label` sépare les usages.
    pub fn derive_local_key(&self, label: &str) -> SymmetricKey {
        kdf::derive_symmetric_key(
            self.local_root.as_bytes(),
            &format!("amana/v1/local/{label}"),
        )
    }

    /// Clé d'un espace dont ce membre est propriétaire, pour une époque donnée.
    ///
    /// Elle est **dérivée** de la graine: retrouver son identité depuis les 24 mots
    /// suffit à retrouver les clés de tous ses espaces, sans autre sauvegarde. Les
    /// lecteurs, eux, les reçoivent par un partage.
    pub fn derive_space_key(&self, space: &[u8], epoch: u32) -> SymmetricKey {
        let label = format!("amana/v1/space-key/{}/{epoch}", hex::encode(space));
        kdf::derive_symmetric_key(self.space_root.as_bytes(), &label)
    }

    pub fn id(&self) -> MemberId {
        MemberId(self.signing.verifying_key())
    }

    pub fn public(&self) -> MemberPublic {
        MemberPublic {
            id: self.id(),
            exchange: self.exchange.public(),
        }
    }

    pub fn sign(&self, context: &str, message: &[u8]) -> Signature {
        self.signing.sign(context, message)
    }

    /// Ouvre une enveloppe HPKE adressée à ce membre. La clé privée ne sort pas.
    pub fn open_sealed(
        &self,
        info: &[u8],
        aad: &[u8],
        sealed: &[u8],
    ) -> Result<Vec<u8>, amana_crypto::CryptoError> {
        seal::open_with(&self.exchange, info, aad, sealed)
    }
}

impl fmt::Debug for MemberIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MemberIdentity({})", self.id().short())
    }
}

fn hex_prefix(bytes: &[u8; 32]) -> String {
    hex::encode(&bytes[..4])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_deterministic_from_seed() {
        let seed = MemberSeed::from_bytes([42; 32]);
        assert_eq!(seed.identity().public(), seed.identity().public());
    }

    #[test]
    fn signing_and_exchange_keys_are_independent() {
        let id = MemberSeed::from_bytes([1; 32]).identity().public();
        assert_ne!(id.id.verifying_key().as_bytes(), id.exchange.as_bytes());
    }

    #[test]
    fn different_seeds_give_different_members() {
        let a = MemberSeed::generate().identity();
        let b = MemberSeed::generate().identity();
        assert_ne!(a.id(), b.id());
        assert_ne!(a.public().fingerprint(), b.public().fingerprint());
    }

    #[test]
    fn member_signature_verifies_through_member_id() {
        let alice = MemberSeed::generate().identity();
        let sig = alice.sign("ctx", b"m");
        assert!(alice.id().verify("ctx", b"m", &sig).is_ok());
        assert!(alice.id().verify("ctx", b"x", &sig).is_err());
    }

    #[test]
    fn space_keys_are_derived_deterministically_and_separated() {
        let seed = MemberSeed::from_bytes([8; 32]);
        let a = seed.identity().derive_space_key(b"espace-1", 0);
        assert_eq!(a, seed.identity().derive_space_key(b"espace-1", 0));
        assert_ne!(a, seed.identity().derive_space_key(b"espace-1", 1));
        assert_ne!(a, seed.identity().derive_space_key(b"espace-2", 0));
        let other = MemberSeed::from_bytes([9; 32]).identity();
        assert_ne!(a, other.derive_space_key(b"espace-1", 0));
    }

    #[test]
    fn local_keys_are_deterministic_separated_and_distinct_from_space_keys() {
        let seed = MemberSeed::from_bytes([4; 32]);
        let a = seed.identity().derive_local_key("state");
        assert_eq!(a, seed.identity().derive_local_key("state"));
        assert_ne!(a, seed.identity().derive_local_key("autre"));
        assert_ne!(a, seed.identity().derive_space_key(b"state", 0));
    }

    #[test]
    fn fingerprint_format() {
        let fp = MemberSeed::generate().identity().public().fingerprint();
        let groups: Vec<_> = fp.split(' ').collect();
        assert_eq!(groups.len(), 8);
        assert!(groups.iter().all(|g| g.len() == 4));
    }

    #[test]
    fn sealed_message_opens_only_for_recipient() {
        let alice = MemberSeed::generate().identity();
        let eve = MemberSeed::generate().identity();
        let sealed =
            amana_crypto::seal::seal_to(&alice.public().exchange, b"i", b"a", b"x").unwrap();
        assert_eq!(alice.open_sealed(b"i", b"a", &sealed).unwrap(), b"x");
        assert!(eve.open_sealed(b"i", b"a", &sealed).is_err());
    }
}

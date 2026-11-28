//! Enveloppe de clé par HPKE (RFC 9180).
//!
//! Mode « base », KEM DHKEM(X25519, HKDF-SHA256), KDF HKDF-SHA256, AEAD ChaCha20-Poly1305.
//! Sert à remettre une clé (par exemple une clé d'espace) à un destinataire identifié
//! par sa clé publique d'échange.

use hpke::{
    aead::ChaCha20Poly1305, kdf::HkdfSha256, kem::X25519HkdfSha256, Deserializable,
    Kem as KemTrait, OpModeR, OpModeS, Serializable,
};
use serde::{Deserialize, Serialize};
use zeroize::ZeroizeOnDrop;

use crate::{random_bytes, CryptoError};

type Kem = X25519HkdfSha256;
type Kdf = HkdfSha256;
type Aead = ChaCha20Poly1305;

const ENC_LEN: usize = 32;

/// Clé privée d'échange. Conservée sous forme de matériel de dérivation (`ikm`),
/// la paire de clés HPKE est recalculée à l'usage.
#[derive(Clone, ZeroizeOnDrop)]
pub struct ExchangeSecret {
    ikm: [u8; 32],
}

impl ExchangeSecret {
    pub fn generate() -> Self {
        Self {
            ikm: random_bytes(),
        }
    }

    pub fn from_seed(ikm: [u8; 32]) -> Self {
        Self { ikm }
    }

    pub fn public(&self) -> ExchangePublic {
        let (_, pk) = Kem::derive_keypair(&self.ikm);
        let mut out = [0u8; 32];
        out.copy_from_slice(&pk.to_bytes());
        ExchangePublic(out)
    }
}

impl std::fmt::Debug for ExchangeSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExchangeSecret(<masquée>)")
    }
}

/// Clé publique d'échange (X25519).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExchangePublic([u8; 32]);

impl ExchangePublic {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Debug for ExchangePublic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ExchangePublic({})", hex::encode(&self.0[..4]))
    }
}

/// Chiffre `plaintext` pour `recipient`. Sortie: `clé encapsulée (32 octets) || chiffré`.
///
/// `info` et `aad` lient l'enveloppe à son usage: il faut fournir les mêmes valeurs
/// pour l'ouvrir.
pub fn seal_to(
    recipient: &ExchangePublic,
    info: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let pk = <Kem as KemTrait>::PublicKey::from_bytes(&recipient.0)
        .map_err(|_| CryptoError::InvalidFormat("clé publique d'échange"))?;
    let mut rng = rand::rng();
    let (enc, ciphertext) = hpke::single_shot_seal::<Aead, Kdf, Kem, _>(
        &OpModeS::Base,
        &pk,
        info,
        plaintext,
        aad,
        &mut rng,
    )
    .map_err(|_| CryptoError::Seal)?;
    let mut out = Vec::with_capacity(ENC_LEN + ciphertext.len());
    out.extend_from_slice(&enc.to_bytes());
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Ouvre une enveloppe produite par [`seal_to`].
pub fn open_with(
    secret: &ExchangeSecret,
    info: &[u8],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < ENC_LEN {
        return Err(CryptoError::Seal);
    }
    let (enc_bytes, ciphertext) = sealed.split_at(ENC_LEN);
    let (sk, _) = Kem::derive_keypair(&secret.ikm);
    let enc =
        <Kem as KemTrait>::EncappedKey::from_bytes(enc_bytes).map_err(|_| CryptoError::Seal)?;
    hpke::single_shot_open::<Aead, Kdf, Kem>(&OpModeR::Base, &sk, &enc, info, ciphertext, aad)
        .map_err(|_| CryptoError::Seal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let secret = ExchangeSecret::generate();
        let sealed = seal_to(&secret.public(), b"info", b"aad", b"cle d'espace").unwrap();
        assert_eq!(
            open_with(&secret, b"info", b"aad", &sealed).unwrap(),
            b"cle d'espace"
        );
    }

    #[test]
    fn public_key_is_deterministic_from_seed() {
        assert_eq!(
            ExchangeSecret::from_seed([3; 32]).public(),
            ExchangeSecret::from_seed([3; 32]).public()
        );
    }

    #[test]
    fn other_recipient_cannot_open() {
        let alice = ExchangeSecret::generate();
        let eve = ExchangeSecret::generate();
        let sealed = seal_to(&alice.public(), b"i", b"a", b"x").unwrap();
        assert_eq!(open_with(&eve, b"i", b"a", &sealed), Err(CryptoError::Seal));
    }

    #[test]
    fn info_and_aad_are_bound() {
        let secret = ExchangeSecret::generate();
        let sealed = seal_to(&secret.public(), b"i", b"a", b"x").unwrap();
        assert!(open_with(&secret, b"autre", b"a", &sealed).is_err());
        assert!(open_with(&secret, b"i", b"autre", &sealed).is_err());
    }

    #[test]
    fn tampering_and_truncation_are_rejected() {
        let secret = ExchangeSecret::generate();
        let mut sealed = seal_to(&secret.public(), b"i", b"a", b"x").unwrap();
        assert!(open_with(&secret, b"i", b"a", &sealed[..10]).is_err());
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert!(open_with(&secret, b"i", b"a", &sealed).is_err());
    }
}

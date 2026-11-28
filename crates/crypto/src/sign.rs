use std::fmt;

use ed25519_dalek::Signer;
use serde::{
    de::{self, SeqAccess, Visitor},
    Deserialize, Deserializer, Serialize, Serializer,
};
use zeroize::ZeroizeOnDrop;

use crate::{random_bytes, CryptoError};

/// Clé de signature Ed25519 (graine de 32 octets, effacée à la destruction).
#[derive(Clone, ZeroizeOnDrop)]
pub struct SigningKey {
    seed: [u8; 32],
}

impl SigningKey {
    pub fn generate() -> Self {
        Self {
            seed: random_bytes(),
        }
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self { seed }
    }

    /// Graine de la clé, pour la conserver chiffrée ou la donner à un transport réseau.
    /// Ne jamais journaliser ni transmettre.
    pub fn expose_seed(&self) -> &[u8; 32] {
        &self.seed
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        let key = ed25519_dalek::SigningKey::from_bytes(&self.seed);
        VerifyingKey(key.verifying_key().to_bytes())
    }

    /// Signe `message` dans un contexte donné.
    ///
    /// Le contexte (par exemple `"amana/v1/head"`) est inclus dans les octets signés:
    /// une signature produite pour un usage ne peut pas être rejouée pour un autre.
    pub fn sign(&self, context: &str, message: &[u8]) -> Signature {
        let key = ed25519_dalek::SigningKey::from_bytes(&self.seed);
        let sig = key.sign(&framed(context, message));
        Signature(sig.to_bytes())
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SigningKey(<masquée>)")
    }
}

/// Clé publique Ed25519. Sert aussi d'identifiant (membre, appareil).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct VerifyingKey([u8; 32]);

impl VerifyingKey {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn verify(
        &self,
        context: &str,
        message: &[u8],
        signature: &Signature,
    ) -> Result<(), CryptoError> {
        let key = ed25519_dalek::VerifyingKey::from_bytes(&self.0)
            .map_err(|_| CryptoError::InvalidFormat("clé publique Ed25519"))?;
        let sig = ed25519_dalek::Signature::from_bytes(&signature.0);
        key.verify_strict(&framed(context, message), &sig)
            .map_err(|_| CryptoError::InvalidSignature)
    }
}

impl fmt::Debug for VerifyingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VerifyingKey({})", hex::encode(&self.0[..4]))
    }
}

impl fmt::Display for VerifyingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

/// Signature Ed25519 (64 octets).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Signature([u8; 64]);

impl Signature {
    /// Depuis les 64 octets d'une signature (lue sur le réseau, par exemple). Rien n'est vérifié ici.
    pub const fn from_bytes(bytes: [u8; 64]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 64] {
        &self.0
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signature({}…)", hex::encode(&self.0[..4]))
    }
}

impl Serialize for Signature {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for Signature {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SigVisitor;

        impl<'de> Visitor<'de> for SigVisitor {
            type Value = Signature;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("64 octets")
            }

            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Signature, E> {
                let arr: [u8; 64] = v
                    .try_into()
                    .map_err(|_| E::invalid_length(v.len(), &self))?;
                Ok(Signature(arr))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Signature, A::Error> {
                let mut arr = [0u8; 64];
                for (i, slot) in arr.iter_mut().enumerate() {
                    *slot = seq
                        .next_element()?
                        .ok_or_else(|| de::Error::invalid_length(i, &self))?;
                }
                Ok(Signature(arr))
            }
        }

        deserializer.deserialize_bytes(SigVisitor)
    }
}

fn framed(context: &str, message: &[u8]) -> Vec<u8> {
    assert!(context.len() <= u8::MAX as usize, "contexte trop long");
    let mut out = Vec::with_capacity(1 + context.len() + message.len());
    out.push(context.len() as u8);
    out.extend_from_slice(context.as_bytes());
    out.extend_from_slice(message);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_never_appear_in_debug_output() {
        let sk = SigningKey::generate();
        let shown = format!("{sk:?}");
        assert_eq!(shown, "SigningKey(<masquée>)");
        assert!(!shown.contains(&hex::encode(sk.expose_seed())));
        // La clé publique, elle, s'affiche (abrégée en Debug, entière en Display).
        let vk = sk.verifying_key();
        assert!(format!("{vk:?}").starts_with("VerifyingKey("));
        assert_eq!(format!("{vk}").len(), 64);
    }

    #[test]
    fn signatures_roundtrip_through_the_wire_format_and_reject_bad_lengths() {
        let sk = SigningKey::generate();
        let sig = sk.sign("ctx", b"m");
        let bytes = postcard::to_stdvec(&sig).unwrap();
        let back: Signature = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(back, sig);
        assert_eq!(back.as_bytes().len(), 64);
        assert!(sk.verifying_key().verify("ctx", b"m", &back).is_ok());
        // Trop court: refusé, pas complété.
        assert!(postcard::from_bytes::<Signature>(&bytes[..bytes.len() - 1]).is_err());
        let json = serde_json::to_string(&sig).unwrap();
        assert_eq!(serde_json::from_str::<Signature>(&json).unwrap(), sig);
        let short = serde_json::to_string(&vec![0u8; 63]).unwrap();
        assert!(serde_json::from_str::<Signature>(&short).is_err());
    }

    #[test]
    fn sign_and_verify() {
        let sk = SigningKey::generate();
        let sig = sk.sign("ctx", b"message");
        assert!(sk.verifying_key().verify("ctx", b"message", &sig).is_ok());
    }

    #[test]
    fn wrong_message_context_or_key_fails() {
        let sk = SigningKey::generate();
        let sig = sk.sign("ctx", b"message");
        let vk = sk.verifying_key();
        assert!(vk.verify("ctx", b"autre", &sig).is_err());
        assert!(vk.verify("autre", b"message", &sig).is_err());
        assert!(SigningKey::generate()
            .verifying_key()
            .verify("ctx", b"message", &sig)
            .is_err());
    }

    #[test]
    fn derivation_from_seed_is_deterministic() {
        let a = SigningKey::from_seed([9; 32]).verifying_key();
        let b = SigningKey::from_seed([9; 32]).verifying_key();
        assert_eq!(a, b);
    }

    #[test]
    fn signature_survives_serde() {
        let sig = SigningKey::generate().sign("ctx", b"m");
        let bytes = postcard::to_stdvec(&sig).unwrap();
        let back: Signature = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(back, sig);
    }
}

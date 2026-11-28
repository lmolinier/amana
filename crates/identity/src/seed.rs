use std::fmt;

use amana_crypto::random_bytes;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::{IdentityError, MemberIdentity};

/// Secret racine d'un membre (256 bits).
///
/// Toutes les clés d'identité en dérivent: la perdre, c'est perdre l'identité. Elle se
/// sauvegarde sous forme de 24 mots (BIP39, anglais), à conserver hors ligne.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MemberSeed([u8; 32]);

impl MemberSeed {
    pub fn generate() -> Self {
        Self(random_bytes())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Phrase de récupération de 24 mots. À afficher une fois, jamais à journaliser.
    pub fn to_mnemonic(&self) -> String {
        bip39::Mnemonic::from_entropy(&self.0)
            .expect("32 octets donnent une phrase BIP39 valide")
            .to_string()
    }

    /// Reconstruit la graine depuis la phrase de 24 mots (somme de contrôle vérifiée).
    pub fn from_mnemonic(phrase: &str) -> Result<Self, IdentityError> {
        let mnemonic =
            bip39::Mnemonic::parse(phrase).map_err(|_| IdentityError::InvalidMnemonic)?;
        let mut entropy = mnemonic.to_entropy();
        let result: Result<[u8; 32], _> = entropy.as_slice().try_into();
        entropy.zeroize();
        result.map(Self).map_err(|_| IdentityError::InvalidMnemonic)
    }

    /// Dérive les clés d'identité du membre.
    pub fn identity(&self) -> MemberIdentity {
        MemberIdentity::from_seed(self)
    }

    pub(crate) fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Accès aux octets de la graine, pour la chiffrer dans le coffre local.
    ///
    /// À réserver au stockage chiffré par phrase secrète: ne jamais journaliser ni
    /// transmettre ces octets.
    pub fn expose_secret(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for MemberSeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MemberSeed(<masquée>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mnemonic_has_24_words_and_roundtrips() {
        let seed = MemberSeed::generate();
        let phrase = seed.to_mnemonic();
        assert_eq!(phrase.split_whitespace().count(), 24);
        let back = MemberSeed::from_mnemonic(&phrase).unwrap();
        assert_eq!(back.identity().id(), seed.identity().id());
    }

    #[test]
    fn invalid_phrases_are_rejected() {
        assert_eq!(
            MemberSeed::from_mnemonic("pas une phrase valide").err(),
            Some(IdentityError::InvalidMnemonic)
        );
        // 12 mots valides: longueur différente de 24.
        let short = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        assert_eq!(
            MemberSeed::from_mnemonic(short).err(),
            Some(IdentityError::InvalidMnemonic)
        );
    }

    #[test]
    fn corrupted_checksum_is_rejected() {
        let phrase = MemberSeed::from_bytes([1; 32]).to_mnemonic();
        let mut words: Vec<&str> = phrase.split_whitespace().collect();
        words.swap(0, 1);
        let swapped = words.join(" ");
        if swapped != phrase {
            assert!(MemberSeed::from_mnemonic(&swapped).is_err());
        }
    }

    #[test]
    fn debug_is_masked() {
        assert!(!format!("{:?}", MemberSeed::from_bytes([5; 32])).contains('5'));
    }
}

//! Coffre local: la graine du membre, chiffrée par une phrase secrète.
//!
//! ```text
//! "AMVT" | version | mémoire (KiB) | itérations | parallélisme | sel (16) | chiffré
//!  └──────────────── en-tête, authentifié comme données associées ───────┘
//! ```
//!
//! La clé de chiffrement vient d'Argon2id (phrase secrète + sel). Les paramètres sont
//! stockés dans l'en-tête, authentifié: les modifier fait échouer le déchiffrement.

use amana_crypto::{aead, random_bytes, SymmetricKey};
use amana_identity::MemberSeed;
use argon2::{Algorithm, Argon2, Params, Version};

use crate::NodeError;

const MAGIC: &[u8; 4] = b"AMVT";
const VERSION: u8 = 1;
const SALT_LEN: usize = 16;
const HEADER_LEN: usize = 4 + 1 + 4 + 4 + 4 + SALT_LEN;

// Bornes à l'ouverture, pour qu'un fichier malveillant ne réclame pas des ressources absurdes.
const MAX_MEMORY_KIB: u32 = 1 << 20; // 1 Gio
const MAX_ITERATIONS: u32 = 32;
const MAX_PARALLELISM: u32 = 16;

pub const MIN_PASSPHRASE_CHARS: usize = 8;

/// Coût de dérivation de la clé depuis la phrase secrète.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl KdfParams {
    /// 64 Mio, 3 itérations: de l'ordre de 100 à 300 ms sur un matériel récent.
    pub const STRONG: KdfParams = KdfParams {
        memory_kib: 64 * 1024,
        iterations: 3,
        parallelism: 1,
    };

    /// **Pour les tests uniquement.** Ne protège presque pas contre le devinage.
    pub const INSECURE_FAST: KdfParams = KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    };

    fn derive(&self, passphrase: &str, salt: &[u8]) -> Result<SymmetricKey, NodeError> {
        let params = Params::new(self.memory_kib, self.iterations, self.parallelism, Some(32))
            .map_err(|e| NodeError::Invalid(format!("paramètres Argon2 invalides: {e}")))?;
        let mut out = [0u8; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(passphrase.as_bytes(), salt, &mut out)
            .map_err(|e| NodeError::Invalid(format!("dérivation impossible: {e}")))?;
        Ok(SymmetricKey::from_bytes(out))
    }
}

pub(crate) fn validate_passphrase(passphrase: &str) -> Result<(), NodeError> {
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(NodeError::Invalid(format!(
            "la phrase secrète doit contenir au moins {MIN_PASSPHRASE_CHARS} caractères"
        )));
    }
    Ok(())
}

/// Chiffre la graine avec la phrase secrète.
pub fn seal_seed(
    seed: &MemberSeed,
    passphrase: &str,
    params: KdfParams,
) -> Result<Vec<u8>, NodeError> {
    let salt: [u8; SALT_LEN] = random_bytes();
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(MAGIC);
    header.push(VERSION);
    header.extend_from_slice(&params.memory_kib.to_be_bytes());
    header.extend_from_slice(&params.iterations.to_be_bytes());
    header.extend_from_slice(&params.parallelism.to_be_bytes());
    header.extend_from_slice(&salt);

    let key = params.derive(passphrase, &salt)?;
    let sealed = aead::seal(&key, seed.expose_secret(), &header);
    header.extend_from_slice(&sealed);
    Ok(header)
}

/// Ouvre le coffre. Une mauvaise phrase secrète et un fichier altéré donnent la même erreur.
pub fn open_seed(bytes: &[u8], passphrase: &str) -> Result<MemberSeed, NodeError> {
    if bytes.len() < HEADER_LEN || &bytes[..4] != MAGIC {
        return Err(NodeError::Corrupted("coffre: en-tête inconnu".into()));
    }
    if bytes[4] != VERSION {
        return Err(NodeError::Corrupted(format!(
            "coffre: version {} non prise en charge",
            bytes[4]
        )));
    }
    let read_u32 = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4 octets"));
    let params = KdfParams {
        memory_kib: read_u32(5),
        iterations: read_u32(9),
        parallelism: read_u32(13),
    };
    if params.memory_kib > MAX_MEMORY_KIB
        || params.iterations > MAX_ITERATIONS
        || params.parallelism > MAX_PARALLELISM
    {
        return Err(NodeError::Corrupted(
            "coffre: paramètres hors bornes".into(),
        ));
    }
    let (header, sealed) = bytes.split_at(HEADER_LEN);
    let salt = &header[17..17 + SALT_LEN];

    let key = params.derive(passphrase, salt)?;
    let plain = aead::open(&key, sealed, header).map_err(|_| NodeError::WrongPassphrase)?;
    let seed: [u8; 32] = plain
        .try_into()
        .map_err(|_| NodeError::Corrupted("coffre: graine de taille inattendue".into()))?;
    Ok(MemberSeed::from_bytes(seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: KdfParams = KdfParams::INSECURE_FAST;

    #[test]
    fn roundtrip() {
        let seed = MemberSeed::generate();
        let bytes = seal_seed(&seed, "correct horse battery", P).unwrap();
        let back = open_seed(&bytes, "correct horse battery").unwrap();
        assert_eq!(back.identity().id(), seed.identity().id());
    }

    #[test]
    fn wrong_passphrase_is_refused() {
        let bytes = seal_seed(&MemberSeed::generate(), "correct horse battery", P).unwrap();
        assert!(matches!(
            open_seed(&bytes, "mauvaise phrase"),
            Err(NodeError::WrongPassphrase)
        ));
    }

    #[test]
    fn the_seed_is_not_readable_in_the_file() {
        let seed = MemberSeed::from_bytes([0xAB; 32]);
        let bytes = seal_seed(&seed, "correct horse battery", P).unwrap();
        assert!(!bytes.windows(8).any(|w| w == [0xAB; 8]));
    }

    #[test]
    fn two_vaults_of_the_same_seed_differ() {
        let seed = MemberSeed::generate();
        let a = seal_seed(&seed, "correct horse battery", P).unwrap();
        let b = seal_seed(&seed, "correct horse battery", P).unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn tampering_with_params_or_ciphertext_is_detected() {
        let bytes = seal_seed(&MemberSeed::generate(), "correct horse battery", P).unwrap();
        // Affaiblir les paramètres pour faciliter une attaque: l'en-tête est authentifié.
        let mut weaker = bytes.clone();
        weaker[12] = 1; // itérations
        weaker[8] ^= 1;
        assert!(open_seed(&weaker, "correct horse battery").is_err());
        let mut flipped = bytes.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 1;
        assert!(open_seed(&flipped, "correct horse battery").is_err());
    }

    #[test]
    fn malformed_files_are_rejected() {
        assert!(matches!(
            open_seed(b"nope", "x"),
            Err(NodeError::Corrupted(_))
        ));
        let mut bytes = seal_seed(&MemberSeed::generate(), "correct horse battery", P).unwrap();
        bytes[5..9].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(
            open_seed(&bytes, "correct horse battery"),
            Err(NodeError::Corrupted(_))
        ));
    }

    #[test]
    fn short_passphrases_are_refused() {
        assert!(validate_passphrase("court").is_err());
        assert!(validate_passphrase("assez longue").is_ok());
    }
}

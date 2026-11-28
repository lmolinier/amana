use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::CryptoError;

/// Empreinte BLAKE3 de 256 bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Hash([u8; 32]);

impl Hash {
    pub fn of(data: &[u8]) -> Self {
        Self(*blake3::hash(data).as_bytes())
    }

    /// Hash de plusieurs morceaux, sans ambiguïté de découpage (chaque morceau est
    /// préfixé par sa longueur).
    pub fn of_parts(parts: &[&[u8]]) -> Self {
        let mut h = Hasher::new();
        for p in parts {
            h.update(&(p.len() as u64).to_le_bytes());
            h.update(p);
        }
        h.finalize()
    }

    /// Hash avec clé (MAC BLAKE3) de plusieurs morceaux, préfixés par leur longueur.
    ///
    /// Sert à prouver la connaissance d'un secret sans le révéler (par exemple le jeton
    /// d'une invitation).
    pub fn keyed(key: &[u8; 32], parts: &[&[u8]]) -> Self {
        let mut h = blake3::Hasher::new_keyed(key);
        for p in parts {
            h.update(&(p.len() as u64).to_le_bytes());
            h.update(p);
        }
        Self(*h.finalize().as_bytes())
    }

    /// Comparaison en temps constant, à utiliser pour les MAC et les preuves.
    pub fn ct_eq(&self, other: &Hash) -> bool {
        use subtle::ConstantTimeEq;
        self.0.ct_eq(&other.0).into()
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Début de l'empreinte en hexadécimal, pour les logs et l'affichage.
    pub fn short(&self) -> String {
        hex::encode(&self.0[..4])
    }
}

impl fmt::Display for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl fmt::Debug for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Hash({})", self.short())
    }
}

impl FromStr for Hash {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = hex::decode(s).map_err(|_| CryptoError::InvalidFormat("hash hexadécimal"))?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| CryptoError::InvalidFormat("hash de 32 octets"))?;
        Ok(Self(arr))
    }
}

/// Calcul de hash incrémental, pour les flux de grande taille.
pub struct Hasher(blake3::Hasher);

impl Hasher {
    pub fn new() -> Self {
        Self(blake3::Hasher::new())
    }

    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    pub fn finalize(&self) -> Hash {
        Hash(*self.0.finalize().as_bytes())
    }
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_parse_roundtrip() {
        let h = Hash::of(b"amana");
        assert_eq!(h.to_string().parse::<Hash>().unwrap(), h);
    }

    #[test]
    fn parse_rejects_bad_input() {
        assert!("zz".parse::<Hash>().is_err());
        assert!("abcd".parse::<Hash>().is_err());
    }

    #[test]
    fn incremental_matches_one_shot() {
        let mut h = Hasher::new();
        h.update(b"hello ");
        h.update(b"world");
        assert_eq!(h.finalize(), Hash::of(b"hello world"));
    }

    #[test]
    fn keyed_hash_depends_on_key_and_data() {
        let a = Hash::keyed(&[1; 32], &[b"x"]);
        assert_eq!(a, Hash::keyed(&[1; 32], &[b"x"]));
        assert_ne!(a, Hash::keyed(&[2; 32], &[b"x"]));
        assert_ne!(a, Hash::keyed(&[1; 32], &[b"y"]));
    }

    #[test]
    fn parts_are_unambiguous() {
        assert_ne!(
            Hash::of_parts(&[b"ab", b"c"]),
            Hash::of_parts(&[b"a", b"bc"])
        );
    }
}

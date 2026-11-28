use hkdf::Hkdf;
use sha2::Sha256;

use crate::SymmetricKey;

/// Dérive une sous-clé de 32 octets à partir d'un secret maître (HKDF-SHA256).
///
/// `label` sépare les usages: deux labels différents donnent deux clés indépendantes.
pub fn derive_bytes(secret: &[u8], label: &str) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(None, secret);
    let mut out = [0u8; 32];
    hk.expand(label.as_bytes(), &mut out)
        .expect("32 octets est une longueur valide pour HKDF-SHA256");
    out
}

/// Comme [`derive_bytes`], enveloppé dans une clé symétrique.
pub fn derive_symmetric_key(secret: &[u8], label: &str) -> SymmetricKey {
    SymmetricKey::from_bytes(derive_bytes(secret, label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_separated_by_label() {
        let a = derive_bytes(b"secret", "a");
        assert_eq!(a, derive_bytes(b"secret", "a"));
        assert_ne!(a, derive_bytes(b"secret", "b"));
        assert_ne!(a, derive_bytes(b"autre", "a"));
    }
}

use hkdf::Hkdf;
use sha2::Sha256;

use crate::SymmetricKey;

/// Derives a 32-byte subkey from a master secret (HKDF-SHA256).
///
/// `label` separates uses: two different labels yield two independent keys.
pub fn derive_bytes(secret: &[u8], label: &str) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(None, secret);
    let mut out = [0u8; 32];
    hk.expand(label.as_bytes(), &mut out)
        .expect("32 bytes is a valid length for HKDF-SHA256");
    out
}

/// Like [`derive_bytes`], wrapped in a symmetric key.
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
        assert_ne!(a, derive_bytes(b"other", "a"));
    }
}

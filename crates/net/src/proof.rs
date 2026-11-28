//! Presence challenges: proof that a host really holds the bytes of a chunk.

use amana_crypto::Hash;
use amana_storage::ChunkId;

use crate::wire::MAX_PROOF_LEN;

/// Proof for the window `[offset, offset + bytes.len())` of chunk `id`.
///
/// It is a keyed BLAKE3 hash (the key is the challenge `nonce`) of the identifier, the position
/// and the bytes: it cannot be produced without the window's bytes, and a fresh `nonce` for each
/// challenge prevents reusing it.
pub fn challenge_proof(nonce: &[u8; 32], id: &ChunkId, offset: u64, bytes: &[u8]) -> Hash {
    Hash::keyed(
        nonce,
        &[
            b"amana/challenge/1",
            id.hash().as_bytes(),
            &offset.to_le_bytes(),
            &(bytes.len() as u64).to_le_bytes(),
            bytes,
        ],
    )
}

/// Window to challenge in a chunk of `total` bytes: the whole chunk if it is small, otherwise a
/// window of [`MAX_PROOF_LEN`] bytes at a position chosen by `pick` (0 <= pick < 1).
pub fn challenge_window(total: u64, pick: f64) -> (u64, u32) {
    if total <= MAX_PROOF_LEN as u64 {
        return (0, total as u32);
    }
    let room = total - MAX_PROOF_LEN as u64;
    let offset = ((room + 1) as f64 * pick.clamp(0.0, 0.999_999)) as u64;
    (offset.min(room), MAX_PROOF_LEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_depends_on_every_input() {
        let id = ChunkId::of(b"c");
        let base = challenge_proof(&[1; 32], &id, 0, b"data");
        assert_eq!(base, challenge_proof(&[1; 32], &id, 0, b"data"));
        assert_ne!(base, challenge_proof(&[2; 32], &id, 0, b"data"), "nonce");
        assert_ne!(base, challenge_proof(&[1; 32], &id, 1, b"data"), "position");
        assert_ne!(base, challenge_proof(&[1; 32], &id, 0, b"datb"), "bytes");
        assert_ne!(
            base,
            challenge_proof(&[1; 32], &ChunkId::of(b"d"), 0, b"data"),
            "chunk"
        );
        assert_ne!(base, challenge_proof(&[1; 32], &id, 0, b"dat"), "length");
    }

    #[test]
    fn windows_stay_inside_the_chunk() {
        assert_eq!(challenge_window(0, 0.5), (0, 0));
        assert_eq!(challenge_window(1000, 0.9), (0, 1000));
        let big = 4 * 1024 * 1024u64;
        for pick in [0.0, 0.25, 0.5, 0.999, 1.0, 7.0, -3.0] {
            let (offset, len) = challenge_window(big, pick);
            assert_eq!(len, MAX_PROOF_LEN);
            assert!(offset + len as u64 <= big, "pick {pick}");
        }
        assert_eq!(challenge_window(big, 0.0).0, 0);
        let last = big - MAX_PROOF_LEN as u64;
        assert!(
            challenge_window(big, 1.0).0 + 16 >= last,
            "the end of the chunk is covered"
        );
    }
}

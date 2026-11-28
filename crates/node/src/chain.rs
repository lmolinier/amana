//! Verification of versions received from a peer.
//!
//! A peer is never taken at its word: each version must be signed by the owner of the
//! space and extend exactly our latest known version.

use amana_crypto::Hash;
use amana_identity::MemberId;
use amana_library::{Head, SpaceId};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ChainError {
    #[error("version rejected: {0}")]
    Invalid(&'static str),
    /// The owner signed two different versions at the same number (or a peer is lying to us).
    #[error("fork at number {0}: two different versions carry this number")]
    Fork(u64),
}

/// Keeps only the new versions, in order, after full verification.
///
/// - versions already known (`seq` <= our latest) are ignored, unless one of them
///   contradicts ours (same number, different content): that is a fork;
/// - the others must follow one another without a gap, each pointing to the hash of the previous one,
///   the first to our latest version.
pub(crate) fn verify_head_chain(
    space: &SpaceId,
    owner: &MemberId,
    tip: Option<(u64, Hash)>,
    incoming: Vec<Head>,
) -> Result<Vec<Head>, ChainError> {
    let mut expected: (u64, Option<Hash>) = match tip {
        Some((seq, hash)) => (seq + 1, Some(hash)),
        None => (0, None),
    };
    let mut accepted = Vec::new();
    for head in incoming {
        if head.body.space != *space {
            return Err(ChainError::Invalid("it concerns another space"));
        }
        if head.body.author != *owner {
            return Err(ChainError::Invalid("it is not signed by the owner"));
        }
        head.verify()
            .map_err(|_| ChainError::Invalid("invalid signature"))?;

        if let Some((tip_seq, tip_hash)) = tip {
            if head.body.seq <= tip_seq {
                if head.body.seq == tip_seq && head.hash() != tip_hash {
                    return Err(ChainError::Fork(tip_seq));
                }
                continue;
            }
        }
        if head.body.seq != expected.0 || head.body.prev != expected.1 {
            return Err(ChainError::Invalid("the chain is broken"));
        }
        expected = (head.body.seq + 1, Some(head.hash()));
        accepted.push(head);
    }
    Ok(accepted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use amana_identity::{MemberIdentity, MemberSeed};
    use amana_library::{Epoch, HeadBody, Space};
    use amana_shared_kernel::Timestamp;
    use amana_storage::ChunkId;

    fn person() -> MemberIdentity {
        MemberSeed::generate().identity()
    }

    fn head(
        author: &MemberIdentity,
        space: SpaceId,
        seq: u64,
        prev: Option<Hash>,
        tag: &str,
    ) -> Head {
        Head::sign(
            author,
            HeadBody {
                space,
                epoch: Epoch::FIRST,
                seq,
                prev,
                root: ChunkId::of(tag.as_bytes()),
                author: author.id(),
                timestamp: Timestamp::from_secs(seq),
            },
        )
        .unwrap()
    }

    fn chain(author: &MemberIdentity, space: SpaceId, len: u64) -> Vec<Head> {
        let mut out: Vec<Head> = Vec::new();
        for seq in 0..len {
            let prev = out.last().map(Head::hash);
            out.push(head(author, space, seq, prev, &format!("r{seq}")));
        }
        out
    }

    fn tip(h: &Head) -> Option<(u64, Hash)> {
        Some((h.body.seq, h.hash()))
    }

    #[test]
    fn a_full_chain_is_accepted_from_scratch() {
        let alice = person();
        let space = Space::create(&alice).id();
        let heads = chain(&alice, space, 4);
        let ok = verify_head_chain(&space, &alice.id(), None, heads.clone()).unwrap();
        assert_eq!(ok, heads);
    }

    #[test]
    fn only_the_new_tail_is_returned_when_we_already_have_the_start() {
        let alice = person();
        let space = Space::create(&alice).id();
        let heads = chain(&alice, space, 5);
        let ok =
            verify_head_chain(&space, &alice.id(), tip(&heads[1]), heads[2..].to_vec()).unwrap();
        assert_eq!(ok, heads[2..].to_vec());
        // A peer that also sends back what we already have: ignored, no error.
        let ok = verify_head_chain(&space, &alice.id(), tip(&heads[2]), heads.clone()).unwrap();
        assert_eq!(ok, heads[3..].to_vec());
        // Nothing new.
        assert!(
            verify_head_chain(&space, &alice.id(), tip(&heads[4]), heads)
                .unwrap()
                .is_empty()
        );
        assert!(verify_head_chain(&space, &alice.id(), None, vec![])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_fork_is_detected() {
        let alice = person();
        let space = Space::create(&alice).id();
        let heads = chain(&alice, space, 3);
        // The owner (or someone holding their key) signed a different version no. 2.
        let rival = head(&alice, space, 2, Some(heads[1].hash()), "other");
        assert_eq!(
            verify_head_chain(&space, &alice.id(), tip(&heads[2]), vec![rival]),
            Err(ChainError::Fork(2))
        );
    }

    #[test]
    fn gaps_and_wrong_parents_break_the_chain() {
        let alice = person();
        let space = Space::create(&alice).id();
        let heads = chain(&alice, space, 4);
        // Gap: 0 then 2.
        let gap = vec![heads[0].clone(), heads[2].clone()];
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), None, gap),
            Err(ChainError::Invalid(_))
        ));
        // Does not extend our latest version.
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), tip(&heads[0]), vec![heads[2].clone()]),
            Err(ChainError::Invalid(_))
        ));
        // Wrong parent for the first link.
        let orphan = head(&alice, space, 1, Some(Hash::of(b"unknown")), "x");
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), tip(&heads[0]), vec![orphan]),
            Err(ChainError::Invalid(_))
        ));
        // A chain that does not start at 0 when we have nothing.
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), None, heads[1..].to_vec()),
            Err(ChainError::Invalid(_))
        ));
    }

    #[test]
    fn foreign_authors_spaces_and_signatures_are_refused() {
        let (alice, mallory) = (person(), person());
        let space = Space::create(&alice).id();
        // Signed by Mallory, who impersonates the owner.
        let by_mallory = chain(&mallory, space, 1);
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), None, by_mallory),
            Err(ChainError::Invalid(_))
        ));
        // Another space.
        let other_space = Space::create(&alice).id();
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), None, chain(&alice, other_space, 1)),
            Err(ChainError::Invalid(_))
        ));
        // Tampered signature.
        let mut forged = chain(&alice, space, 1);
        forged[0].body.root = ChunkId::of(b"modified");
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), None, forged),
            Err(ChainError::Invalid(_))
        ));
    }

    #[test]
    fn one_bad_head_rejects_the_whole_batch() {
        let alice = person();
        let space = Space::create(&alice).id();
        let mut heads = chain(&alice, space, 3);
        heads[2].body.root = ChunkId::of(b"forged");
        assert!(verify_head_chain(&space, &alice.id(), None, heads).is_err());
    }
}

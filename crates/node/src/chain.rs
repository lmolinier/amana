//! Vérification des versions reçues d'un pair.
//!
//! Un pair n'est jamais cru sur parole: chaque version doit être signée par le propriétaire de
//! l'espace et prolonger exactement notre dernière version connue.

use amana_crypto::Hash;
use amana_identity::MemberId;
use amana_library::{Head, SpaceId};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ChainError {
    #[error("version refusée: {0}")]
    Invalid(&'static str),
    /// Le propriétaire a signé deux versions différentes au même numéro (ou un pair nous ment).
    #[error("fourche au numéro {0}: deux versions différentes portent ce numéro")]
    Fork(u64),
}

/// Ne garde que les versions nouvelles, dans l'ordre, après vérification complète.
///
/// - les versions déjà connues (`seq` ≤ notre dernière) sont ignorées, sauf si l'une d'elles
///   contredit la nôtre (même numéro, autre contenu): c'est une fourche;
/// - les autres doivent se suivre sans trou, chacune pointant sur le hash de la précédente,
///   la première sur notre dernière version.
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
            return Err(ChainError::Invalid("elle concerne un autre espace"));
        }
        if head.body.author != *owner {
            return Err(ChainError::Invalid(
                "elle n'est pas signée par le propriétaire",
            ));
        }
        head.verify()
            .map_err(|_| ChainError::Invalid("signature invalide"))?;

        if let Some((tip_seq, tip_hash)) = tip {
            if head.body.seq <= tip_seq {
                if head.body.seq == tip_seq && head.hash() != tip_hash {
                    return Err(ChainError::Fork(tip_seq));
                }
                continue;
            }
        }
        if head.body.seq != expected.0 || head.body.prev != expected.1 {
            return Err(ChainError::Invalid("la chaîne est rompue"));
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
        // Un pair qui renvoie aussi ce que l'on a déjà: ignoré, sans erreur.
        let ok = verify_head_chain(&space, &alice.id(), tip(&heads[2]), heads.clone()).unwrap();
        assert_eq!(ok, heads[3..].to_vec());
        // Rien de nouveau.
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
        // Le propriétaire (ou quelqu'un qui a sa clé) a signé une autre version n° 2.
        let rival = head(&alice, space, 2, Some(heads[1].hash()), "autre");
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
        // Trou: 0 puis 2.
        let gap = vec![heads[0].clone(), heads[2].clone()];
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), None, gap),
            Err(ChainError::Invalid(_))
        ));
        // Ne prolonge pas notre dernière version.
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), tip(&heads[0]), vec![heads[2].clone()]),
            Err(ChainError::Invalid(_))
        ));
        // Mauvais parent pour le premier maillon.
        let orphan = head(&alice, space, 1, Some(Hash::of(b"inconnu")), "x");
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), tip(&heads[0]), vec![orphan]),
            Err(ChainError::Invalid(_))
        ));
        // Une chaîne qui ne commence pas à 0 alors qu'on n'a rien.
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), None, heads[1..].to_vec()),
            Err(ChainError::Invalid(_))
        ));
    }

    #[test]
    fn foreign_authors_spaces_and_signatures_are_refused() {
        let (alice, mallory) = (person(), person());
        let space = Space::create(&alice).id();
        // Signée par Mallory, qui se fait passer pour le propriétaire.
        let by_mallory = chain(&mallory, space, 1);
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), None, by_mallory),
            Err(ChainError::Invalid(_))
        ));
        // Autre espace.
        let other_space = Space::create(&alice).id();
        assert!(matches!(
            verify_head_chain(&space, &alice.id(), None, chain(&alice, other_space, 1)),
            Err(ChainError::Invalid(_))
        ));
        // Signature altérée.
        let mut forged = chain(&alice, space, 1);
        forged[0].body.root = ChunkId::of(b"modifiee");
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
        heads[2].body.root = ChunkId::of(b"falsifiee");
        assert!(verify_head_chain(&space, &alice.id(), None, heads).is_err());
    }
}

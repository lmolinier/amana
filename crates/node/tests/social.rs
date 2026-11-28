//! Plusieurs nœuds qui s'invitent et se partagent des espaces par jetons.
//!
//! Sans réseau, la réplication est simulée en copiant `chunks/` et `heads/` d'un nœud vers
//! un autre: ce sont exactement les objets qu'un pair hébergerait.

use std::{fs, path::Path};

use amana_community::CommunityError;
use amana_library::LibraryError;
use amana_node::{KdfParams, Node, NodeError};

const PASS: &str = "correct horse battery";

struct Person {
    dir: tempfile::TempDir,
    node: Option<Node>,
}

impl Person {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        Self {
            dir,
            node: Some(node),
        }
    }

    fn node(&self) -> &Node {
        self.node.as_ref().unwrap()
    }

    fn restart(&mut self) {
        self.node = None;
        self.node = Some(Node::open(self.dir.path(), PASS).unwrap());
    }

    fn id(&self) -> String {
        self.node().identity_info().unwrap().member_id
    }

    fn fingerprint(&self) -> String {
        self.node().identity_info().unwrap().fingerprint
    }

    fn member_token(&self) -> String {
        self.node().identity_info().unwrap().member_token
    }

    fn read(&self, space: &str, path: &str) -> Result<Vec<u8>, NodeError> {
        let mut out = Vec::new();
        self.node().read_file(space, path, &mut out)?;
        Ok(out)
    }
}

/// Simule la réplication: `to` reçoit les chunks et les versions de `from`.
fn replicate(from: &Person, to: &Person) {
    for sub in ["chunks", "heads"] {
        copy_tree(&from.dir.path().join(sub), &to.dir.path().join(sub));
    }
}

fn copy_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(".tmp") || name == "tmp" {
            continue;
        }
        let target = dst.join(&name);
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else if !target.exists() {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Alice fonde « Famille » et y admet `joiner` (avec confirmation de l'empreinte).
fn join_family(alice: &Person, joiner: &Person) {
    let invite = alice.node().community_invite("Famille", 3600).unwrap();
    let started = joiner.node().community_join(&invite.token).unwrap();
    let welcome = alice
        .node()
        .community_admit("Famille", &started.token, &joiner.fingerprint())
        .unwrap();
    joiner.node().community_accept(&welcome.token).unwrap();
}

// ----- Communauté -----------------------------------------------------------------------

#[test]
fn a_member_is_invited_admitted_and_accepted() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();

    let invite = alice.node().community_invite("Famille", 3600).unwrap();
    assert!(invite.token.starts_with("amana-invite:"));

    let started = bob.node().community_join(&invite.token).unwrap();
    assert!(started.token.starts_with("amana-join:"));
    assert_eq!(started.community, "Famille");
    assert_eq!(started.fingerprint, bob.fingerprint());

    // L'administrateur voit l'empreinte à vérifier, puis admet.
    let info = alice.node().community_inspect_join(&started.token).unwrap();
    assert_eq!(info.fingerprint, bob.fingerprint());
    assert_eq!(info.community.as_deref(), Some("Famille"));

    // Une empreinte différente (intermédiaire qui a substitué sa clé) bloque l'admission.
    let eve = Person::new();
    let err = alice
        .node()
        .community_admit("Famille", &started.token, &eve.fingerprint())
        .unwrap_err();
    assert!(matches!(err, NodeError::Invalid(_)), "{err}");
    assert_eq!(alice.node().community_members("Famille").unwrap().len(), 1);

    // La casse et les espaces de l'empreinte n'ont pas d'importance.
    let spaced = bob.fingerprint().to_uppercase().replace(' ', "  ");
    let welcome = alice
        .node()
        .community_admit("Famille", &started.token, &spaced)
        .unwrap();
    let summary = bob.node().community_accept(&welcome.token).unwrap();
    assert_eq!((summary.name.as_str(), summary.members), ("Famille", 2));
    assert_eq!(summary.my_role, "member");

    for person in [&alice, &bob] {
        let members = person.node().community_members("Famille").unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(members.iter().filter(|m| m.is_me).count(), 1);
        assert_eq!(members.iter().filter(|m| m.role == "admin").count(), 1);
    }
}

#[test]
fn an_invitation_is_single_use_and_cannot_be_replayed() {
    let (alice, bob, carol) = (Person::new(), Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();
    let invite = alice.node().community_invite("Famille", 3600).unwrap();

    let bob_request = bob.node().community_join(&invite.token).unwrap();
    let carol_request = carol.node().community_join(&invite.token).unwrap();
    alice
        .node()
        .community_admit("Famille", &bob_request.token, &bob.fingerprint())
        .unwrap();
    // Même invitation, deuxième personne: refusée.
    let err = alice
        .node()
        .community_admit("Famille", &carol_request.token, &carol.fingerprint())
        .unwrap_err();
    assert!(
        matches!(err, NodeError::Community(CommunityError::UnknownInvitation)),
        "{err}"
    );
    // Rejouer la demande de Bob: déjà consommée.
    assert!(alice
        .node()
        .community_admit("Famille", &bob_request.token, &bob.fingerprint())
        .is_err());
}

#[test]
fn invitations_have_bounded_lifetimes() {
    let alice = Person::new();
    alice.node().found_community("Famille").unwrap();
    for ttl in [0, 59, 31 * 24 * 3600] {
        assert!(matches!(
            alice.node().community_invite("Famille", ttl),
            Err(NodeError::Invalid(_))
        ));
    }
    assert!(alice.node().community_invite("Famille", 60).is_ok());
    assert!(matches!(
        alice.node().community_invite("Inconnue", 3600),
        Err(NodeError::NoSuchCommunity(_))
    ));
}

#[test]
fn only_administrators_invite() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();
    join_family(&alice, &bob);
    let err = bob.node().community_invite("Famille", 3600).unwrap_err();
    assert!(
        matches!(err, NodeError::Community(CommunityError::NotAdmin)),
        "{err}"
    );
}

#[test]
fn a_pending_join_survives_a_restart() {
    let (alice, mut bob) = (Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();
    let invite = alice.node().community_invite("Famille", 3600).unwrap();
    let started = bob.node().community_join(&invite.token).unwrap();
    let welcome = alice
        .node()
        .community_admit("Famille", &started.token, &bob.fingerprint())
        .unwrap();

    bob.restart();
    assert!(bob.node().communities().is_empty());
    bob.node().community_accept(&welcome.token).unwrap();
    bob.restart();
    assert_eq!(bob.node().communities()[0].name, "Famille");
}

#[test]
fn accepting_without_having_joined_is_refused() {
    let (alice, bob, carol) = (Person::new(), Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();
    let invite = alice.node().community_invite("Famille", 3600).unwrap();
    let started = bob.node().community_join(&invite.token).unwrap();
    let welcome = alice
        .node()
        .community_admit("Famille", &started.token, &bob.fingerprint())
        .unwrap();
    // Carol n'a jamais rejoint: le certificat de Bob ne lui sert à rien.
    assert!(matches!(
        carol.node().community_accept(&welcome.token),
        Err(NodeError::Invalid(_))
    ));
    // Et Bob ne peut pas rejoindre deux fois.
    bob.node().community_accept(&welcome.token).unwrap();
    assert!(matches!(
        bob.node().community_join(&invite.token),
        Err(NodeError::Invalid(_))
    ));
}

#[test]
fn removal_is_propagated_by_roster_tokens() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();
    join_family(&alice, &bob);

    let removal = alice
        .node()
        .community_remove("Famille", &bob.id()[..8])
        .unwrap();
    assert_eq!(alice.node().community_members("Famille").unwrap().len(), 1);

    // Bob importe la mise à jour: il se voit révoqué.
    let report = bob
        .node()
        .community_import("Famille", &removal.token)
        .unwrap();
    assert_eq!((report.applied, report.rejected), (1, 0));
    assert_eq!(bob.node().communities()[0].my_role, "revoked");
    // Importer deux fois ne change rien.
    let again = bob
        .node()
        .community_import("Famille", &removal.token)
        .unwrap();
    assert_eq!(again.applied, 0);
}

#[test]
fn removal_arguments_are_validated() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();
    join_family(&alice, &bob);
    for bad in ["", "abc", "zzzzzzzz", "00000000"] {
        assert!(
            matches!(
                alice.node().community_remove("Famille", bad),
                Err(NodeError::Invalid(_))
            ),
            "{bad:?}"
        );
    }
    // Le fondateur ne peut pas être retiré.
    let err = alice
        .node()
        .community_remove("Famille", &alice.id()[..8])
        .unwrap_err();
    assert!(
        matches!(
            err,
            NodeError::Community(CommunityError::CannotRevokeFounder)
        ),
        "{err}"
    );
}

#[test]
fn rosters_synchronize_and_foreign_ones_are_rejected() {
    let (alice, bob, zoe) = (Person::new(), Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();
    join_family(&alice, &bob);
    zoe.node().found_community("Famille").unwrap();

    // L'annuaire d'Alice contient Bob; celui de Zoé (autre communauté) est refusé.
    let export = alice.node().community_export("Famille").unwrap();
    let report = bob
        .node()
        .community_import("Famille", &export.token)
        .unwrap();
    assert_eq!(report.rejected, 0);
    let foreign = zoe.node().community_export("Famille").unwrap();
    let report = bob
        .node()
        .community_import("Famille", &foreign.token)
        .unwrap();
    assert_eq!((report.applied, report.rejected), (0, 1));
    assert_eq!(bob.node().community_members("Famille").unwrap().len(), 2);
}

#[test]
fn tokens_of_the_wrong_kind_or_garbage_are_refused_clearly() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();
    let invite = alice.node().community_invite("Famille", 3600).unwrap();

    let err = bob.node().community_accept(&invite.token).unwrap_err();
    assert!(err.to_string().contains("une invitation"), "{err}");
    for bad in ["", "n'importe quoi", "amana-invite:", "amana-invite:AAAA"] {
        assert!(bob.node().community_join(bad).is_err(), "{bad:?}");
        assert!(bob.node().accept_grant(bad, None).is_err(), "{bad:?}");
        assert!(alice.node().community_inspect_join(bad).is_err(), "{bad:?}");
    }
    // Une invitation tronquée (copie incomplète) est refusée sans effet.
    let truncated = &invite.token[..invite.token.len() - 20];
    assert!(bob.node().community_join(truncated).is_err());
    assert!(bob.node().communities().is_empty());
}

// ----- Partage d'espaces ----------------------------------------------------------------

#[test]
fn a_space_is_shared_read_only() {
    let (alice, bob, carol) = (Person::new(), Person::new(), Person::new());
    alice.node().create_space("photos").unwrap();
    alice
        .node()
        .add_file("photos", "2026/ete.jpg", &b"soleil"[..])
        .unwrap();

    let share = alice
        .node()
        .share_space("photos", &bob.member_token(), false)
        .unwrap();
    assert_eq!(share.recipient_fingerprint, bob.fingerprint());
    assert!(share.token.starts_with("amana-grant:"));
    assert_eq!(alice.node().space_readers("photos").unwrap().len(), 1);

    let space = bob
        .node()
        .accept_grant(&share.token, Some("photos-alice"))
        .unwrap();
    assert!(!space.owned);
    replicate(&alice, &bob);
    assert_eq!(bob.read("photos-alice", "2026/ete.jpg").unwrap(), b"soleil");
    assert_eq!(bob.node().list("photos-alice", "2026").unwrap().len(), 1);

    // Lecture seule.
    assert!(matches!(
        bob.node().add_file("photos-alice", "intrus.txt", &b"x"[..]),
        Err(NodeError::Library(LibraryError::NotOwner))
    ));
    assert!(matches!(
        bob.node().remove("photos-alice", "2026/ete.jpg"),
        Err(NodeError::Library(LibraryError::NotOwner))
    ));
    // Le partage n'est utile qu'à son destinataire.
    assert!(matches!(
        carol.node().accept_grant(&share.token, None),
        Err(NodeError::Library(LibraryError::GrantNotForYou))
    ));
    // Pas de partage avec soi-même, ni d'identité qui n'en est pas une.
    assert!(alice
        .node()
        .share_space("photos", &alice.member_token(), false)
        .is_err());
    assert!(alice
        .node()
        .share_space("photos", "amana-member:AAAA", false)
        .is_err());
    // Un espace reçu n'est pas à nous: on ne peut pas le repartager.
    assert!(matches!(
        bob.node()
            .share_space("photos-alice", &carol.member_token(), false),
        Err(NodeError::Library(LibraryError::NotOwner))
    ));
}

#[test]
fn accepting_the_same_grant_again_updates_instead_of_duplicating() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().create_space("photos").unwrap();
    let share = alice
        .node()
        .share_space("photos", &bob.member_token(), false)
        .unwrap();
    let first = bob.node().accept_grant(&share.token, Some("a")).unwrap();
    let second = bob
        .node()
        .accept_grant(&share.token, Some("autre-nom"))
        .unwrap();
    assert_eq!(first.name, second.name);
    assert_eq!(bob.node().spaces().len(), 1);
}

#[test]
fn a_revoked_reader_loses_access_to_what_follows_and_the_others_keep_it() {
    let (alice, bob, carol) = (Person::new(), Person::new(), Person::new());
    alice.node().create_space("photos").unwrap();
    alice
        .node()
        .add_file("photos", "avant.txt", &b"avant la rotation"[..])
        .unwrap();
    for reader in [&bob, &carol] {
        let share = alice
            .node()
            .share_space("photos", &reader.member_token(), false)
            .unwrap();
        reader
            .node()
            .accept_grant(&share.token, Some("photos"))
            .unwrap();
    }
    replicate(&alice, &bob);
    replicate(&alice, &carol);
    assert_eq!(
        bob.read("photos", "avant.txt").unwrap(),
        b"avant la rotation"
    );

    // Alice retire Bob. Carol reçoit un nouveau partage; Bob rien.
    assert!(matches!(
        alice.node().revoke_reader("photos", "zzzzzzzz"),
        Err(NodeError::Invalid(_))
    ));
    let regrants = alice
        .node()
        .revoke_reader("photos", &bob.id()[..8])
        .unwrap();
    assert_eq!(regrants.len(), 1);
    assert_eq!(regrants[0].member_id, carol.id());
    assert_eq!(regrants[0].fingerprint, carol.fingerprint());
    assert_eq!(alice.node().space_readers("photos").unwrap().len(), 1);
    assert_eq!(alice.node().list("photos", "").unwrap().len(), 1);

    alice
        .node()
        .add_file("photos", "apres.txt", &b"apres la rotation"[..])
        .unwrap();
    replicate(&alice, &bob);
    replicate(&alice, &carol);

    carol.node().accept_grant(&regrants[0].token, None).unwrap();
    assert_eq!(
        carol.read("photos", "apres.txt").unwrap(),
        b"apres la rotation"
    );
    assert_eq!(
        carol.read("photos", "avant.txt").unwrap(),
        b"avant la rotation"
    );
    assert_eq!(carol.node().spaces()[0].epoch, 1);

    // Bob ne lit plus la version courante, ni la nouvelle ni l'ancienne.
    for path in ["apres.txt", "avant.txt"] {
        assert!(
            matches!(
                bob.read("photos", path),
                Err(NodeError::Library(LibraryError::MissingKey(_)))
            ),
            "{path}"
        );
    }
    assert!(bob.node().list("photos", "").is_err());
}

#[test]
fn sharing_survives_restarts_on_both_sides() {
    let (mut alice, mut bob) = (Person::new(), Person::new());
    alice.node().create_space("photos").unwrap();
    alice
        .node()
        .add_file("photos", "a.txt", &b"contenu"[..])
        .unwrap();
    let share = alice
        .node()
        .share_space("photos", &bob.member_token(), false)
        .unwrap();
    bob.node().accept_grant(&share.token, Some("recu")).unwrap();
    replicate(&alice, &bob);

    alice.restart();
    bob.restart();
    assert_eq!(alice.node().space_readers("photos").unwrap().len(), 1);
    assert_eq!(bob.read("recu", "a.txt").unwrap(), b"contenu");
    // Alice peut ensuite retirer Bob: ses lecteurs ont bien été mémorisés.
    assert!(alice.node().revoke_reader("photos", &bob.id()[..8]).is_ok());
}

#[test]
fn nothing_secret_leaks_into_logs_or_errors() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Famille").unwrap();
    let invite = alice.node().community_invite("Famille", 3600).unwrap();
    let body = invite.token.split_once(':').unwrap().1.to_string();
    let err = bob
        .node()
        .community_accept(&invite.token)
        .unwrap_err()
        .to_string();
    assert!(
        !err.contains(&body[..40]),
        "le jeton ne doit pas être répété dans l'erreur"
    );
}

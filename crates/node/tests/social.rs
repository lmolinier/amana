//! Several nodes inviting each other and sharing spaces through tokens.
//!
//! Without a network, replication is simulated by copying `chunks/` and `heads/` from one node
//! to another: these are exactly the objects a peer would host.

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

/// Simulates replication: `to` receives the chunks and versions of `from`.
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

/// Alice founds "Family" and admits `joiner` (with fingerprint confirmation).
fn join_family(alice: &Person, joiner: &Person) {
    let invite = alice.node().community_invite("Family", 3600).unwrap();
    let started = joiner.node().community_join(&invite.token).unwrap();
    let welcome = alice
        .node()
        .community_admit("Family", &started.token, &joiner.fingerprint())
        .unwrap();
    joiner.node().community_accept(&welcome.token).unwrap();
}

// ----- Community -----------------------------------------------------------------------

#[test]
fn a_member_is_invited_admitted_and_accepted() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();

    let invite = alice.node().community_invite("Family", 3600).unwrap();
    assert!(invite.token.starts_with("amana-invite:"));

    let started = bob.node().community_join(&invite.token).unwrap();
    assert!(started.token.starts_with("amana-join:"));
    assert_eq!(started.community, "Family");
    assert_eq!(started.fingerprint, bob.fingerprint());

    // The administrator sees the fingerprint to verify, then admits.
    let info = alice.node().community_inspect_join(&started.token).unwrap();
    assert_eq!(info.fingerprint, bob.fingerprint());
    assert_eq!(info.community.as_deref(), Some("Family"));

    // A different fingerprint (an intermediary that substituted its key) blocks the admission.
    let eve = Person::new();
    let err = alice
        .node()
        .community_admit("Family", &started.token, &eve.fingerprint())
        .unwrap_err();
    assert!(matches!(err, NodeError::Invalid(_)), "{err}");
    assert_eq!(alice.node().community_members("Family").unwrap().len(), 1);

    // Case and spaces in the fingerprint do not matter.
    let spaced = bob.fingerprint().to_uppercase().replace(' ', "  ");
    let welcome = alice
        .node()
        .community_admit("Family", &started.token, &spaced)
        .unwrap();
    let summary = bob.node().community_accept(&welcome.token).unwrap();
    assert_eq!((summary.name.as_str(), summary.members), ("Family", 2));
    assert_eq!(summary.my_role, "member");

    for person in [&alice, &bob] {
        let members = person.node().community_members("Family").unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(members.iter().filter(|m| m.is_me).count(), 1);
        assert_eq!(members.iter().filter(|m| m.role == "admin").count(), 1);
    }
}

#[test]
fn an_invitation_is_single_use_and_cannot_be_replayed() {
    let (alice, bob, carol) = (Person::new(), Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    let invite = alice.node().community_invite("Family", 3600).unwrap();

    let bob_request = bob.node().community_join(&invite.token).unwrap();
    let carol_request = carol.node().community_join(&invite.token).unwrap();
    alice
        .node()
        .community_admit("Family", &bob_request.token, &bob.fingerprint())
        .unwrap();
    // Same invitation, second person: rejected.
    let err = alice
        .node()
        .community_admit("Family", &carol_request.token, &carol.fingerprint())
        .unwrap_err();
    assert!(
        matches!(err, NodeError::Community(CommunityError::UnknownInvitation)),
        "{err}"
    );
    // Replaying Bob's request: already consumed.
    assert!(alice
        .node()
        .community_admit("Family", &bob_request.token, &bob.fingerprint())
        .is_err());
}

#[test]
fn invitations_have_bounded_lifetimes() {
    let alice = Person::new();
    alice.node().found_community("Family").unwrap();
    for ttl in [0, 59, 31 * 24 * 3600] {
        assert!(matches!(
            alice.node().community_invite("Family", ttl),
            Err(NodeError::Invalid(_))
        ));
    }
    assert!(alice.node().community_invite("Family", 60).is_ok());
    assert!(matches!(
        alice.node().community_invite("Unknown", 3600),
        Err(NodeError::NoSuchCommunity(_))
    ));
}

#[test]
fn only_administrators_invite() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    join_family(&alice, &bob);
    let err = bob.node().community_invite("Family", 3600).unwrap_err();
    assert!(
        matches!(err, NodeError::Community(CommunityError::NotAdmin)),
        "{err}"
    );
}

#[test]
fn a_pending_join_survives_a_restart() {
    let (alice, mut bob) = (Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    let invite = alice.node().community_invite("Family", 3600).unwrap();
    let started = bob.node().community_join(&invite.token).unwrap();
    let welcome = alice
        .node()
        .community_admit("Family", &started.token, &bob.fingerprint())
        .unwrap();

    bob.restart();
    assert!(bob.node().communities().is_empty());
    bob.node().community_accept(&welcome.token).unwrap();
    bob.restart();
    assert_eq!(bob.node().communities()[0].name, "Family");
}

#[test]
fn accepting_without_having_joined_is_refused() {
    let (alice, bob, carol) = (Person::new(), Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    let invite = alice.node().community_invite("Family", 3600).unwrap();
    let started = bob.node().community_join(&invite.token).unwrap();
    let welcome = alice
        .node()
        .community_admit("Family", &started.token, &bob.fingerprint())
        .unwrap();
    // Carol never joined: Bob's certificate is useless to her.
    assert!(matches!(
        carol.node().community_accept(&welcome.token),
        Err(NodeError::Invalid(_))
    ));
    // And Bob cannot join twice.
    bob.node().community_accept(&welcome.token).unwrap();
    assert!(matches!(
        bob.node().community_join(&invite.token),
        Err(NodeError::Invalid(_))
    ));
}

#[test]
fn removal_is_propagated_by_roster_tokens() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    join_family(&alice, &bob);

    let removal = alice
        .node()
        .community_remove("Family", &bob.id()[..8])
        .unwrap();
    assert_eq!(alice.node().community_members("Family").unwrap().len(), 1);

    // Bob imports the update: he sees himself revoked.
    let report = bob
        .node()
        .community_import("Family", &removal.token)
        .unwrap();
    assert_eq!((report.applied, report.rejected), (1, 0));
    assert_eq!(bob.node().communities()[0].my_role, "revoked");
    // Importing twice changes nothing.
    let again = bob
        .node()
        .community_import("Family", &removal.token)
        .unwrap();
    assert_eq!(again.applied, 0);
}

#[test]
fn the_founder_promotes_a_member_who_then_administers() {
    let (alice, bob, carol) = (Person::new(), Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    join_family(&alice, &bob);

    // A mere member cannot promote anyone, nor invite.
    assert!(bob.node().community_invite("Family", 3600).is_err());
    // Unknown member: refused.
    assert!(alice
        .node()
        .community_promote("Family", "00000000")
        .is_err());

    let update = alice
        .node()
        .community_promote("Family", &bob.id()[..8])
        .unwrap();
    let role_of = |p: &Person| {
        alice
            .node()
            .community_members("Family")
            .unwrap()
            .into_iter()
            .find(|m| m.member_id == p.id())
            .unwrap()
            .role
    };
    assert_eq!(role_of(&bob), "admin");
    // Promoting twice is refused.
    assert!(alice
        .node()
        .community_promote("Family", &bob.id()[..8])
        .is_err());

    // Bob imports the update and can now invite and admit.
    let report = bob
        .node()
        .community_import("Family", &update.token)
        .unwrap();
    assert_eq!((report.applied, report.rejected), (1, 0));
    assert_eq!(bob.node().communities()[0].my_role, "admin");
    let invite = bob.node().community_invite("Family", 3600).unwrap();
    let started = carol.node().community_join(&invite.token).unwrap();
    let welcome = bob
        .node()
        .community_admit("Family", &started.token, &carol.fingerprint())
        .unwrap();
    carol.node().community_accept(&welcome.token).unwrap();

    // Only the founder promotes: Bob cannot appoint Carol.
    let err = bob
        .node()
        .community_promote("Family", &carol.id()[..8])
        .unwrap_err();
    assert!(
        matches!(err, NodeError::Community(CommunityError::NotFounder)),
        "{err}"
    );
}

#[test]
fn the_founder_demotes_an_administrator_and_always_remains_one() {
    let (alice, mut bob, carol) = (Person::new(), Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    join_family(&alice, &bob);
    // A promotion in the second of the admission is dated the next one: let it be now.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let promotion = alice
        .node()
        .community_promote("Family", &bob.id()[..8])
        .unwrap();
    bob.node()
        .community_import("Family", &promotion.token)
        .unwrap();
    // Bob, an administrator, admits Carol.
    let invite = bob.node().community_invite("Family", 3600).unwrap();
    let started = carol.node().community_join(&invite.token).unwrap();
    let welcome = bob
        .node()
        .community_admit("Family", &started.token, &carol.fingerprint())
        .unwrap();
    carol.node().community_accept(&welcome.token).unwrap();

    // The founder is always an administrator; a member who is not one cannot be demoted.
    let err = alice
        .node()
        .community_demote("Family", &alice.id()[..8])
        .unwrap_err();
    assert!(
        matches!(
            err,
            NodeError::Community(CommunityError::CannotDemoteFounder)
        ),
        "{err}"
    );
    assert!(matches!(
        alice.node().community_demote("Family", "00000000"),
        Err(NodeError::Invalid(_))
    ));
    // Only the founder demotes.
    let err = bob
        .node()
        .community_demote("Family", &bob.id()[..8])
        .unwrap_err();
    assert!(
        matches!(err, NodeError::Community(CommunityError::NotFounder)),
        "{err}"
    );

    let demotion = alice
        .node()
        .community_demote("Family", &bob.id()[..8])
        .unwrap();
    let members = alice.node().community_members("Family").unwrap();
    let role = |p: &Person| {
        members
            .iter()
            .find(|m| m.member_id == p.id())
            .unwrap()
            .clone()
    };
    assert_eq!(role(&bob).role, "member");
    assert_eq!(role(&alice).role, "admin");
    assert!(role(&alice).is_founder && !role(&bob).is_founder);
    assert!(matches!(
        alice.node().community_demote("Family", &bob.id()[..8]),
        Err(NodeError::Community(CommunityError::NotAnAdmin))
    ));

    // Bob imports it (and keeps it after a restart): he cannot invite any more.
    let report = bob
        .node()
        .community_import("Family", &demotion.token)
        .unwrap();
    assert_eq!((report.applied, report.rejected), (1, 0));
    bob.restart();
    assert_eq!(bob.node().communities()[0].my_role, "member");
    assert!(bob.node().community_invite("Family", 3600).is_err());
    // Carol, admitted while he was an administrator, remains a member for everyone.
    let export = alice.node().community_export("Family").unwrap();
    let report = carol
        .node()
        .community_import("Family", &export.token)
        .unwrap();
    assert_eq!(report.rejected, 0);
    assert_eq!(carol.node().communities()[0].my_role, "member");
}

#[test]
fn removal_arguments_are_validated() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    join_family(&alice, &bob);
    for bad in ["", "abc", "zzzzzzzz", "00000000"] {
        assert!(
            matches!(
                alice.node().community_remove("Family", bad),
                Err(NodeError::Invalid(_))
            ),
            "{bad:?}"
        );
    }
    // The founder cannot be removed.
    let err = alice
        .node()
        .community_remove("Family", &alice.id()[..8])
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
    alice.node().found_community("Family").unwrap();
    join_family(&alice, &bob);
    zoe.node().found_community("Family").unwrap();

    // Alice's roster contains Bob; Zoe's (another community) is rejected.
    let export = alice.node().community_export("Family").unwrap();
    let report = bob
        .node()
        .community_import("Family", &export.token)
        .unwrap();
    assert_eq!(report.rejected, 0);
    let foreign = zoe.node().community_export("Family").unwrap();
    let report = bob
        .node()
        .community_import("Family", &foreign.token)
        .unwrap();
    assert_eq!((report.applied, report.rejected), (0, 1));
    assert_eq!(bob.node().community_members("Family").unwrap().len(), 2);
}

#[test]
fn tokens_of_the_wrong_kind_or_garbage_are_refused_clearly() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    let invite = alice.node().community_invite("Family", 3600).unwrap();

    let err = bob.node().community_accept(&invite.token).unwrap_err();
    assert!(err.to_string().contains("an invitation"), "{err}");
    for bad in ["", "anything", "amana-invite:", "amana-invite:AAAA"] {
        assert!(bob.node().community_join(bad).is_err(), "{bad:?}");
        assert!(bob.node().accept_grant(bad, None).is_err(), "{bad:?}");
        assert!(alice.node().community_inspect_join(bad).is_err(), "{bad:?}");
    }
    // A truncated invitation (incomplete copy) is rejected with no effect.
    let truncated = &invite.token[..invite.token.len() - 20];
    assert!(bob.node().community_join(truncated).is_err());
    assert!(bob.node().communities().is_empty());
}

// ----- Space sharing ----------------------------------------------------------------

#[test]
fn a_space_is_shared_read_only() {
    let (alice, bob, carol) = (Person::new(), Person::new(), Person::new());
    alice.node().create_space("photos").unwrap();
    alice
        .node()
        .add_file("photos", "2026/summer.jpg", &b"sun"[..])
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
    assert_eq!(bob.read("photos-alice", "2026/summer.jpg").unwrap(), b"sun");
    assert_eq!(bob.node().list("photos-alice", "2026").unwrap().len(), 1);

    // Read-only.
    assert!(matches!(
        bob.node()
            .add_file("photos-alice", "intruder.txt", &b"x"[..]),
        Err(NodeError::Library(LibraryError::NotOwner))
    ));
    assert!(matches!(
        bob.node().remove("photos-alice", "2026/summer.jpg"),
        Err(NodeError::Library(LibraryError::NotOwner))
    ));
    // The share is only useful to its recipient.
    assert!(matches!(
        carol.node().accept_grant(&share.token, None),
        Err(NodeError::Library(LibraryError::GrantNotForYou))
    ));
    // No sharing with oneself, nor with something that is not an identity.
    assert!(alice
        .node()
        .share_space("photos", &alice.member_token(), false)
        .is_err());
    assert!(alice
        .node()
        .share_space("photos", "amana-member:AAAA", false)
        .is_err());
    // A received space is not ours: it cannot be re-shared.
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
        .accept_grant(&share.token, Some("other-name"))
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
        .add_file("photos", "before.txt", &b"before the rotation"[..])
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
        bob.read("photos", "before.txt").unwrap(),
        b"before the rotation"
    );

    // Alice removes Bob. Carol receives a new share; Bob gets nothing.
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
        .add_file("photos", "after.txt", &b"after the rotation"[..])
        .unwrap();
    replicate(&alice, &bob);
    replicate(&alice, &carol);

    carol.node().accept_grant(&regrants[0].token, None).unwrap();
    assert_eq!(
        carol.read("photos", "after.txt").unwrap(),
        b"after the rotation"
    );
    assert_eq!(
        carol.read("photos", "before.txt").unwrap(),
        b"before the rotation"
    );
    assert_eq!(carol.node().spaces()[0].epoch, 1);

    // Bob can no longer read the current version, neither the new nor the old content.
    for path in ["after.txt", "before.txt"] {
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
        .add_file("photos", "a.txt", &b"content"[..])
        .unwrap();
    let share = alice
        .node()
        .share_space("photos", &bob.member_token(), false)
        .unwrap();
    bob.node()
        .accept_grant(&share.token, Some("received"))
        .unwrap();
    replicate(&alice, &bob);

    alice.restart();
    bob.restart();
    assert_eq!(alice.node().space_readers("photos").unwrap().len(), 1);
    assert_eq!(bob.read("received", "a.txt").unwrap(), b"content");
    // Alice can then remove Bob: her readers were persisted.
    assert!(alice.node().revoke_reader("photos", &bob.id()[..8]).is_ok());
}

#[test]
fn nothing_secret_leaks_into_logs_or_errors() {
    let (alice, bob) = (Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    let invite = alice.node().community_invite("Family", 3600).unwrap();
    let body = invite.token.split_once(':').unwrap().1.to_string();
    let err = bob
        .node()
        .community_accept(&invite.token)
        .unwrap_err()
        .to_string();
    assert!(
        !err.contains(&body[..40]),
        "the token must not be repeated in the error"
    );
}

#[test]
fn a_shared_space_and_a_community_can_be_left_but_not_our_own_space() {
    let (alice, mut bob) = (Person::new(), Person::new());
    alice.node().found_community("Family").unwrap();
    join_family(&alice, &bob);
    alice.node().create_space("photos").unwrap();
    let share = alice
        .node()
        .share_space("photos", &bob.member_token(), false)
        .unwrap();
    bob.node()
        .accept_grant(&share.token, Some("photos-alice"))
        .unwrap();

    // A space of our own is not "forgotten".
    assert!(matches!(
        alice.node().forget_shared_space("photos"),
        Err(NodeError::Invalid(_))
    ));
    assert_eq!(alice.node().spaces().len(), 1);

    bob.node().forget_shared_space("photos-alice").unwrap();
    assert!(bob.node().spaces().is_empty());
    assert!(matches!(
        bob.node().forget_shared_space("photos-alice"),
        Err(NodeError::NoSuchSpace(_))
    ));
    // The owner can share it again.
    bob.node()
        .accept_grant(&share.token, Some("photos-alice"))
        .unwrap();
    bob.node().forget_shared_space("photos-alice").unwrap();

    bob.node().community_leave("Family").unwrap();
    assert!(bob.node().communities().is_empty());
    assert!(matches!(
        bob.node().community_leave("Family"),
        Err(NodeError::NoSuchCommunity(_))
    ));
    bob.restart();
    assert!(bob.node().communities().is_empty() && bob.node().spaces().is_empty());
}

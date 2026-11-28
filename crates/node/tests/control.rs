//! Le protocole de contrôle, de bout en bout et **en processus**: chaque requête passe par
//! `control::handle`, comme dans le daemon. Les tests de la CLI lancent de vrais binaires, qu'on
//! arrête en les tuant: la couverture de leur code se perd. Ceux-ci la mesurent, et fixent la forme
//! JSON du protocole (un changement involontaire casserait les clients).

mod support;

use amana_node::{
    control::{handle, Reply, Request, Response},
    schedule::{parse_days, parse_time, LimitSpec, RateSpec, Rule},
    Change, RetentionPolicy,
};
use support::*;
use tokio::runtime::Runtime;

fn ok(node: &amana_node::Node, request: Request) -> Reply {
    match handle(node, request.clone()) {
        Response::Ok { reply } => reply,
        Response::Error { code, message } => panic!("{request:?}: {code}: {message}"),
    }
}

fn err(node: &amana_node::Node, request: Request) -> (String, String) {
    match handle(node, request.clone()) {
        Response::Error { code, message } => (code, message),
        Response::Ok { reply } => panic!("{request:?} aurait dû échouer, a rendu {reply:?}"),
    }
}

fn s(x: &str) -> String {
    x.to_string()
}

#[test]
fn every_request_goes_through_the_dispatcher() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = (Member::new(&rt), Member::new(&rt));
    let (a, b) = (&*alice.node, &*bob.node);
    let tmp = tempfile::tempdir().unwrap();

    // Identité et état.
    assert!(matches!(ok(a, Request::Status), Reply::Status(_)));
    let Reply::Identity(bob_id) = ok(b, Request::Whoami) else {
        panic!()
    };

    // Fichiers.
    assert!(matches!(
        ok(a, Request::SpaceCreate { name: s("docs") }),
        Reply::Space(_)
    ));
    let Reply::Spaces { spaces } = ok(a, Request::SpaceList) else {
        panic!()
    };
    assert_eq!(spaces.len(), 1);
    let src = tmp.path().join("a.txt");
    std::fs::write(&src, b"bonjour").unwrap();
    ok(
        a,
        Request::FilesAdd {
            space: s("docs"),
            path: s("a.txt"),
            source: src.clone(),
        },
    );
    ok(
        a,
        Request::FilesAdd {
            space: s("docs"),
            path: s("dossier/b.txt"),
            source: src.clone(),
        },
    );
    let Reply::Entries { entries } = ok(
        a,
        Request::FilesLs {
            space: s("docs"),
            path: s(""),
        },
    ) else {
        panic!()
    };
    assert_eq!(entries.len(), 2);
    let dest = tmp.path().join("out.txt");
    ok(
        a,
        Request::FilesGet {
            space: s("docs"),
            path: s("a.txt"),
            dest: dest.clone(),
            overwrite: false,
        },
    );
    assert_eq!(std::fs::read(&dest).unwrap(), b"bonjour");
    // Écraser exige `overwrite`.
    let (code, _) = err(
        a,
        Request::FilesGet {
            space: s("docs"),
            path: s("a.txt"),
            dest: dest.clone(),
            overwrite: false,
        },
    );
    assert_eq!(code, "invalid");
    ok(
        a,
        Request::FilesGet {
            space: s("docs"),
            path: s("a.txt"),
            dest: dest.clone(),
            overwrite: true,
        },
    );
    let Reply::History { versions } = ok(a, Request::FilesHistory { space: s("docs") }) else {
        panic!()
    };
    assert_eq!(versions.len(), 2);
    ok(
        a,
        Request::FilesRm {
            space: s("docs"),
            path: s("dossier/b.txt"),
        },
    );
    // Sources invalides.
    let (code, _) = err(
        a,
        Request::FilesAdd {
            space: s("docs"),
            path: s("x"),
            source: tmp.path().join("absent"),
        },
    );
    assert_eq!(code, "invalid");
    let (code, msg) = err(
        a,
        Request::FilesAdd {
            space: s("docs"),
            path: s("x"),
            source: tmp.path().to_path_buf(),
        },
    );
    assert_eq!(code, "invalid");
    assert!(msg.contains("pas un fichier"), "{msg}");
    let (code, _) = err(
        a,
        Request::FilesLs {
            space: s("inconnu"),
            path: s(""),
        },
    );
    assert_eq!(code, "not_found");

    // Communauté: invitation, demande, admission, acceptation, annuaire.
    ok(a, Request::CommunityCreate { name: s("Famille") });
    let Reply::Communities { communities } = ok(a, Request::CommunityList) else {
        panic!()
    };
    assert_eq!(communities.len(), 1);
    let Reply::Token(invite) = ok(
        a,
        Request::CommunityInvite {
            community: s("Famille"),
            ttl_secs: 3600,
        },
    ) else {
        panic!()
    };
    let Reply::JoinStarted(started) = ok(
        b,
        Request::CommunityJoin {
            invitation: invite.token,
        },
    ) else {
        panic!()
    };
    let Reply::JoinInfo(info) = ok(
        a,
        Request::CommunityInspectJoin {
            request: started.token.clone(),
        },
    ) else {
        panic!()
    };
    assert_eq!(info.fingerprint, bob_id.fingerprint);
    // Mauvaise empreinte: refusée.
    let (code, _) = err(
        a,
        Request::CommunityAdmit {
            community: s("Famille"),
            request: started.token.clone(),
            fingerprint: s("0000-0000"),
        },
    );
    assert!(!code.is_empty());
    let Reply::Token(welcome) = ok(
        a,
        Request::CommunityAdmit {
            community: s("Famille"),
            request: started.token,
            fingerprint: bob_id.fingerprint.clone(),
        },
    ) else {
        panic!()
    };
    ok(
        b,
        Request::CommunityAccept {
            welcome: welcome.token,
        },
    );
    let Reply::Members { members } = ok(
        a,
        Request::CommunityMembers {
            community: s("Famille"),
        },
    ) else {
        panic!()
    };
    assert_eq!(members.len(), 2);
    let Reply::Token(roster) = ok(
        a,
        Request::CommunityExport {
            community: s("Famille"),
        },
    ) else {
        panic!()
    };
    assert!(matches!(
        ok(
            b,
            Request::CommunityImport {
                community: s("Famille"),
                roster: roster.token
            }
        ),
        Reply::Imported(_)
    ));

    // Partage d'un espace.
    let Reply::Share(grant) = ok(
        a,
        Request::SpaceShare {
            space: s("docs"),
            member: bob_id.member_token.clone(),
            history: false,
        },
    ) else {
        panic!()
    };
    ok(
        b,
        Request::SpaceAccept {
            grant: grant.token,
            name: Some(s("docs-alice")),
        },
    );
    let Reply::Readers { readers } = ok(a, Request::SpaceReaders { space: s("docs") }) else {
        panic!()
    };
    assert_eq!(readers.len(), 1);

    // Réseau.
    let Reply::Net(net) = ok(a, Request::NetInfo) else {
        panic!()
    };
    assert!(net.ticket.starts_with("amana-peer:"));
    let Reply::Peer(peer) = ok(
        b,
        Request::PeerAdd {
            ticket: net.ticket,
            via: vec![],
        },
    ) else {
        panic!()
    };
    assert!(peer.connected);
    assert!(matches!(ok(b, Request::NetSync), Reply::Sync(_)));
    assert!(matches!(
        ok(
            b,
            Request::SpacePull {
                space: s("docs-alice")
            }
        ),
        Reply::Pulled(_)
    ));
    assert!(matches!(ok(a, Request::HostingInfo), Reply::Hosting(_)));
    // Audit d'Alice: Bob héberge peut-être; le rapport existe quoi qu'il arrive.
    assert!(matches!(
        ok(a, Request::Audit { sample: Some(4) }),
        Reply::Audit(_)
    ));
    assert!(matches!(
        ok(
            b,
            Request::PeerRemove {
                peer: peer.device[..16].to_string()
            }
        ),
        Reply::Done
    ));
    let (code, _) = err(b, Request::PeerRemove { peer: s("zz") });
    assert!(!code.is_empty());

    // Retrait d'un lecteur et d'un membre.
    let Reply::Regrants { .. } = ok(
        a,
        Request::SpaceRevoke {
            space: s("docs"),
            member: bob_id.member_id[..16].to_string(),
        },
    ) else {
        panic!()
    };
    ok(
        a,
        Request::CommunityRemove {
            community: s("Famille"),
            member: bob_id.member_id[..16].to_string(),
        },
    );

    // Entretien.
    let Reply::Maintenance(m) = ok(a, Request::Verify { now: true }) else {
        panic!()
    };
    assert!(m.scrub.last_completed.is_some());
    assert!(matches!(
        ok(a, Request::Verify { now: false }),
        Reply::Maintenance(_)
    ));
    assert!(matches!(
        ok(
            a,
            Request::Gc {
                dry_run: true,
                hosted: false,
                grace_hours: Some(0)
            }
        ),
        Reply::Gc(_)
    ));
    assert!(matches!(
        ok(
            a,
            Request::Gc {
                dry_run: false,
                hosted: false,
                grace_hours: None
            }
        ),
        Reply::Gc(_)
    ));
    assert!(matches!(
        ok(a, Request::Pack { stats_only: true }),
        Reply::Pack(_)
    ));
    assert!(matches!(
        ok(a, Request::Pack { stats_only: false }),
        Reply::Pack(_)
    ));

    // Rétention.
    assert!(matches!(ok(a, Request::RetentionGet), Reply::Retention(_)));
    ok(
        a,
        Request::RetentionSet {
            policy: RetentionPolicy {
                keep_versions: Some(3),
                ..Default::default()
            },
        },
    );
    let Reply::Retention(r) = ok(
        a,
        Request::RetentionUpdate {
            versions: Change::Keep,
            days: Change::Set(10),
            cache_max_bytes: Change::Keep,
        },
    ) else {
        panic!()
    };
    assert_eq!(
        (r.policy.keep_versions, r.policy.keep_days),
        (Some(3), Some(10))
    );
    let (code, _) = err(
        a,
        Request::RetentionUpdate {
            versions: Change::Keep,
            days: Change::Keep,
            cache_max_bytes: Change::Keep,
        },
    );
    assert_eq!(code, "invalid");

    // Limites.
    assert!(matches!(ok(a, Request::LimitsGet), Reply::Limits(_)));
    let k = |n: u64| RateSpec::Limited {
        bytes_per_sec: n << 10,
    };
    let Reply::Limits(l) = ok(
        a,
        Request::LimitsSetDefaults {
            up: Some(k(100)),
            down: None,
            disk: Some(k(2048)),
        },
    ) else {
        panic!()
    };
    assert_eq!(l.disk, k(2048));
    let rule = Rule {
        name: s("nuit"),
        days: parse_days("tous").unwrap(),
        from: parse_time("23:00").unwrap(),
        to: parse_time("06:00").unwrap(),
        limits: LimitSpec::PAUSED,
    };
    let Reply::Limits(l) = ok(a, Request::LimitsAddRule { rule }) else {
        panic!()
    };
    assert_eq!(l.policy.rules.len(), 1);
    ok(a, Request::LimitsRemoveRule { name: s("nuit") });
    let (code, _) = err(a, Request::LimitsRemoveRule { name: s("absente") });
    assert_eq!(code, "invalid");
    ok(
        a,
        Request::LimitsSet {
            policy: Default::default(),
        },
    );
    ok(a, Request::LimitsClear);

    assert!(matches!(ok(a, Request::Stop), Reply::Stopping));
}

#[test]
fn requests_that_need_a_network_say_so_when_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) =
        amana_node::Node::init(dir.path(), PASS, amana_node::KdfParams::INSECURE_FAST).unwrap();
    for request in [
        Request::NetInfo,
        Request::NetSync,
        Request::HostingInfo.clone(),
        Request::PeerRemove {
            peer: s("0123456789abcdef"),
        },
        Request::Audit { sample: None },
    ] {
        let r = handle(&node, request.clone());
        match (&request, r) {
            // `HostingInfo` ne dépend pas du réseau.
            (Request::HostingInfo, Response::Ok { .. }) => {}
            (_, Response::Error { message, .. }) => {
                assert!(!message.is_empty(), "{request:?}");
            }
            (_, other) => panic!("{request:?}: {other:?}"),
        }
    }
}

/// Fige la forme JSON du protocole: un client écrit à la main (ou une autre version) doit continuer
/// à fonctionner.
#[test]
fn the_wire_format_is_stable() {
    let cases: Vec<(&str, Request)> = vec![
        (r#"{"cmd":"status"}"#, Request::Status),
        (
            r#"{"cmd":"files_get","space":"docs","path":"a","dest":"/tmp/x"}"#,
            Request::FilesGet {
                space: s("docs"),
                path: s("a"),
                dest: "/tmp/x".into(),
                overwrite: false,
            },
        ),
        (
            r#"{"cmd":"files_ls","space":"docs"}"#,
            Request::FilesLs {
                space: s("docs"),
                path: s(""),
            },
        ),
        (
            r#"{"cmd":"gc","dry_run":true}"#,
            Request::Gc {
                dry_run: true,
                hosted: false,
                grace_hours: None,
            },
        ),
        (r#"{"cmd":"audit"}"#, Request::Audit { sample: None }),
        (
            r#"{"cmd":"limits_set_defaults","up":{"mode":"limited","bytes_per_sec":1024},"disk":{"mode":"paused"}}"#,
            Request::LimitsSetDefaults {
                up: Some(RateSpec::Limited {
                    bytes_per_sec: 1024,
                }),
                down: None,
                disk: Some(RateSpec::Paused),
            },
        ),
        (
            r#"{"cmd":"retention_update","versions":{"change":"set","value":5},"days":{"change":"clear"},"cache_max_bytes":{"change":"keep"}}"#,
            Request::RetentionUpdate {
                versions: Change::Set(5),
                days: Change::Clear,
                cache_max_bytes: Change::Keep,
            },
        ),
    ];
    for (json, expected) in cases {
        let parsed: Request = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
        assert_eq!(parsed, expected, "{json}");
        // Aller-retour.
        let again: Request =
            serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
        assert_eq!(again, expected);
    }
    // Une requête inconnue est refusée proprement.
    assert!(serde_json::from_str::<Request>(r#"{"cmd":"inconnue"}"#).is_err());
    // Les réponses ont une forme stable aussi.
    let r = serde_json::to_value(Response::Ok { reply: Reply::Done }).unwrap();
    assert_eq!(
        r,
        serde_json::json!({"status":"ok","reply":{"type":"done"}})
    );
    let r = serde_json::to_value(Response::Error {
        code: s("invalid"),
        message: s("x"),
    })
    .unwrap();
    assert_eq!(
        r,
        serde_json::json!({"status":"error","code":"invalid","message":"x"})
    );
}

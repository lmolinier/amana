//! The control protocol, end to end and **in-process**: every request goes through
//! `control::handle`, as in the daemon. The CLI tests launch real binaries, which are stopped by
//! killing them: their code coverage is lost. These tests measure it, and pin the JSON shape of
//! the protocol (an accidental change would break clients).

mod support;

use amana_node::{
    control::{handle, Reply, Request, Response},
    schedule::{parse_days, parse_time, LimitSpec, RateSpec, Rule},
    Change, QuotaUpdate, RetentionPolicy,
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
        Response::Ok { reply } => panic!("{request:?} should have failed, returned {reply:?}"),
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

    // Identity and status.
    assert!(matches!(ok(a, Request::Status), Reply::Status(_)));
    let Reply::Identity(bob_id) = ok(b, Request::Whoami) else {
        panic!()
    };

    // Files.
    assert!(matches!(
        ok(a, Request::SpaceCreate { name: s("docs") }),
        Reply::Space(_)
    ));
    let Reply::Spaces { spaces } = ok(a, Request::SpaceList) else {
        panic!()
    };
    assert_eq!(spaces.len(), 1);
    let src = tmp.path().join("a.txt");
    std::fs::write(&src, b"hello").unwrap();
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
            path: s("folder/b.txt"),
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
    assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
    // Overwriting requires `overwrite`.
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
            path: s("folder/b.txt"),
        },
    );
    // Invalid sources.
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
    assert!(msg.contains("is not a file"), "{msg}");
    let (code, _) = err(
        a,
        Request::FilesLs {
            space: s("unknown"),
            path: s(""),
        },
    );
    assert_eq!(code, "not_found");

    // Community: invitation, request, admission, acceptance, roster.
    ok(a, Request::CommunityCreate { name: s("Family") });
    let Reply::Communities { communities } = ok(a, Request::CommunityList) else {
        panic!()
    };
    assert_eq!(communities.len(), 1);
    let Reply::Token(invite) = ok(
        a,
        Request::CommunityInvite {
            community: s("Family"),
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
    // Wrong fingerprint: rejected.
    let (code, _) = err(
        a,
        Request::CommunityAdmit {
            community: s("Family"),
            request: started.token.clone(),
            fingerprint: s("0000-0000"),
        },
    );
    assert!(!code.is_empty());
    let Reply::Token(welcome) = ok(
        a,
        Request::CommunityAdmit {
            community: s("Family"),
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
            community: s("Family"),
        },
    ) else {
        panic!()
    };
    assert_eq!(members.len(), 2);
    let Reply::Token(roster) = ok(
        a,
        Request::CommunityExport {
            community: s("Family"),
        },
    ) else {
        panic!()
    };
    assert!(matches!(
        ok(
            b,
            Request::CommunityImport {
                community: s("Family"),
                roster: roster.token
            }
        ),
        Reply::Imported(_)
    ));

    // Sharing a space.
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

    // Network.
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
    // Alice's audit: Bob may or may not host; a report exists either way.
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

    // Removing a reader and a member.
    let Reply::Regrants { .. } = ok(
        a,
        Request::SpaceRevoke {
            space: s("docs"),
            member: bob_id.member_id[..16].to_string(),
        },
    ) else {
        panic!()
    };
    let Reply::Token(update) = ok(
        a,
        Request::CommunityPromote {
            community: s("Family"),
            member: bob_id.member_id[..16].to_string(),
        },
    ) else {
        panic!()
    };
    assert!(update.token.starts_with("amana-roster:"));
    let Reply::Token(update) = ok(
        a,
        Request::CommunityDemote {
            community: s("Family"),
            member: bob_id.member_id[..16].to_string(),
        },
    ) else {
        panic!()
    };
    assert!(update.token.starts_with("amana-roster:"));
    ok(
        a,
        Request::CommunityRemove {
            community: s("Family"),
            member: bob_id.member_id[..16].to_string(),
        },
    );

    // Maintenance.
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

    // Retention.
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

    // Limits.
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
        name: s("night"),
        days: parse_days("all").unwrap(),
        from: parse_time("23:00").unwrap(),
        to: parse_time("06:00").unwrap(),
        limits: LimitSpec::PAUSED,
    };
    let Reply::Limits(l) = ok(a, Request::LimitsAddRule { rule }) else {
        panic!()
    };
    assert_eq!(l.policy.rules.len(), 1);
    ok(a, Request::LimitsRemoveRule { name: s("night") });
    let (code, _) = err(a, Request::LimitsRemoveRule { name: s("absent") });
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
fn quota_usage_and_account_requests_go_through_the_dispatcher() {
    let rt = Runtime::new().unwrap();
    let alice = Member::new(&rt);
    let a = &*alice.node;

    // Usage and quotas.
    let Reply::Usage(usage) = ok(a, Request::Usage) else {
        panic!()
    };
    assert_eq!(usage.storage.quota, None);
    assert!(usage.disk.is_some());
    let Reply::Quota(policy) = ok(a, Request::QuotaGet) else {
        panic!()
    };
    // Nothing is set, and the reply says what members get by default (50 GiB).
    assert_eq!(
        policy,
        amana_node::QuotaPolicy {
            hosting_member_effective: Some(50 << 30),
            ..amana_node::QuotaPolicy::default()
        }
    );
    let Reply::Quota(policy) = ok(
        a,
        Request::QuotaUpdate {
            update: QuotaUpdate {
                storage: Change::Set(1 << 30),
                ..QuotaUpdate::default()
            },
        },
    ) else {
        panic!()
    };
    assert_eq!(policy.storage, Some(1 << 30));
    // A bad value is refused with the stable code, and nothing changes.
    let (code, _) = err(
        a,
        Request::QuotaUpdate {
            update: QuotaUpdate {
                storage: Change::Set(0),
                ..QuotaUpdate::default()
            },
        },
    );
    assert_eq!(code, "invalid");
    let (code, message) = err(
        a,
        Request::QuotaUpdate {
            update: QuotaUpdate {
                member: Some((s("abcd1234"), Change::Set(5))),
                ..QuotaUpdate::default()
            },
        },
    );
    assert_eq!(
        (code.as_str(), message.contains("no member hosted")),
        ("invalid", true)
    );

    // Without family accounts enabled, every account request says so.
    for request in [
        Request::AccountList,
        Request::AccountCreate {
            name: s("alice"),
            ttl_secs: None,
            community: None,
        },
        Request::AccountLock { name: s("alice") },
        Request::AccountRemove {
            name: s("alice"),
            confirm: s("alice"),
        },
        Request::AccountQuota {
            name: s("alice"),
            update: None,
        },
        Request::AccountShare {
            owner: s("admin"),
            space: s("docs"),
            with: vec![s("all")],
            history: false,
        },
        Request::AccountUnshare {
            owner: s("admin"),
            space: s("docs"),
            from: vec![s("bob")],
        },
        Request::AccountReaders {
            owner: s("admin"),
            space: s("docs"),
        },
    ] {
        let (code, message) = err(a, request.clone());
        assert_eq!(code, "invalid", "{request:?}");
        assert!(message.contains("not enabled"), "{request:?}: {message}");
    }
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
            // `HostingInfo` does not depend on the network.
            (Request::HostingInfo, Response::Ok { .. }) => {}
            (_, Response::Error { message, .. }) => {
                assert!(!message.is_empty(), "{request:?}");
            }
            (_, other) => panic!("{request:?}: {other:?}"),
        }
    }
}

/// Pins the JSON shape of the protocol: a hand-written client (or another version) must keep
/// working.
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
        (r#"{"cmd":"usage"}"#, Request::Usage),
        (r#"{"cmd":"quota_get"}"#, Request::QuotaGet),
        (
            r#"{"cmd":"quota_update","update":{"storage":{"change":"set","value":100},"member":["ab",{"change":"clear"}]}}"#,
            Request::QuotaUpdate {
                update: QuotaUpdate {
                    storage: Change::Set(100),
                    member: Some((s("ab"), Change::Clear)),
                    ..QuotaUpdate::default()
                },
            },
        ),
        (
            r#"{"cmd":"account_create","name":"alice"}"#,
            Request::AccountCreate {
                name: s("alice"),
                ttl_secs: None,
                community: None,
            },
        ),
        (r#"{"cmd":"account_list"}"#, Request::AccountList),
        (
            r#"{"cmd":"account_quota","name":"alice"}"#,
            Request::AccountQuota {
                name: s("alice"),
                update: None,
            },
        ),
        (
            r#"{"cmd":"account_share","owner":"admin","space":"docs","with":["all"]}"#,
            Request::AccountShare {
                owner: s("admin"),
                space: s("docs"),
                with: vec![s("all")],
                history: false,
            },
        ),
    ];
    for (json, expected) in cases {
        let parsed: Request = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
        assert_eq!(parsed, expected, "{json}");
        // Round trip.
        let again: Request =
            serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
        assert_eq!(again, expected);
    }
    // An unknown request is cleanly rejected.
    assert!(serde_json::from_str::<Request>(r#"{"cmd":"unknown"}"#).is_err());
    // Responses have a stable shape too.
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

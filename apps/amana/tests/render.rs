//! Human-readable formatting of replies: the replies come from a real node (in-process), the
//! rare cases (failures, warnings) from hand-written JSON.

use std::sync::Arc;

use amana_app::render::{render_reply, Rendered};
use amana_node::{
    control::{handle, Reply, Request, Response},
    KdfParams, NetOptions, Node,
};
use serde_json::json;

fn reply(node: &Node, request: Request) -> Reply {
    match handle(node, request.clone()) {
        Response::Ok { reply } => reply,
        Response::Error { message, .. } => panic!("{request:?}: {message}"),
    }
}

fn s(x: &str) -> String {
    x.to_string()
}

fn from_json(v: serde_json::Value) -> Reply {
    serde_json::from_value(v).expect("valid reply")
}

/// Everything the command writes (normal output, then accompanying messages).
fn out(r: &Reply) -> String {
    let Rendered { out, err } = render_reply(r);
    format!("{out}{err}")
}

fn node(rt: &tokio::runtime::Runtime) -> (tempfile::TempDir, Arc<Node>) {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        dir.path(),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    let node = Arc::new(node);
    node.start_network(
        rt.handle().clone(),
        NetOptions {
            listen: vec!["127.0.0.1:0".parse().unwrap()],
            auto_sync: false,
            portmap: false,
            ..NetOptions::default()
        },
    )
    .unwrap();
    (dir, node)
}

#[test]
fn replies_of_a_real_node_are_readable() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ((_da, a), (_db, b)) = (node(&rt), node(&rt));
    let tmp = tempfile::tempdir().unwrap();

    // Nothing yet: the welcome messages guide the user.
    assert!(out(&reply(&a, Request::SpaceList)).contains("No spaces"));
    assert!(out(&reply(&a, Request::HostingInfo)).contains("not hosting anything"));
    let net = out(&reply(&a, Request::NetInfo));
    assert!(
        net.contains("Device:") && net.contains("amana-peer:"),
        "{net}"
    );
    assert!(net.contains("none") && net.contains("Peers:"), "{net}");

    let text = out(&reply(&a, Request::SpaceCreate { name: s("docs") }));
    assert!(text.contains("\"docs\" created"), "{text}");
    let src = tmp.path().join("a.txt");
    std::fs::write(&src, b"bonjour").unwrap();
    let text = out(&reply(
        &a,
        Request::FilesAdd {
            space: s("docs"),
            path: s("a.txt"),
            source: src,
        },
    ));
    assert!(text.contains("chunk"), "{text}");
    let text = out(&reply(&a, Request::SpaceList));
    assert!(text.contains("docs") && text.contains("owner"), "{text}");
    let text = out(&reply(
        &a,
        Request::FilesLs {
            space: s("docs"),
            path: s(""),
        },
    ));
    assert!(text.contains("a.txt"), "{text}");
    let text = out(&reply(&a, Request::FilesHistory { space: s("docs") }));
    assert!(text.contains('0') && !text.is_empty(), "{text}");
    assert_eq!(
        out(&reply(
            &a,
            Request::FilesRm {
                space: s("docs"),
                path: s("a.txt")
            }
        ))
        .trim(),
        "Done."
    );

    // Community.
    let text = out(&reply(&a, Request::CommunityCreate { name: s("Famille") }));
    assert!(text.contains("\"Famille\" created"), "{text}");
    assert!(out(&reply(&a, Request::CommunityList)).contains("Famille"));
    let Reply::Identity(bob) = reply(&b, Request::Whoami) else {
        panic!()
    };
    let text = out(&Reply::Identity(bob.clone()));
    assert!(text.contains(&bob.fingerprint), "{text}");
    let Reply::Token(invite) = reply(
        &a,
        Request::CommunityInvite {
            community: s("Famille"),
            ttl_secs: 3600,
        },
    ) else {
        panic!()
    };
    let text = out(&Reply::Token(invite.clone()));
    assert!(text.contains(&invite.token), "{text}");
    let Reply::JoinStarted(started) = reply(
        &b,
        Request::CommunityJoin {
            invitation: invite.token,
        },
    ) else {
        panic!()
    };
    // The token goes to standard output (for a pipe), the instruction and fingerprint to stderr.
    let r = render_reply(&Reply::JoinStarted(started.clone()));
    assert!(r.out.contains(&started.token), "{r:?}");
    assert!(r.err.contains(&started.fingerprint), "{r:?}");
    let Reply::Token(welcome) = reply(
        &a,
        Request::CommunityAdmit {
            community: s("Famille"),
            request: started.token,
            fingerprint: bob.fingerprint.clone(),
        },
    ) else {
        panic!()
    };
    reply(
        &b,
        Request::CommunityAccept {
            welcome: welcome.token,
        },
    );
    let text = out(&reply(
        &a,
        Request::CommunityMembers {
            community: s("Famille"),
        },
    ));
    assert!(
        text.contains("(you)") && text.contains("admin") || text.contains("founder"),
        "{text}"
    );
    let Reply::Token(roster) = reply(
        &a,
        Request::CommunityExport {
            community: s("Famille"),
        },
    ) else {
        panic!()
    };
    let text = out(&reply(
        &b,
        Request::CommunityImport {
            community: s("Famille"),
            roster: roster.token,
        },
    ));
    assert!(text.contains("roster") || text.contains("update"), "{text}");

    // Sharing and network.
    let Reply::Share(grant) = reply(
        &a,
        Request::SpaceShare {
            space: s("docs"),
            member: bob.member_token.clone(),
            history: false,
        },
    ) else {
        panic!()
    };
    let text = out(&Reply::Share(grant.clone()));
    assert!(text.contains(&grant.recipient_fingerprint), "{text}");
    reply(
        &b,
        Request::SpaceAccept {
            grant: grant.token,
            name: Some(s("docs-alice")),
        },
    );
    assert!(out(&reply(&a, Request::SpaceReaders { space: s("docs") })).contains(&bob.fingerprint));
    let Reply::Net(net) = reply(&a, Request::NetInfo) else {
        panic!()
    };
    let text = out(&reply(
        &b,
        Request::PeerAdd {
            ticket: net.ticket,
            via: vec![],
        },
    ));
    assert!(text.contains("Peer added"), "{text}");
    let text = out(&reply(&b, Request::NetInfo));
    assert!(text.contains("connected (direct)"), "{text}");
    assert!(out(&reply(&b, Request::NetSync)).contains("peer(s) reached"));
    let text = out(&reply(
        &b,
        Request::SpacePull {
            space: s("docs-alice"),
        },
    ));
    assert!(text.contains("version") || text.contains("chunk"), "{text}");
    let Rendered { out: o, err } = render_reply(&reply(
        &a,
        Request::SpaceRevoke {
            space: s("docs"),
            member: bob.member_id[..16].to_string(),
        },
    ));
    assert!(!(o.is_empty() && err.is_empty()));

    // Maintenance.
    assert!(out(&reply(&a, Request::Audit { sample: None })).contains("No host"));
    let text = out(&reply(&a, Request::Verify { now: true }));
    assert!(
        text.contains("Last full pass:") && text.contains("Disk budget:"),
        "{text}"
    );
    let text = out(&reply(
        &a,
        Request::Gc {
            dry_run: true,
            hosted: false,
            grace_hours: Some(0),
        },
    ));
    assert!(text.contains("dry run"), "{text}");
    assert!(out(&reply(&a, Request::Pack { stats_only: true })).contains("Local storage:"));
    assert!(out(&reply(&a, Request::RetentionGet)).contains("all"));
    assert!(out(&reply(&a, Request::LimitsGet)).contains("Windows:"));
}

#[test]
fn rare_situations_are_spelled_out() {
    let id = "ab".repeat(32);
    // Integrity check: warnings.
    let text = out(&from_json(json!({
        "type": "maintenance",
        "scrub": {
            "in_progress": true, "cycle_started": 1, "last_completed": null,
            "checked": 3, "bytes": 3000, "corrupt": 1, "repaired": 0,
            "hosted_dropped": 0, "missing_reachable": 1,
            "unrepaired": [id], "presence_error": "space abcd1234: not found"
        },
        "disk_rate": {"mode": "paused"}, "disk_bytes": 5,
        "last_gc": {"dry_run": true, "at": 1, "referenced": 4, "local_orphans": 2,
                    "local_bytes": 2048, "skipped_recent": 1, "hosts": []}
    })));
    for needle in [
        "in progress",
        "never",
        "paused",
        "⚠ Walking",
        "⚠ 1 lost chunk(s)",
        "abababab",
        "Last garbage collection: 2 orphan(s)",
        "dry run",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }
    // Garbage collection on hosts, evicted cache.
    let text = out(&from_json(json!({
        "type": "gc",
        "dry_run": false, "at": 1, "referenced": 10, "local_orphans": 0, "local_bytes": 0,
        "skipped_recent": 3, "cache_bytes": 5_000_000, "cache_evicted": 2, "cache_evicted_bytes": 2_000_000,
        "hosts": [
            {"host": "aaaa", "listed": 10, "orphans": 2, "dropped": 2, "error": null},
            {"host": "bbbb", "listed": 0, "orphans": 0, "dropped": 0, "error": "timed out"}
        ]
    })));
    for needle in [
        "Read cache:",
        "2 chunk(s) evicted",
        "too recent",
        "Host aaaa: 10 chunk(s) listed",
        "Host bbbb: FAILED (timed out)",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }
    // Audit: healthy, repaired, failing, unreachable, demoted, under-replicated.
    let host = |name: &str, ok: u64, missing: u64, repaired: u64, error: Option<&str>| {
        json!({"host": name, "space": "12345678", "challenged": ok + missing, "ok": ok, "missing": missing,
               "corrupt": 0, "repaired": repaired, "unverifiable": 0, "error": error})
    };
    let text = out(&from_json(json!({
        "type": "audit",
        "hosts": [host("healthy", 5, 0, 0, None), host("repaired", 3, 2, 2, None),
                  host("failing", 3, 2, 0, None), host("cut", 0, 0, 0, Some("connection lost"))],
        "spaces": [{"space": "12345678", "copies": 1, "wanted": 2}],
        "demoted": ["failing"]
    })));
    for needle in [
        "healthy",
        "repaired (2 chunk(s) resent)",
        "FAILING",
        "UNREACHABLE OR FAILED (connection lost)",
        "under-replicated",
        "demoted",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }
    // Packing with corrupt chunks.
    let text = out(&from_json(json!({
        "type": "pack", "stats_only": false,
        "done": {"chunks_packed": 10, "packs_written": 1, "bytes_packed": 1000, "skipped_corrupt": 2,
                 "packs_compacted": 1, "reclaimed_bytes": 500},
        "local": {"loose_chunks": 1, "loose_bytes": 1, "packed_chunks": 10, "packed_bytes": 1000, "pack_files": 1, "dead_bytes": 0},
        "hosted": {"loose_chunks": 0, "loose_bytes": 0, "packed_chunks": 0, "packed_bytes": 0, "pack_files": 0, "dead_bytes": 0}
    })));
    assert!(
        text.contains("10 chunk(s) grouped") && text.contains("2 corrupt chunk(s)"),
        "{text}"
    );
    // Network: relay, public address, offline peer, peer connected through the relay.
    let text = out(&from_json(json!({
        "type": "net", "device": "d".repeat(64), "ticket": "amana-peer:xyz",
        "addresses": ["1.2.3.4:7653"], "relay": "https://relay.example/", "public_addresses": ["1.2.3.4:7653"],
        "peers": [
            {"device": "e".repeat(64), "member": null, "label": "Bob", "connected": false, "can_host": false, "path": null},
            {"device": "f".repeat(64), "member": "m", "label": "Carole", "connected": true, "can_host": true, "path": "relay"}
        ],
        "relays": [{"url": "https://relay.example/", "connected": false, "error": null, "denied": "bad token"}],
        "clients": [
            {"device": "a".repeat(64), "since": 1700000000, "ended": null, "authorized": true, "requests": 3,
             "paths": [{"selected": true, "kind": "relay", "addr": "https://relay.example/", "rtt_ms": 40}]},
            {"device": "b".repeat(64), "since": 1700000000, "ended": 1700000050, "authorized": false, "requests": 0, "paths": []}
        ]
    })));
    for needle in [
        "REFUSED by the relay (bad token)",
        "relay https://relay.example/ 40 ms *",
        "REFUSED (key not authorized)",
        "Relay:     https://relay.example/",
        "Public:    1.2.3.4:7653",
        "offline",
        "connected (relay)",
        "hosts",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }
    // Synchronization: unreachable, failure, nothing to send, upload.
    let text = out(&from_json(json!({
        "type": "sync", "peers_reached": 1, "unreachable": ["Dave"], "rosters_applied": 0, "heads_fetched": 2,
        "replications": [
            {"host": "h1", "space": "s1", "heads_sent": 0, "chunks_sent": 0, "bytes_sent": 0, "skipped": false, "error": "quota"},
            {"host": "h2", "space": "s2", "heads_sent": 0, "chunks_sent": 0, "bytes_sent": 0, "skipped": true, "error": null},
            {"host": "h3", "space": "s3", "heads_sent": 1, "chunks_sent": 4, "bytes_sent": 4096, "skipped": false, "error": null}
        ]
    })));
    for needle in ["unreachable: Dave", "FAILED (quota)", "h3"] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }
    // Retention and limits with time windows.
    let text = out(&from_json(json!({
        "type": "retention",
        "policy": {"keep_versions": 5, "keep_days": 30, "cache_max_bytes": 1073741824},
        "spaces": [{"space": "docs", "versions": 8, "retained": 5}]
    })));
    assert!(
        text.contains("the last 5, or those newer than 30 days") && text.contains("1.0 GiB")
            || text.contains("GiB"),
        "{text}"
    );
    for (policy, needle) in [
        (json!({"keep_versions": 5}), "the last 5"),
        (json!({"keep_days": 7}), "those newer than 7 days"),
    ] {
        let t = out(&from_json(
            json!({"type": "retention", "policy": policy, "spaces": []}),
        ));
        assert!(t.contains(needle), "{t}");
    }
    let text = out(&from_json(json!({
        "type": "limits",
        "policy": {"default": {"up": {"mode": "limited", "bytes_per_sec": 102400}, "down": {"mode": "unlimited"}},
                   "rules": [{"name": "night", "days": 127, "from": 1380, "to": 360,
                              "limits": {"up": {"mode": "paused"}, "down": {"mode": "paused"}}}],
                   "disk": null},
        "effective": {"up": {"mode": "paused"}, "down": {"mode": "paused"}},
        "active_rule": "night", "sent_bytes": 10, "received_bytes": 20,
        "disk": {"mode": "limited", "bytes_per_sec": 20971520}
    })));
    for needle in [
        "window \"night\"",
        "Default:",
        "Window 1:",
        "23:00–06:00",
        "Disk:",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }
    // Hosting.
    let text = out(&from_json(json!({
        "type": "hosting", "quota": 50u64 << 30,
        "owners": [{"member": "ab".repeat(32), "used": 1234567}]
    })));
    assert!(
        text.contains("abababab") || text.contains("Quota"),
        "{text}"
    );
}

#[test]
fn usage_quotas_accounts_and_sharing_are_readable() {
    let id = "ab".repeat(32);
    let text = out(&from_json(json!({
        "type": "usage",
        "disk": {"total": 1u64 << 40, "free": 1u64 << 39},
        "spaces": 2,
        "storage": {"used": 3u64 << 30, "quota": 4u64 << 30, "chunks": 10, "dead_bytes": 2048, "refused": 2},
        "hosting": {
            "used": 1u64 << 30, "member_default": 50u64 << 30, "total_cap": 2u64 << 30,
            "pool_used": 3u64 << 30, "pool_cap": 8u64 << 30, "min_free": 1u64 << 36, "refused": 1,
            "owners": [{"member": id, "used": 1u64 << 20, "quota": 5u64 << 30}]
        },
        "sent_bytes": 10, "received_bytes": 20
    })));
    for needle in [
        "Disk:",
        "512.0 GiB free of 1.0 TiB",
        "(limit 4.0 GiB, 75%)",
        "reclaimable by `amana pack`",
        "2 write(s) refused",
        "Pool:",
        "at least 64.0 GiB is left free",
        "1 upload(s) refused",
        "abababababababab",
        "Transferred:",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }
    let text = out(&from_json(json!({
        "type": "quota", "storage": 100, "hosting_total": 200, "hosting_members": {id.clone(): 300}
    })));
    for needle in [
        "Own storage:",
        "no limit",
        "default",
        "Free space kept:",
        "abababababababab",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }

    let text = out(&from_json(json!({
        "type": "enrollment", "name": "alice", "token": "amana-enroll:x:amana-peer:y",
        "expires": 86400, "community": "Family"
    })));
    for needle in [
        "Account \"alice\" reserved",
        "\"Family\"",
        "amana-enroll:x",
        "amana remote enroll",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }

    let sample = |at: u64, free: u64| {
        json!({"at": at, "disk_total": 100, "disk_free": free, "pool_used": 5,
               "accounts": [{"name": "alice", "stored": 1u64 << 20, "hosted": 0}]})
    };
    let text = out(&from_json(json!({
        "type": "accounts",
        "community": "Family",
        "pool": {"used": 5, "cap": 10, "min_free": 1u64 << 30, "disk": {"total": 100, "free": 50}},
        "accounts": [
            {"name": "admin", "admin": true, "state": "open", "member_id": id, "spaces": 1, "stored": 1024,
             "storage_quota": null, "hosted": 0, "hosting_cap": null, "clients": 1, "managed": [], "refused": 0},
            {"name": "alice", "admin": false, "state": "locked", "member_id": id, "spaces": null, "stored": 2048,
             "storage_quota": 4096, "hosted": 10, "hosting_cap": 20, "clients": 1, "managed": ["photos"], "refused": 3},
            {"name": "bob", "admin": false, "state": "pending", "member_id": null, "spaces": null, "stored": 0,
             "storage_quota": null, "hosted": 0, "hosting_cap": null, "clients": 0, "managed": [], "refused": 0}
        ],
        "events": [{"at": 1, "account": "alice", "text": "enrolled"}],
        "history": [sample(86_400, 60), sample(172_800, 50)]
    })));
    for needle in [
        "Accounts of the community \"Family\"",
        "locked",
        "pending",
        "(limit 4.0 KiB, 50%)",
        "3 request(s) refused",
        "under administrator management: photos",
        "Pool:",
        "Trend",
        "Recent events:",
        "enrolled",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }

    let text = out(&from_json(json!({
        "type": "shared", "shared": ["bob"], "skipped": ["carol"],
        "manual": [{"member_id": id, "token": "amana-grant:zzz"}]
    })));
    for needle in [
        "Shared with: bob",
        "Left out (locked",
        "carol",
        "amana-grant:zzz",
    ] {
        assert!(text.contains(needle), "\"{needle}\" missing from:\n{text}");
    }
    assert!(out(&from_json(
        json!({"type": "shared", "shared": [], "skipped": [], "manual": []})
    ))
    .contains("Nothing to deliver"));
    let text = out(&from_json(json!({
        "type": "account_readers",
        "readers": [
            {"member_id": id, "fingerprint": "AAAA", "account": "bob"},
            {"member_id": id, "fingerprint": "BBBB", "account": null}
        ]
    })));
    assert!(
        text.contains("account bob") && text.contains("not an account of this daemon"),
        "{text}"
    );
    assert!(out(&from_json(
        json!({"type": "account_readers", "readers": []})
    ))
    .contains("Nobody else"));
}

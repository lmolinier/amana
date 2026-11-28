//! Mise en forme des réponses pour un humain: les réponses viennent d'un vrai nœud (en
//! processus), les cas rares (échecs, avertissements) de JSON écrit à la main.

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
    serde_json::from_value(v).expect("réponse valide")
}

/// Tout ce que la commande écrit (sortie normale puis messages d'accompagnement).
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

    // Rien encore: les messages d'accueil guident.
    assert!(out(&reply(&a, Request::SpaceList)).contains("Aucun espace"));
    assert!(out(&reply(&a, Request::HostingInfo)).contains("n'hébergez encore rien"));
    let net = out(&reply(&a, Request::NetInfo));
    assert!(
        net.contains("Appareil:") && net.contains("amana-peer:"),
        "{net}"
    );
    assert!(net.contains("aucun") && net.contains("Pairs:"), "{net}");

    let text = out(&reply(&a, Request::SpaceCreate { name: s("docs") }));
    assert!(text.contains("« docs » créé"), "{text}");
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
    assert!(text.contains("bloc"), "{text}");
    let text = out(&reply(&a, Request::SpaceList));
    assert!(
        text.contains("docs") && text.contains("propriétaire"),
        "{text}"
    );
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
        "Fait."
    );

    // Communauté.
    let text = out(&reply(&a, Request::CommunityCreate { name: s("Famille") }));
    assert!(text.contains("« Famille » créée"), "{text}");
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
    // Le jeton va sur la sortie normale (pour un tube), la consigne et l'empreinte sur stderr.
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
        text.contains("(vous)") && text.contains("admin") || text.contains("fondateur"),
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
    assert!(text.contains("annuaire") || text.contains("mise"), "{text}");

    // Partage et réseau.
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
    assert!(text.contains("Pair ajouté"), "{text}");
    let text = out(&reply(&b, Request::NetInfo));
    assert!(text.contains("connecté (direct)"), "{text}");
    assert!(out(&reply(&b, Request::NetSync)).contains("pair(s) joint(s)"));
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

    // Entretien.
    assert!(out(&reply(&a, Request::Audit { sample: None })).contains("Aucun hébergeur"));
    let text = out(&reply(&a, Request::Verify { now: true }));
    assert!(
        text.contains("Dernière passe complète:") && text.contains("Budget disque:"),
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
    assert!(text.contains("simulation"), "{text}");
    assert!(out(&reply(&a, Request::Pack { stats_only: true })).contains("Stockage local:"));
    assert!(out(&reply(&a, Request::RetentionGet)).contains("toutes"));
    assert!(out(&reply(&a, Request::LimitsGet)).contains("Plages:"));
}

#[test]
fn rare_situations_are_spelled_out() {
    let id = "ab".repeat(32);
    // Vérification: avertissements.
    let text = out(&from_json(json!({
        "type": "maintenance",
        "scrub": {
            "in_progress": true, "cycle_started": 1, "last_completed": null,
            "checked": 3, "bytes": 3000, "corrupt": 1, "repaired": 0,
            "hosted_dropped": 0, "missing_reachable": 1,
            "unrepaired": [id], "presence_error": "espace abcd1234: introuvable"
        },
        "disk_rate": {"mode": "paused"}, "disk_bytes": 5,
        "last_gc": {"dry_run": true, "at": 1, "referenced": 4, "local_orphans": 2,
                    "local_bytes": 2048, "skipped_recent": 1, "hosts": []}
    })));
    for needle in [
        "en cours",
        "jamais",
        "en pause",
        "⚠ Parcours",
        "⚠ 1 chunk(s) perdu(s)",
        "abababab",
        "Dernier nettoyage: 2 orphelin(s)",
        "simulation",
    ] {
        assert!(text.contains(needle), "« {needle} » absent de:\n{text}");
    }
    // Nettoyage chez les hébergeurs, cache évincé.
    let text = out(&from_json(json!({
        "type": "gc",
        "dry_run": false, "at": 1, "referenced": 10, "local_orphans": 0, "local_bytes": 0,
        "skipped_recent": 3, "cache_bytes": 5_000_000, "cache_evicted": 2, "cache_evicted_bytes": 2_000_000,
        "hosts": [
            {"host": "aaaa", "listed": 10, "orphans": 2, "dropped": 2, "error": null},
            {"host": "bbbb", "listed": 0, "orphans": 0, "dropped": 0, "error": "délai dépassé"}
        ]
    })));
    for needle in [
        "Cache de lecture:",
        "2 chunk(s) évincé(s)",
        "trop récent(s)",
        "Hébergeur aaaa: 10 chunk(s) listé(s)",
        "Hébergeur bbbb: ÉCHEC (délai dépassé)",
    ] {
        assert!(text.contains(needle), "« {needle} » absent de:\n{text}");
    }
    // Audit: sain, réparé, défaillant, injoignable, rétrogradé, sous-répliqué.
    let host = |name: &str, ok: u64, missing: u64, repaired: u64, error: Option<&str>| {
        json!({"host": name, "space": "12345678", "challenged": ok + missing, "ok": ok, "missing": missing,
               "corrupt": 0, "repaired": repaired, "unverifiable": 0, "error": error})
    };
    let text = out(&from_json(json!({
        "type": "audit",
        "hosts": [host("sain", 5, 0, 0, None), host("repare", 3, 2, 2, None),
                  host("defaillant", 3, 2, 0, None), host("coupe", 0, 0, 0, Some("connexion perdue"))],
        "spaces": [{"space": "12345678", "copies": 1, "wanted": 2}],
        "demoted": ["defaillant"]
    })));
    for needle in [
        "sain",
        "réparé (2 chunk(s) renvoyé(s))",
        "DÉFAILLANT",
        "INJOIGNABLE OU ÉCHEC (connexion perdue)",
        "sous-répliqué",
        "rétrogradé",
    ] {
        assert!(text.contains(needle), "« {needle} » absent de:\n{text}");
    }
    // Regroupement avec chunks altérés.
    let text = out(&from_json(json!({
        "type": "pack", "stats_only": false,
        "done": {"chunks_packed": 10, "packs_written": 1, "bytes_packed": 1000, "skipped_corrupt": 2,
                 "packs_compacted": 1, "reclaimed_bytes": 500},
        "local": {"loose_chunks": 1, "loose_bytes": 1, "packed_chunks": 10, "packed_bytes": 1000, "pack_files": 1, "dead_bytes": 0},
        "hosted": {"loose_chunks": 0, "loose_bytes": 0, "packed_chunks": 0, "packed_bytes": 0, "pack_files": 0, "dead_bytes": 0}
    })));
    assert!(
        text.contains("10 chunk(s) regroupé(s)") && text.contains("2 chunk(s) altéré(s)"),
        "{text}"
    );
    // Réseau: relais, adresse publique, pair hors ligne, pair connecté par le relais.
    let text = out(&from_json(json!({
        "type": "net", "device": "d".repeat(64), "ticket": "amana-peer:xyz",
        "addresses": ["1.2.3.4:7653"], "relay": "https://relay.example/", "public_addresses": ["1.2.3.4:7653"],
        "peers": [
            {"device": "e".repeat(64), "member": null, "label": "Bob", "connected": false, "can_host": false, "path": null},
            {"device": "f".repeat(64), "member": "m", "label": "Carole", "connected": true, "can_host": true, "path": "relais"}
        ]
    })));
    for needle in [
        "Relais:    https://relay.example/",
        "Publique:  1.2.3.4:7653",
        "hors ligne",
        "connecté (relais)",
        "héberge",
    ] {
        assert!(text.contains(needle), "« {needle} » absent de:\n{text}");
    }
    // Synchronisation: injoignable, échec, rien à envoyer, envoi.
    let text = out(&from_json(json!({
        "type": "sync", "peers_reached": 1, "unreachable": ["Dave"], "rosters_applied": 0, "heads_fetched": 2,
        "replications": [
            {"host": "h1", "space": "s1", "heads_sent": 0, "chunks_sent": 0, "bytes_sent": 0, "skipped": false, "error": "quota"},
            {"host": "h2", "space": "s2", "heads_sent": 0, "chunks_sent": 0, "bytes_sent": 0, "skipped": true, "error": null},
            {"host": "h3", "space": "s3", "heads_sent": 1, "chunks_sent": 4, "bytes_sent": 4096, "skipped": false, "error": null}
        ]
    })));
    for needle in ["injoignable: Dave", "ÉCHEC (quota)", "h3"] {
        assert!(text.contains(needle), "« {needle} » absent de:\n{text}");
    }
    // Rétention et limites avec plages.
    let text = out(&from_json(json!({
        "type": "retention",
        "policy": {"keep_versions": 5, "keep_days": 30, "cache_max_bytes": 1073741824},
        "spaces": [{"space": "docs", "versions": 8, "retained": 5}]
    })));
    assert!(
        text.contains("les 5 dernières, ou celles de moins de 30 jours")
            && text.contains("1.0 Gio")
            || text.contains("Gio"),
        "{text}"
    );
    for (policy, needle) in [
        (json!({"keep_versions": 5}), "les 5 dernières"),
        (json!({"keep_days": 7}), "celles de moins de 7 jours"),
    ] {
        let t = out(&from_json(
            json!({"type": "retention", "policy": policy, "spaces": []}),
        ));
        assert!(t.contains(needle), "{t}");
    }
    let text = out(&from_json(json!({
        "type": "limits",
        "policy": {"default": {"up": {"mode": "limited", "bytes_per_sec": 102400}, "down": {"mode": "unlimited"}},
                   "rules": [{"name": "nuit", "days": 127, "from": 1380, "to": 360,
                              "limits": {"up": {"mode": "paused"}, "down": {"mode": "paused"}}}],
                   "disk": null},
        "effective": {"up": {"mode": "paused"}, "down": {"mode": "paused"}},
        "active_rule": "nuit", "sent_bytes": 10, "received_bytes": 20,
        "disk": {"mode": "limited", "bytes_per_sec": 20971520}
    })));
    for needle in [
        "plage « nuit »",
        "Par défaut:",
        "Plage 1:",
        "23:00–06:00",
        "Disque:",
    ] {
        assert!(text.contains(needle), "« {needle} » absent de:\n{text}");
    }
    // Hébergement.
    let text = out(&from_json(json!({
        "type": "hosting", "quota": 50u64 << 30,
        "owners": [{"member": "ab".repeat(32), "used": 1234567}]
    })));
    assert!(
        text.contains("abababab") || text.contains("Quota"),
        "{text}"
    );
}

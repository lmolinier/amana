//! The dependency rule of the architecture (README, "Layout"), checked on the real graph of the
//! workspace: a violation is a failing test, not a remark in a review.
//!
//! Only normal dependencies count: a crate may use an adapter in its own tests.

use std::{
    collections::{BTreeMap, BTreeSet},
    process::Command,
};

/// `crate -> crates it depends on` (workspace members only, normal dependencies only).
fn graph() -> BTreeMap<String, BTreeSet<String>> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata");
    assert!(out.status.success(), "cargo metadata failed");
    let metadata: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let members: BTreeSet<&str> = packages
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    packages
        .iter()
        .map(|p| {
            let deps = p["dependencies"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d["kind"].is_null())
                .filter_map(|d| d["name"].as_str())
                .filter(|n| members.contains(n))
                .map(str::to_string)
                .collect();
            (p["name"].as_str().unwrap().to_string(), deps)
        })
        .collect()
}

/// Everything a crate depends on, directly or not.
fn reach(graph: &BTreeMap<String, BTreeSet<String>>, from: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![from.to_string()];
    while let Some(name) = todo.pop() {
        for dep in graph.get(&name).into_iter().flatten() {
            if seen.insert(dep.clone()) {
                todo.push(dep.clone());
            }
        }
    }
    seen
}

/// Domain: pure logic, no adapter, no transport, no application layer.
const DOMAIN: &[&str] = &[
    "amana-shared-kernel",
    "amana-crypto",
    "amana-identity",
    "amana-community",
    "amana-storage",
    "amana-library",
    "amana-rendezvous-proto",
];
/// What the domain must never reach.
const OUTSIDE_THE_DOMAIN: &[&str] = &[
    "amana-store-fs",
    "amana-net",
    "amana-node",
    "amana-rendezvous",
    "amana-rendezvous-client",
    "amana-client",
    "amana-remote",
    "amana-web",
    "amana-photos",
    "amana-plugins",
    "amana-bootstrap",
    "amana",
];

#[test]
fn the_domain_depends_on_no_adapter() {
    let graph = graph();
    for domain in DOMAIN {
        let reached = reach(&graph, domain);
        for forbidden in OUTSIDE_THE_DOMAIN {
            assert!(
                !reached.contains(*forbidden),
                "`{domain}` (domain) depends on `{forbidden}`"
            );
        }
    }
}

#[test]
fn the_storage_port_has_no_io() {
    let graph = graph();
    let allowed: BTreeSet<String> = ["amana-crypto", "amana-shared-kernel"]
        .map(String::from)
        .into();
    assert_eq!(graph["amana-storage"], allowed);
}

#[test]
fn only_the_node_wires_the_disk_adapter() {
    let graph = graph();
    let users: BTreeSet<&str> = graph
        .iter()
        .filter(|(_, deps)| deps.contains("amana-store-fs"))
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(users, BTreeSet::from(["amana-node"]), "users of store-fs");
}

#[test]
fn the_layers_below_the_node_do_not_know_it() {
    let graph = graph();
    for lower in [
        "amana-net",
        "amana-store-fs",
        "amana-remote",
        "amana-client",
        "amana-rendezvous",
        "amana-rendezvous-client",
        "amana-bootstrap",
    ] {
        let reached = reach(&graph, lower);
        for upper in [
            "amana-node",
            "amana-web",
            "amana-photos",
            "amana-plugins",
            "amana",
        ] {
            assert!(
                !reached.contains(upper),
                "`{lower}` depends on `{upper}`, which sits above it"
            );
        }
    }
}

#[test]
fn the_node_does_not_know_the_programs_built_on_it() {
    let reached = reach(&graph(), "amana-node");
    for upper in ["amana-web", "amana-photos", "amana-plugins", "amana"] {
        assert!(
            !reached.contains(upper),
            "`amana-node` depends on `{upper}`"
        );
    }
}

/// The rendezvous service embedded in the node is its policy core: the HTTP server and the SQLite
/// storage (the `server` feature) belong to the standalone service only.
#[test]
fn the_node_embeds_the_rendezvous_core_without_its_server() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let metadata: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let node = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "amana-node")
        .unwrap();
    let dep = node["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "amana-rendezvous" && d["kind"].is_null())
        .expect("the node embeds the rendezvous core");
    assert_eq!(dep["uses_default_features"], false);
    assert!(dep["features"].as_array().unwrap().is_empty());
}

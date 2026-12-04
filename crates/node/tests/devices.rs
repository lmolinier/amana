//! Authorizing, pairing and revoking the devices (phone, laptop) that drive a node remotely.

mod support;

use amana_node::{KdfParams, Node, NodeError};
use support::*;
use tokio::runtime::Runtime;

const KEY_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const KEY_B: &str = "aaaaaaaabbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn devices_are_authorized_listed_replaced_and_revoked_by_their_prefix() {
    let rt = Runtime::new().unwrap();
    let alice = Member::new(&rt);
    let node = &alice.node;
    assert!(node.remote_clients().is_empty());

    // Never the node's own key, never a malformed one, never an unnamed device.
    let own = node.net_info().unwrap().device;
    assert!(matches!(
        node.remote_authorize(&own, "me"),
        Err(NodeError::Invalid(_))
    ));
    assert!(node.remote_authorize("zz", "phone").is_err());
    assert!(node.remote_authorize(KEY_A, "").is_err());

    node.remote_authorize(KEY_A, "phone").unwrap();
    // The same key again is renamed, not duplicated.
    node.remote_authorize(KEY_A, "phone 2").unwrap();
    node.remote_authorize(KEY_B, "tablet").unwrap();
    let clients = node.remote_clients();
    assert_eq!(clients.len(), 2);
    assert!(clients.iter().any(|c| c.label == "phone 2"));

    // Revoking: the prefix must be long enough, unambiguous and known.
    assert!(node.remote_revoke("aaaa").is_err(), "too short");
    assert!(node.remote_revoke("not-hex!").is_err());
    assert!(node.remote_revoke("cccccccc").is_err(), "unknown");
    assert!(
        node.remote_revoke("aaaaaaaa").is_err(),
        "both keys start with it"
    );
    node.remote_revoke("aaaaaaaab").unwrap();
    assert_eq!(node.remote_clients().len(), 1);
    node.remote_revoke(&KEY_A[..12]).unwrap();
    assert!(node.remote_clients().is_empty());
}

#[test]
fn a_pairing_code_needs_the_network_and_is_limited_in_number() {
    // Without a network there is no address to put in the token.
    let dir = tempfile::tempdir().unwrap();
    let (offline, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    assert!(matches!(
        offline.pair_create("admin", None),
        Err(NodeError::Invalid(_))
    ));

    let rt = Runtime::new().unwrap();
    let alice = Member::new(&rt);
    let first = alice.node.pair_create("admin", Some(60)).unwrap();
    assert!(first.token.starts_with("amana-pair:"));
    // The lifetime is bounded on both sides.
    assert!(alice.node.pair_create("admin", Some(1)).is_err());
    assert!(alice.node.pair_create("admin", Some(24 * 3600)).is_err());
    // Only a handful of codes wait at once for an account.
    let mut refused = false;
    for _ in 0..10 {
        refused |= alice.node.pair_create("admin", None).is_err();
    }
    assert!(refused, "the number of waiting codes is capped");
}

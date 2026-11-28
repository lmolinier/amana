//! Des nœuds complets reliés uniquement par un relais (aucun chemin direct possible).

use std::{net::SocketAddr, sync::Arc, time::Duration};

use amana_node::{KdfParams, NetOptions, Node, RelaySettings};
use tempfile::TempDir;
use tokio::runtime::Runtime;

const PASS: &str = "correct horse battery";

struct Member {
    node: Arc<Node>,
    _dir: TempDir,
}

impl Member {
    fn new(rt: &Runtime, v6: bool, relay: Option<RelaySettings>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        let node = Arc::new(node);
        let listen: SocketAddr = if v6 { "[::1]:0" } else { "127.0.0.1:0" }.parse().unwrap();
        node.start_network(
            rt.handle().clone(),
            NetOptions {
                listen: vec![listen],
                auto_sync: false,
                relay,
                portmap: false,
                ..NetOptions::default()
            },
        )
        .unwrap();
        Self { node, _dir: dir }
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        self.node.stop_network();
    }
}

#[test]
fn nodes_without_direct_path_sync_through_the_relay() {
    let rt = Runtime::new().unwrap();
    let mut server_config = iroh_relay::server::ServerConfig::default();
    let mut relay_cfg = iroh_relay::server::testing::relay_config();
    relay_cfg.tls = None;
    server_config.relay = Some(relay_cfg);
    let relay = rt
        .block_on(iroh_relay::server::Server::spawn(server_config))
        .unwrap();
    let url = format!("http://{}", relay.http_addr().unwrap());

    let alice = Member::new(&rt, false, Some(RelaySettings::new(&url)));
    let bob = Member::new(&rt, true, Some(RelaySettings::new(&url)));
    assert_eq!(
        alice.node.net_info().unwrap().relay.as_deref(),
        Some(format!("{url}/").as_str())
    );

    alice.node.found_community("Famille").unwrap();
    let invite = alice.node.community_invite("Famille", 3600).unwrap();
    let started = bob.node.community_join(&invite.token).unwrap();
    let fingerprint = bob.node.identity_info().unwrap().fingerprint;
    let welcome = alice
        .node
        .community_admit("Famille", &started.token, &fingerprint)
        .unwrap();
    bob.node.community_accept(&welcome.token).unwrap();

    alice.node.create_space("docs").unwrap();
    let file: Vec<u8> = (0..1_500_000u32)
        .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
        .collect();
    alice
        .node
        .add_file("docs", "gros.bin", file.as_slice())
        .unwrap();
    let grant = alice
        .node
        .share_space(
            "docs",
            &bob.node.identity_info().unwrap().member_token,
            false,
        )
        .unwrap();
    bob.node.accept_grant(&grant.token, Some("docs")).unwrap();

    // Bob ajoute Alice par son billet: adresse IPv4 inatteignable depuis IPv6, relais seul.
    let peer = bob
        .node
        .peer_add(&alice.node.net_info().unwrap().ticket)
        .unwrap();
    assert_eq!(peer.path.as_deref(), Some("relais"));

    bob.node.pull_space("docs").unwrap();
    let mut out = Vec::new();
    bob.node.read_file("docs", "gros.bin", &mut out).unwrap();
    assert_eq!(out, file);
    let info = bob.node.net_info().unwrap();
    assert_eq!(info.peers[0].path.as_deref(), Some("relais"));

    drop((alice, bob));
    rt.block_on(relay.shutdown()).unwrap();
    std::thread::sleep(Duration::from_millis(10));
}

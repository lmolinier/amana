//! A node learns its own public address from a directory node: no relay involved.

mod common;

use std::sync::Arc;

use amana_identity::DeviceId;
use amana_net::DirectoryHandler;
use common::FakeNode;

struct Silent;
impl DirectoryHandler for Silent {
    fn handle(&self, _peer: &DeviceId, _ip: Option<std::net::IpAddr>, _request: &[u8]) -> Vec<u8> {
        b"unused".to_vec()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_directory_node_tells_a_node_the_address_it_is_seen_from() {
    let (server, client) = (FakeNode::new(), FakeNode::new());
    let directory = server.start_directory(Arc::new(Silent)).await;
    let me = client.start().await;

    let seen = me.observe_address(directory.addr()).await.unwrap();
    // On the loopback the node is seen from its own listening address.
    let mine = me.addr().ip_addrs().copied().collect::<Vec<_>>();
    assert!(
        mine.contains(&seen),
        "seen as {seen}, own addresses {mine:?}"
    );

    // A node that does not serve the directory cannot answer.
    assert!(client
        .start()
        .await
        .observe_address(server.start().await.addr())
        .await
        .is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_routable_addresses_become_public_addresses() {
    let node = FakeNode::new();
    let net = node.start().await;
    net.set_observed_addrs(vec![
        "127.0.0.1:1".parse().unwrap(),
        "192.168.1.5:7653".parse().unwrap(),
        "100.64.0.9:7653".parse().unwrap(),
        "82.66.45.198:7653".parse().unwrap(),
        "82.66.45.198:7653".parse().unwrap(),
    ]);
    assert_eq!(net.public_addrs(), ["82.66.45.198:7653".parse().unwrap()]);
}

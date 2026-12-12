//! Files uploaded together over the wire make one version, or none.

use std::io::Cursor;
use std::sync::Arc;

use amana_client::{Client, ClientKey, ClientOptions};
use amana_node::{KdfParams, NetOptions, Node};

fn local_network() -> NetOptions {
    NetOptions {
        listen: vec!["127.0.0.1:0".parse().unwrap()],
        auto_sync: false,
        portmap: false,
        ..NetOptions::default()
    }
}

#[test]
fn a_batch_is_one_version_and_a_short_file_publishes_none() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        &dir.path().join("node"),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    let node = Arc::new(node);
    let rt = tokio::runtime::Runtime::new().unwrap();
    node.start_network(rt.handle().clone(), local_network())
        .unwrap();
    node.create_space("photos").unwrap();

    let keys = tempfile::tempdir().unwrap();
    let key = ClientKey::load_or_create(&keys.path().join("key")).unwrap();
    let ticket = node.net_info().unwrap().ticket;
    node.remote_authorize(&key.device_id().to_string(), "test")
        .unwrap();
    let client = Client::new(&ticket, &key, ClientOptions::default()).unwrap();

    let part =
        |path: &str, bytes: Vec<u8>, size: u64| -> (String, u64, Box<dyn std::io::Read + Send>) {
            (path.to_string(), size, Box::new(Cursor::new(bytes)))
        };

    let sent = client
        .put_many(
            "photos",
            vec![
                part("Camera/a.jpg", vec![1; 4000], 4000),
                part("Camera/b.jpg", vec![2; 10], 10),
                part("Screenshots/c.png", vec![3; 300], 300),
            ],
        )
        .unwrap();
    assert_eq!(
        sent.iter().map(|f| f.size).collect::<Vec<_>>(),
        [4000, 10, 300]
    );
    assert_eq!(client.history("photos").unwrap().len(), 1, "one version");
    let mut out = Vec::new();
    client.get("photos", "Camera/b.jpg", &mut out).unwrap();
    assert_eq!(out, [2u8; 10]);

    // A file shorter than when it was listed: the call fails and nothing is published.
    let failed = client.put_many(
        "photos",
        vec![
            part("d.jpg", vec![4; 50], 50),
            part("e.jpg", vec![5; 20], 40),
        ],
    );
    assert!(failed.is_err());
    assert_eq!(
        client.history("photos").unwrap().len(),
        1,
        "still one version"
    );
    assert!(client.get("photos", "d.jpg", &mut Vec::new()).is_err());

    node.stop_network();
}

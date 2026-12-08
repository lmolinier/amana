//! The pictures of a space are listed a page at a time, without the node's own thumbnails.

use std::io::Cursor;
use std::sync::Arc;

use amana_client::{Client, ClientKey, ClientOptions};
use amana_node::{KdfParams, NetOptions, Node};

const PASS: &str = "correct horse battery";

fn local_network() -> NetOptions {
    NetOptions {
        listen: vec!["127.0.0.1:0".parse().unwrap()],
        auto_sync: false,
        portmap: false,
        ..NetOptions::default()
    }
}

#[test]
fn pictures_come_in_pages_and_leave_the_nodes_own_files_out() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(&dir.path().join("node"), PASS, KdfParams::INSECURE_FAST).unwrap();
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

    let put = |path: &str| {
        client
            .put("photos", path, Cursor::new(b"x".to_vec()))
            .unwrap();
    };
    for i in 0..7 {
        put(&format!("Camera/2026/05/IMG_{i}.jpg"));
    }
    put("Camera/2026/05/clip.mp4");
    put("notes.txt");
    put(".thumbnails/ab/abcdef.jpg");
    put(".albums/one.json");
    put("Screenshots/2026/06/shot.PNG");

    let all = client.pictures_in_pages("photos", 3).unwrap();
    let paths: Vec<&str> = all.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths.len(), 8, "{paths:?}");
    assert!(paths.windows(2).all(|w| w[0] < w[1]), "sorted: {paths:?}");
    assert!(paths.iter().all(|p| !p.starts_with('.')), "{paths:?}");
    assert!(paths.contains(&"Screenshots/2026/06/shot.PNG"));
    assert!(!paths
        .iter()
        .any(|p| p.ends_with(".mp4") || p.ends_with(".txt")));
    // One page or many: the same list.
    assert_eq!(client.pictures("photos").unwrap(), all);

    node.stop_network();
}

#[test]
fn thumbnails_come_together_at_the_size_asked_and_the_missing_are_told() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(&dir.path().join("node"), PASS, KdfParams::INSECURE_FAST).unwrap();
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

    let jpeg = {
        let image = image::RgbImage::from_fn(512, 384, |x, y| image::Rgb([x as u8, y as u8, 9]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg)
            .unwrap();
        out
    };
    client
        .put(
            "photos",
            ".thumbnails/ab/abcd01.jpg",
            Cursor::new(jpeg.clone()),
        )
        .unwrap();
    // One from before the folders.
    client
        .put(
            "photos",
            ".thumbnails/ef0123.jpg",
            Cursor::new(jpeg.clone()),
        )
        .unwrap();

    let ask = |size| {
        client
            .thumbnails(
                "photos",
                &["abcd01".into(), "ef0123".into(), "nothing9".into()],
                size,
            )
            .unwrap()
    };
    let (found, missing) = ask(0);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].1, jpeg, "as stored");
    assert_eq!(missing, vec!["nothing9".to_string()]);

    let (found, _) = ask(128);
    let small = image::load_from_memory(&found[0].1).unwrap();
    assert_eq!((small.width(), small.height()), (128, 96));
    assert!(found[0].1.len() < jpeg.len());
    // Asked again: the same, from what the node kept.
    assert_eq!(ask(128).0, found);

    node.stop_network();
}

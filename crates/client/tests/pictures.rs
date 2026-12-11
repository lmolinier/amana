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
    assert_eq!(paths.len(), 9, "{paths:?}");
    assert!(paths.windows(2).all(|w| w[0] < w[1]), "sorted: {paths:?}");
    assert!(paths.iter().all(|p| !p.starts_with('.')), "{paths:?}");
    assert!(paths.contains(&"Screenshots/2026/06/shot.PNG"));
    // Videos are listed with the pictures (they have thumbnails); other files are not.
    assert!(paths.contains(&"Camera/2026/05/clip.mp4"));
    assert!(!paths.iter().any(|p| p.ends_with(".txt")));
    // One page or many: the same list.
    assert_eq!(client.pictures("photos").unwrap(), all);

    // The newest few, picked by the node: the same pictures, newest first, not more than asked.
    let recent = client.pictures_recent("photos", 3).unwrap();
    assert_eq!(recent.len(), 3);
    assert!(recent.windows(2).all(|w| w[0].modified >= w[1].modified));
    assert!(recent.iter().all(|r| paths.contains(&r.path.as_str())));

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

#[test]
fn index_records_come_in_pages_and_only_the_ones_that_say_something() {
    use amana_node::index_store::{New, Record, Store};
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

    assert!(client.index_records("photos", "places").unwrap().is_empty());
    let new = |month: &str, stem: &str, body: &[u8]| New {
        month: month.into(),
        record: Record {
            stem: stem.into(),
            version: 1,
            body: body.to_vec(),
        },
    };
    let items: Vec<New> = (0..2500)
        .map(|i| new("2026-05", &format!("h{i:05}"), format!("p{i}").as_bytes()))
        .chain([new("2026-06", "empty", b"")])
        .collect();
    Store::new(&node, "photos", "places").put(items).unwrap();

    let all = client.index_records("photos", "places").unwrap();
    assert_eq!(all.len(), 2500, "the empty one is not sent");
    assert_eq!(all[0], ("h00000".to_string(), b"p0".to_vec()));
    // A kind is a folder name, nothing more.
    assert!(client.index_records("photos", "../x").is_err());
    node.stop_network();
}

#[test]
fn a_search_finds_pictures_by_path_date_camera_and_place() {
    use amana_node::index_store::{New, Record, Store};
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
    for (path, body) in [
        ("Vacances/Tunisie/IMG_1.jpg", "one"),
        ("Famille/IMG_2.jpg", "two"),
        ("Divers/IMG_3.jpg", "three"),
    ] {
        client
            .put("photos", path, Cursor::new(body.as_bytes().to_vec()))
            .unwrap();
    }
    let hash_of = |path: &str| {
        client
            .pictures("photos")
            .unwrap()
            .into_iter()
            .find(|e| e.path == path)
            .unwrap()
            .content_hash
    };
    let stem = |h: String| {
        h.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
    };
    let record = |month: &str, path: &str, body: &str| New {
        month: month.into(),
        record: Record {
            stem: stem(hash_of(path)),
            version: 1,
            body: body.as_bytes().to_vec(),
        },
    };
    Store::new(&node, "photos", "facts")
        .put(vec![record(
            "2024-08",
            "Famille/IMG_2.jpg",
            r#"{"t":"2024-08-12T10:00:00","c":"Apple iPhone 13"}"#,
        )])
        .unwrap();
    Store::new(&node, "photos", "geo")
        .put(vec![record(
            "2024-08",
            "Divers/IMG_3.jpg",
            r#"{"c":"Montrouge","k":"FR","m":"Paris"}"#,
        )])
        .unwrap();

    let find = |q: &str| -> Vec<String> {
        let mut found: Vec<String> = client
            .search("photos", q)
            .unwrap()
            .into_iter()
            .map(|h| {
                client
                    .pictures("photos")
                    .unwrap()
                    .into_iter()
                    .find(|e| e.content_hash == h)
                    .unwrap()
                    .path
            })
            .collect();
        found.sort();
        found
    };
    assert_eq!(find("tunisie"), ["Vacances/Tunisie/IMG_1.jpg"]);
    assert_eq!(find("août 2024"), ["Famille/IMG_2.jpg"]);
    assert_eq!(find("12 août iphone"), ["Famille/IMG_2.jpg"]);
    assert_eq!(find("paris"), ["Divers/IMG_3.jpg"]);
    assert_eq!(find("montrouge france"), ["Divers/IMG_3.jpg"]);
    assert_eq!(find("canon"), Vec::<String>::new());
    assert_eq!(find("   "), Vec::<String>::new());
    // Without a date in its facts, a picture has the date of its file: today.
    assert_eq!(find("img").len(), 3);
    node.stop_network();
}

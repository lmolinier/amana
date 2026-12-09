//! The thumbnail hook, on a real node.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use amana_node::sheets;
use amana_node::{KdfParams, Node};
use amana_photos::{read_thumbnail, Meta, Thumbnailer, THUMBNAIL_DIR};

fn png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x as u8).wrapping_add(seed), y as u8, seed])
    });
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

fn node() -> (Arc<Node>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        dir.path(),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    let node = Arc::new(node);
    node.start_hooks(vec![Thumbnailer::hook()]).unwrap();
    (node, dir)
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timeout: {what}");
}

/// The sheet files of a space, relative to the sheets folder (`2026/05.sheet`, `2026/05.idx`).
fn files(node: &Node, space: &str) -> Vec<String> {
    let mut out = Vec::new();
    for year in node
        .list_detailed(space, sheets::DIR)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.is_dir)
    {
        for inner in node
            .list_detailed(space, &format!("{}/{}", sheets::DIR, year.name))
            .unwrap_or_default()
        {
            out.push(format!("{}/{}", year.name, inner.name));
        }
    }
    out
}

fn stem(hash: &str) -> String {
    hash.chars().filter(char::is_ascii_alphanumeric).collect()
}

fn has(node: &Node, space: &str, hash: &str) -> bool {
    sheets::present(node, space).contains(&stem(hash))
}

#[test]
fn a_picture_gets_a_thumbnail_and_a_description_and_loses_them_when_it_goes() {
    let (node, _dir) = node();
    node.create_space("photos").unwrap();
    let big = png(1600, 800, 3);
    let summary = node
        .add_file("photos", "trip/beach.png", big.as_slice())
        .unwrap();
    node.add_file("photos", "notes.txt", &b"not a picture"[..])
        .unwrap();
    wait_for("thumbnail made", || {
        has(&node, "photos", &summary.content_hash)
    });

    // Small, and with the proportions of the picture.
    let thumb = read_thumbnail(&node, "photos", &summary.content_hash).unwrap();
    assert!(thumb.len() < 100_000);
    let decoded = image::load_from_memory(&thumb).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (256, 128));

    let photos = amana_photos::list_photos(&node, "photos").unwrap();
    let meta: &Meta = photos[0].meta.as_ref().unwrap();
    assert_eq!((meta.width, meta.height), (1600, 800));
    assert!(photos[0].thumbnail);

    // One sheet and its header for the whole month, nothing for what is not a picture, and the
    // sheets' own writes caused no loop.
    assert_eq!(files(&node, "photos").len(), 2);

    // Renaming keeps the thumbnail (same content).
    node.rename("photos", "trip/beach.png", "beach-2.png")
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(has(&node, "photos", &summary.content_hash));

    // Deleting the picture deletes its thumbnail, and the sheet that held only it.
    node.remove("photos", "beach-2.png").unwrap();
    wait_for("thumbnail removed", || files(&node, "photos").is_empty());
}

#[test]
fn pictures_added_before_the_hook_started_are_found_at_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        dir.path(),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    let node = Arc::new(node);
    node.create_space("old").unwrap();
    let summary = node
        .add_file("old", "a.png", png(64, 64, 9).as_slice())
        .unwrap();

    node.start_hooks(vec![Thumbnailer::hook()]).unwrap();
    wait_for("catch-up", || has(&node, "old", &summary.content_hash));
}

#[test]
fn a_rescan_makes_the_thumbnails_that_went_missing() {
    let (node, _dir) = node();
    node.create_space("photos").unwrap();
    let summary = node
        .add_file("photos", "a.png", png(300, 200, 5).as_slice())
        .unwrap();
    wait_for("first thumbnail", || {
        has(&node, "photos", &summary.content_hash)
    });

    // Lost by something else than the hook (a failure, a manual deletion): nothing tells it.
    for name in files(&node, "photos") {
        node.remove("photos", &format!("{}/{name}", sheets::DIR))
            .unwrap();
    }
    wait_for("removal seen", || files(&node, "photos").is_empty());
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        files(&node, "photos").is_empty(),
        "it is not remade by itself"
    );

    node.rescan().unwrap();
    wait_for("remade by the rescan", || {
        has(&node, "photos", &summary.content_hash)
    });
}

#[test]
fn a_rescan_needs_a_hook_to_run() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        dir.path(),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    assert!(node.rescan().is_err());
}

#[test]
fn pictures_added_in_several_folders_each_get_theirs_without_a_walk_of_the_space() {
    let (node, _dir) = node();
    node.create_space("album").unwrap();
    // Wait for the first (whole) look to be over, so that what follows is only added pictures.
    std::thread::sleep(Duration::from_millis(1500));
    let mut hashes = Vec::new();
    for i in 0..9u8 {
        let path = format!("Camera/2026/{:02}/p{i}.png", i % 3 + 1);
        let summary = node
            .add_file("album", &path, png(48 + u32::from(i), 48, i).as_slice())
            .unwrap();
        hashes.push(summary.content_hash);
    }
    wait_for("all the thumbnails", || {
        hashes.iter().all(|h| has(&node, "album", h))
    });
    // All made the same month (now): one sheet.
    assert_eq!(files(&node, "album").len(), 2);
}

#[test]
fn thumbnails_from_before_the_sheets_are_moved_into_them_and_the_folder_goes() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        dir.path(),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    let node = Arc::new(node);
    node.create_space("old").unwrap();
    let flat = node
        .add_file("old", "a.png", png(300, 200, 7).as_slice())
        .unwrap();
    let folder = node
        .add_file("old", "b.png", png(300, 200, 8).as_slice())
        .unwrap();
    // As the old versions kept them: a JPEG at 512 pixels and a description, a file each.
    let big = {
        let image = image::RgbImage::from_fn(512, 340, |x, y| image::Rgb([x as u8, y as u8, 1]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut out),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        out
    };
    let (a, b) = (stem(&flat.content_hash), stem(&folder.content_hash));
    let json = br#"{"width":300,"height":200,"taken":"2019-05-03T10:00:00"}"#;
    node.add_file("old", &format!("{THUMBNAIL_DIR}/{a}.jpg"), big.as_slice())
        .unwrap();
    node.add_file("old", &format!("{THUMBNAIL_DIR}/{a}.json"), &json[..])
        .unwrap();
    node.add_file(
        "old",
        &format!("{THUMBNAIL_DIR}/{}/{b}.jpg", &b[..2]),
        big.as_slice(),
    )
    .unwrap();

    node.start_hooks(vec![Thumbnailer::hook()]).unwrap();
    wait_for("moved", || {
        has(&node, "old", &flat.content_hash)
            && has(&node, "old", &folder.content_hash)
            && node.list_detailed("old", THUMBNAIL_DIR).is_err()
    });

    let thumb = read_thumbnail(&node, "old", &flat.content_hash).unwrap();
    assert_eq!(image::load_from_memory(&thumb).unwrap().width(), 256);
    // Filed under the month it was taken, with its description.
    assert!(files(&node, "old").contains(&"2019/05.sheet".to_string()));
    let photos = amana_photos::list_photos(&node, "old").unwrap();
    let first = photos.iter().find(|p| p.name == "a.png").unwrap();
    assert_eq!(
        first.meta.as_ref().unwrap().taken.as_deref(),
        Some("2019-05-03T10:00:00")
    );
}

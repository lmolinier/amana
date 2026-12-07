//! The thumbnail hook, on a real node.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use amana_node::{KdfParams, Node};
use amana_photos::{meta_path, thumbnail_path, Meta, Thumbnailer, THUMBNAIL_DIR};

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

/// The files of the thumbnail folder, relative to it (`ab/<hash>.jpg`): one folder deep.
fn names(node: &Node, space: &str) -> Vec<String> {
    let mut out = Vec::new();
    for entry in node.list_detailed(space, THUMBNAIL_DIR).unwrap_or_default() {
        if !entry.is_dir {
            out.push(entry.name);
            continue;
        }
        let dir = format!("{THUMBNAIL_DIR}/{}", entry.name);
        for inner in node.list_detailed(space, &dir).unwrap_or_default() {
            out.push(format!("{}/{}", entry.name, inner.name));
        }
    }
    out
}

/// A path from [`thumbnail_path`] or [`meta_path`], relative to the thumbnail folder.
fn relative(path: &str) -> String {
    path.strip_prefix(&format!("{THUMBNAIL_DIR}/"))
        .expect("inside the thumbnail folder")
        .to_string()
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

    let jpg = thumbnail_path(&summary.content_hash);
    let json = meta_path(&summary.content_hash);
    let present = |path: &str| names(&node, "photos").contains(&relative(path));
    wait_for("thumbnail written", || present(&jpg) && present(&json));

    // Small, and with the proportions of the picture.
    let mut thumb = Vec::new();
    node.read_file("photos", &jpg, &mut thumb).unwrap();
    assert!(thumb.len() < 100_000);
    let decoded = image::load_from_memory(&thumb).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (512, 256));

    let mut description = Vec::new();
    node.read_file("photos", &json, &mut description).unwrap();
    let meta: Meta = serde_json::from_slice(&description).unwrap();
    assert_eq!((meta.width, meta.height), (1600, 800));

    // Nothing for what is not a picture, and the thumbnails' own writes caused no loop.
    assert_eq!(names(&node, "photos").len(), 2);

    // Renaming keeps the thumbnail (same content).
    node.rename("photos", "trip/beach.png", "beach-2.png")
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(present(&jpg));

    // Deleting the picture deletes its thumbnail.
    node.remove("photos", "beach-2.png").unwrap();
    wait_for("thumbnail removed", || names(&node, "photos").is_empty());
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
    let jpg = thumbnail_path(&summary.content_hash);
    let name = relative(&jpg);
    wait_for("catch-up", || names(&node, "old").contains(&name));
}

#[test]
fn a_rescan_makes_the_thumbnails_that_went_missing() {
    let (node, _dir) = node();
    node.create_space("photos").unwrap();
    let summary = node
        .add_file("photos", "a.png", png(300, 200, 5).as_slice())
        .unwrap();
    let jpg = thumbnail_path(&summary.content_hash);
    let name = relative(&jpg);
    wait_for("first thumbnail", || names(&node, "photos").contains(&name));

    // Lost by something else than the hook (a failure, a manual deletion): nothing tells it.
    node.remove("photos", &jpg).unwrap();
    wait_for("removal seen", || !names(&node, "photos").contains(&name));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        !names(&node, "photos").contains(&name),
        "it is not remade by itself"
    );

    node.rescan().unwrap();
    wait_for("remade by the rescan", || {
        names(&node, "photos").contains(&name)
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
    let mut expected = Vec::new();
    for i in 0..9u8 {
        let path = format!("Camera/2026/{:02}/p{i}.png", i % 3 + 1);
        let summary = node
            .add_file("album", &path, png(48 + u32::from(i), 48, i).as_slice())
            .unwrap();
        for p in [
            thumbnail_path(&summary.content_hash),
            meta_path(&summary.content_hash),
        ] {
            expected.push(relative(&p));
        }
    }
    wait_for("all the thumbnails", || {
        let have = names(&node, "album");
        expected.iter().all(|n| have.contains(n))
    });
}

#[test]
fn thumbnails_from_before_the_folders_are_kept_and_read_where_they_are() {
    let (node, _dir) = node();
    node.create_space("old").unwrap();
    let summary = node
        .add_file("old", "a.png", png(300, 200, 7).as_slice())
        .unwrap();
    let new_jpg = thumbnail_path(&summary.content_hash);
    wait_for("made", || {
        names(&node, "old").contains(&relative(&new_jpg))
    });

    // Put them back where the old versions kept them: flat, in the thumbnail folder.
    let legacy_jpg = amana_photos::legacy_thumbnail_path(&summary.content_hash);
    let legacy_json = amana_photos::legacy_meta_path(&summary.content_hash);
    node.rename("old", &new_jpg, &legacy_jpg).unwrap();
    node.rename("old", &meta_path(&summary.content_hash), &legacy_json)
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    node.rescan().unwrap();
    std::thread::sleep(Duration::from_millis(2500));

    // Not made again, not moved, and still served.
    let have = names(&node, "old");
    assert!(have.contains(&relative(&legacy_jpg)), "{have:?}");
    assert!(!have.contains(&relative(&new_jpg)), "{have:?}");
    let photos = amana_photos::list_photos(&node, "old").unwrap();
    assert!(photos[0].thumbnail && photos[0].meta.is_some());
    assert!(amana_photos::read_thumbnail(&node, "old", &summary.content_hash).is_some());
}

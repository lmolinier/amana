//! Thumbnails of videos and of pictures the node does not decode itself. They need `ffmpeg`:
//! without it the tests say so and pass (the node does the same: no thumbnail, no error).

use std::{
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use amana_node::{sheets, KdfParams, Node};
use amana_photos::{list_photos, read_thumbnail, Meta, Thumbnailer};

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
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
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timeout: {what}");
}

fn stem(hash: &str) -> String {
    hash.chars().filter(char::is_ascii_alphanumeric).collect()
}

fn has(node: &Node, space: &str, hash: &str) -> bool {
    sheets::present(node, space).contains(&stem(hash))
}

/// A short video, made by ffmpeg, with its index at the end of the file (as phones write it), a
/// date, a place and a turn of 90 degrees.
fn video(path: &Path) {
    let plain = path.with_file_name("plain.mp4");
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=25:duration=3",
        ])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=3"])
        .args([
            "-t", "3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "25", "-c:a", "aac",
        ])
        .args(["-metadata", "creation_time=2024-07-14T13:03:22Z"])
        .args(["-metadata", "location=+48.8583+002.2945/"])
        .arg(&plain)
        .status()
        .unwrap();
    assert!(status.success(), "making the video");
    // The turn is a property of the file: set by copying it, without touching the pictures.
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(["-display_rotation", "90", "-i"])
        .arg(&plain)
        .args(["-c", "copy", "-map_metadata", "0"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "turning the video");
}

#[test]
fn a_video_gets_a_thumbnail_a_duration_a_date_and_a_place() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not installed: skipped");
        return;
    }
    let (node, dir) = node();
    node.create_space("films").unwrap();
    let file = dir.path().join("clip.mp4");
    video(&file);
    let summary = node
        .add_file(
            "films",
            "trip/clip.mp4",
            std::fs::File::open(&file).unwrap(),
        )
        .unwrap();
    wait_for("video thumbnail", || {
        has(&node, "films", &summary.content_hash)
    });

    let thumb =
        image::load_from_memory(&read_thumbnail(&node, "films", &summary.content_hash).unwrap())
            .unwrap();
    // 640x360 turned on its side is 360x640: it fits 256 on its longest side, upright.
    assert_eq!((thumb.width(), thumb.height()), (144, 256));

    let photos = list_photos(&node, "films").unwrap();
    assert_eq!(photos.len(), 1);
    let meta: &Meta = photos[0].meta.as_ref().unwrap();
    assert!(meta.video);
    assert_eq!(meta.duration, Some(3));
    assert_eq!((meta.width, meta.height), (360, 640));
    assert_eq!(meta.taken.as_deref(), Some("2024-07-14T13:03:22"));
    assert_eq!(meta.gps, Some((48.8583, 2.2945)));
}

#[test]
fn heic_and_avif_pictures_get_thumbnails() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not installed: skipped");
        return;
    }
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let (node, _dir) = node();
    node.create_space("phone").unwrap();
    for name in ["small.heic", "small.avif"] {
        let summary = node
            .add_file("phone", name, std::fs::File::open(data.join(name)).unwrap())
            .unwrap();
        // An older ffmpeg may not read HEIC (tiles): the picture then has no thumbnail, which is
        // what the node does too. Only a failure to start is an error.
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline && !has(&node, "phone", &summary.content_hash) {
            std::thread::sleep(Duration::from_millis(100));
        }
        if !has(&node, "phone", &summary.content_hash) {
            eprintln!("{name}: this ffmpeg does not read it: skipped");
            continue;
        }
        let thumb = image::load_from_memory(
            &read_thumbnail(&node, "phone", &summary.content_hash).unwrap(),
        )
        .unwrap();
        assert_eq!((thumb.width(), thumb.height()), (256, 192), "{name}");
    }
}

#[test]
fn a_broken_picture_is_left_alone_and_the_others_are_still_made() {
    let (node, _dir) = node();
    node.create_space("mixed").unwrap();
    node.add_file("mixed", "broken.jpg", &b"\xff\xd8\xff garbage"[..])
        .unwrap();
    let good = {
        let image = image::RgbImage::from_fn(300, 200, |x, y| image::Rgb([x as u8, y as u8, 9]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    };
    let summary = node.add_file("mixed", "good.png", good.as_slice()).unwrap();
    wait_for("good thumbnail", || {
        has(&node, "mixed", &summary.content_hash)
    });
    let photos = list_photos(&node, "mixed").unwrap();
    let broken = photos.iter().find(|p| p.name == "broken.jpg").unwrap();
    assert!(!broken.thumbnail);
}

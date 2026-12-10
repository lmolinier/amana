//! The indexes, on a real node.

use std::{
    sync::{
        atomic::{AtomicU32, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use amana_node::{jobs::JobState, sheets, KdfParams, Node};
use amana_photos::index::{self, corrections, places, Config, IndexHook, Indexer, Input, Store};
use amana_photos::Thumbnailer;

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

fn node(hooks: Vec<Arc<dyn amana_node::Hook>>) -> (Arc<Node>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        dir.path(),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    let node = Arc::new(node);
    node.start_hooks(hooks).unwrap();
    (node, dir)
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timeout: {what}");
}

/// An indexer for the tests: records the width and the size of the original, and counts.
struct Probe {
    kind: &'static str,
    version: AtomicU32,
    calls: Arc<AtomicUsize>,
}

impl Indexer for Probe {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn version(&self) -> u32 {
        self.version.load(Ordering::Relaxed)
    }
    fn by_default(&self) -> bool {
        true
    }
    fn needs_original(&self) -> bool {
        true
    }
    fn process(&self, input: &Input) -> Result<Vec<u8>, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let original = (input.original)()?;
        assert!(!input.thumbnail.is_empty());
        Ok(format!("{}:{}", input.meta.width, original.len()).into_bytes())
    }
}

fn probe(version: u32) -> (Vec<Box<dyn Indexer>>, Arc<AtomicUsize>) {
    probe_of("probe", version)
}

fn probe_of(kind: &'static str, version: u32) -> (Vec<Box<dyn Indexer>>, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    (
        vec![Box::new(Probe {
            kind,
            version: AtomicU32::new(version),
            calls: calls.clone(),
        })],
        calls,
    )
}

/// A node with two pictures whose thumbnails are made.
fn with_pictures() -> (Arc<Node>, tempfile::TempDir, usize, usize) {
    let (node, dir) = node(vec![Thumbnailer::hook()]);
    node.create_space("pics").unwrap();
    let (a, b) = (png(300, 200, 1), png(120, 90, 2));
    node.add_file("pics", "a.png", a.as_slice()).unwrap();
    node.add_file("pics", "trip/b.png", b.as_slice()).unwrap();
    wait_for("thumbnails", || sheets::present(&node, "pics").len() == 2);
    (node, dir, a.len(), b.len())
}

#[test]
fn every_picture_gets_a_record_once_and_again_when_the_version_goes_up() {
    let (node, _dir, a, b) = with_pictures();
    let (indexers, calls) = probe(1);
    index::pass(&node, "pics", &indexers);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    let store = Store::new(&node, "pics", "probe");
    let mut bodies: Vec<String> = Vec::new();
    store.each(|_, _, body| bodies.push(String::from_utf8(body.to_vec()).unwrap()));
    bodies.sort();
    let mut want = vec![format!("300:{a}"), format!("120:{b}")];
    want.sort();
    assert_eq!(bodies, want);

    // Nothing to do: nothing is done.
    index::pass(&node, "pics", &indexers);
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    // A better indexer makes them again.
    let (better, calls2) = probe(2);
    index::pass(&node, "pics", &better);
    assert_eq!(calls2.load(Ordering::Relaxed), 2);
    assert!(store.versions().values().all(|v| *v == 2));
}

#[test]
fn an_index_that_is_off_is_not_made_and_the_configuration_turns_it_on() {
    let (node, _dir, ..) = with_pictures();
    let (indexers, calls) = probe(1);
    let mut config = Config::default();
    config.set_enabled("probe", false);
    config.save(&node, "pics").unwrap();
    index::pass(&node, "pics", &indexers);
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    let mut config = Config::load(&node, "pics");
    config.set_enabled("probe", true);
    config.save(&node, "pics").unwrap();
    index::pass(&node, "pics", &indexers);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[test]
fn the_jobs_are_reported_and_a_pause_leaves_the_work_for_later() {
    let (node, _dir, _, _) = with_pictures();
    let mine = |kind: &str| {
        node.jobs_status()
            .jobs
            .into_iter()
            .find(|j| j.kind == kind && j.space == "pics" && j.account == node_account(&node))
    };
    // The thumbnails were made: the job says so.
    let thumbs = mine("thumbnails").expect("thumbnail job");
    assert_eq!(
        (thumbs.state, thumbs.done, thumbs.total),
        (JobState::Idle, 2, 2)
    );

    // Pausing the kind stops the pass before it writes anything.
    node.jobs_pause(Some("pausable"));
    let (indexers, calls) = probe_of("pausable", 1);
    index::pass(&node, "pics", &indexers);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(mine("pausable").unwrap().state, JobState::Paused);

    // Lifting it, the next pass does the work.
    node.jobs_resume(Some("pausable"));
    index::pass(&node, "pics", &indexers);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    let probe_job = mine("pausable").unwrap();
    assert_eq!((probe_job.state, probe_job.done), (JobState::Idle, 2));
}

fn node_account(node: &Node) -> String {
    node.identity_id_string().chars().take(8).collect()
}

#[test]
fn the_records_of_a_picture_that_is_gone_go_with_it() {
    let (node, _dir, ..) = with_pictures();
    let (indexers, _) = probe(1);
    index::pass(&node, "pics", &indexers);
    let store = Store::new(&node, "pics", "probe");
    assert_eq!(store.versions().len(), 2);
    node.remove("pics", "a.png").unwrap();
    wait_for("thumbnail removed", || {
        sheets::present(&node, "pics").len() == 1
    });
    index::pass(&node, "pics", &indexers);
    assert_eq!(store.versions().len(), 1);
}

#[test]
fn corrections_are_kept_apart_in_order_and_can_be_undone() {
    let (node, _dir) = node(vec![]);
    node.create_space("pics").unwrap();
    assert!(corrections::list(&node, "pics", "faces").is_empty());
    let a = corrections::add(
        &node,
        "pics",
        "faces",
        "merge",
        serde_json::json!({"a": 1, "b": 2}),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(5));
    let b = corrections::add(
        &node,
        "pics",
        "faces",
        "split",
        serde_json::json!({"face": 7}),
    )
    .unwrap();
    corrections::add(&node, "pics", "places", "set", serde_json::json!({})).unwrap();
    let listed = corrections::list(&node, "pics", "faces");
    assert_eq!(
        listed.iter().map(|c| c.op.as_str()).collect::<Vec<_>>(),
        ["merge", "split"]
    );
    assert_eq!(listed[0].args["b"], 2);
    corrections::remove(&node, "pics", "faces", &a).unwrap();
    let left = corrections::list(&node, "pics", "faces");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, b);
    assert_eq!(corrections::list(&node, "pics", "places").len(), 1);
}

#[test]
fn the_hook_makes_the_records_by_itself() {
    let (node, _dir) = node(vec![Thumbnailer::hook(), IndexHook::hook()]);
    node.create_space("pics").unwrap();
    node.add_file("pics", "a.png", png(64, 64, 3).as_slice())
        .unwrap();
    let store = Store::new(&node, "pics", "places");
    wait_for("the record", || store.versions().len() == 1);
    // No GPS in the picture: looked at, nothing to say.
    let mut says = 0;
    store.each(|_, _, _| says += 1);
    assert_eq!(says, 0);
}

#[test]
fn a_position_becomes_a_place() {
    let body = {
        let meta = amana_photos::Meta {
            gps: Some((48.8566, 2.3522)),
            ..Default::default()
        };
        let original = || Ok(Vec::new());
        let params = serde_json::Value::Null;
        places::Places
            .process(&Input {
                stem: "x",
                meta: &meta,
                thumbnail: &[],
                params: &params,
                original: &original,
            })
            .unwrap()
    };
    let place = places::parse(&body).unwrap();
    assert_eq!((place.lat, place.lon), (48.8566, 2.3522));
    assert_eq!(place.cell, places::cell_of(48.8566, 2.3522));
}

#[test]
fn facts_and_geo_are_made_from_the_description_of_a_picture() {
    let meta = amana_photos::Meta {
        taken: Some("2024-08-12T10:00:00".into()),
        camera: Some("Apple iPhone 13".into()),
        gps: Some((48.8156, 2.3194)), // Montrouge
        ..Default::default()
    };
    let original = || Ok(Vec::new());
    let params = serde_json::Value::Null;
    let input = |meta: &amana_photos::Meta| {
        let meta = meta.clone();
        let facts = index::facts::Facts.process(&Input {
            stem: "x",
            meta: &meta,
            thumbnail: &[],
            params: &params,
            original: &original,
        });
        let geo = index::geo::Geo.process(&Input {
            stem: "x",
            meta: &meta,
            thumbnail: &[],
            params: &params,
            original: &original,
        });
        (facts.unwrap(), geo.unwrap())
    };
    let (facts, geo) = input(&meta);
    let facts: serde_json::Value = serde_json::from_slice(&facts).unwrap();
    assert_eq!(facts["t"], "2024-08-12T10:00:00");
    assert_eq!(facts["c"], "Apple iPhone 13");
    assert!(facts.get("l").is_none());
    let geo: serde_json::Value = serde_json::from_slice(&geo).unwrap();
    assert_eq!(
        (geo["k"].as_str(), geo["m"].as_str()),
        (Some("FR"), Some("Paris"))
    );

    // Nothing known: nothing recorded.
    let (facts, geo) = input(&amana_photos::Meta::default());
    assert!(facts.is_empty() && geo.is_empty());
}

#[test]
fn the_status_counts_the_pictures_and_what_they_say_and_a_rebuild_makes_the_records_again() {
    let (node, _dir) = node(vec![Thumbnailer::hook(), IndexHook::hook()]);
    node.create_space("pics").unwrap();
    node.add_file("pics", "a.png", png(64, 64, 3).as_slice())
        .unwrap();
    let store = Store::new(&node, "pics", "places");
    wait_for("the record", || store.versions().len() == 1);

    let stats = node.index_status(true);
    let places = stats
        .iter()
        .find(|s| s.kind == "places" && s.space == "pics")
        .expect("places is reported");
    assert!(places.enabled);
    assert_eq!((places.pictures, places.done, places.with_data), (1, 1, 0));
    assert!(stats.iter().any(|s| s.kind == "geo") && stats.iter().any(|s| s.kind == "facts"));

    // Forgotten, then made again by the pass the rebuild asks for.
    node.index_rebuild("places").unwrap();
    wait_for("the record again", || store.versions().len() == 1);
    // A kind nobody knows is left alone.
    node.index_rebuild("nothing").unwrap();
}

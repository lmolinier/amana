//! Thumbnails and metadata of the pictures of a space.
//!
//! [`Thumbnailer`] is a node [`Hook`]: it keeps, in each space the node owns, a hidden folder
//! `.thumbnails/` with one small JPEG (`<content hash>.jpg`) and one description (`<content
//! hash>.json`: date taken, camera, size, GPS…) per picture. They live in the space, so they are
//! encrypted and replicated like the rest: every device, every reader of a share and every host of
//! the space gets them, and none has to decode the pictures.
//!
//! The files are named after the *content* of the picture: writing them is idempotent (two
//! devices produce the same files), a renamed picture keeps its thumbnail, and a thumbnail whose
//! picture is gone is recognised and removed.

mod meta;
mod thumb;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use amana_node::{FileEvent, Hook, Node};
use serde::Serialize;

pub use meta::Meta;

/// The hidden folder of a space that holds the thumbnails.
pub const THUMBNAIL_DIR: &str = ".thumbnails";
/// Hidden folders of the applications: their content is not looked at, and a change in it is not
/// a reason to do anything.
pub const RESERVED_DIRS: [&str; 2] = [THUMBNAIL_DIR, ".albums"];
/// Pictures larger than this are not decoded.
const MAX_PICTURE_BYTES: u64 = 96 * 1024 * 1024;

/// How many thumbnails are made at once. Each one holds a picture and its decoded image in memory,
/// and every one reads and writes on the same disk: a few are enough to hide the waiting (on a
/// network disk, each file costs several round trips), more only crowd a small machine.
const WORKERS: usize = 3;

/// The extensions of the pictures that get a thumbnail.
const EXTENSIONS: [&str; 6] = ["jpg", "jpeg", "png", "gif", "webp", "bmp"];

pub fn is_picture(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn is_reserved(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or("");
    RESERVED_DIRS.contains(&first)
}

/// Where the thumbnail and the description of a picture of this content are: in a folder named
/// after the first two characters of the hash (256 folders), so that no folder grows with the
/// number of pictures (each listing, and each version of the space, would grow with it).
pub fn thumbnail_path(content_hash: &str) -> String {
    sharded(content_hash, "jpg")
}

pub fn meta_path(content_hash: &str) -> String {
    sharded(content_hash, "json")
}

/// Where they were before the folders: all in `.thumbnails/`. They are still read from there, and
/// are not moved (each move would be a version of the space); the new ones go in the folders.
pub fn legacy_thumbnail_path(content_hash: &str) -> String {
    format!("{THUMBNAIL_DIR}/{}.jpg", stem(content_hash))
}

pub fn legacy_meta_path(content_hash: &str) -> String {
    format!("{THUMBNAIL_DIR}/{}.json", stem(content_hash))
}

fn shard(content_hash: &str) -> String {
    let stem = stem(content_hash);
    match stem.get(..2) {
        Some(prefix) => prefix.to_string(),
        None => "_".to_string(),
    }
}

fn sharded(content_hash: &str, ext: &str) -> String {
    format!(
        "{THUMBNAIL_DIR}/{}/{}.{ext}",
        shard(content_hash),
        stem(content_hash)
    )
}

/// The names in the thumbnail folder, relative to it: `ab/<hash>.jpg` for the folders, and
/// `<hash>.jpg` for the ones from before them. With `shards`, only those folders are listed.
fn existing(node: &Node, space: &str, shards: Option<&BTreeSet<String>>) -> BTreeSet<String> {
    let mut have = BTreeSet::new();
    for entry in node.list_detailed(space, THUMBNAIL_DIR).unwrap_or_default() {
        if !entry.is_dir {
            have.insert(entry.name);
        } else if shards.is_none_or(|wanted| wanted.contains(&entry.name)) {
            let dir = format!("{THUMBNAIL_DIR}/{}", entry.name);
            for inner in node.list(space, &dir).unwrap_or_default() {
                have.insert(format!("{}/{}", entry.name, inner.name));
            }
        }
    }
    have
}

/// The hash as it is written in file names: hexadecimal only.
fn stem(content_hash: &str) -> String {
    content_hash
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// A picture of a space, as the gallery shows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Photo {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub modified: u64,
    pub content_hash: String,
    /// Whether the thumbnail exists yet (see [`thumbnail_path`]).
    pub thumbnail: bool,
    pub meta: Option<Meta>,
}

/// Every picture of a space (any folder), with its description when it has one. Pictures whose
/// thumbnail is not made yet are listed too: the gallery can show them anyway.
pub fn list_photos(node: &Node, space: &str) -> Result<Vec<Photo>, amana_node::NodeError> {
    let have = existing(node, space, None);
    let mut found = Vec::new();
    walk(node, space, "", &mut found)?;
    let mut photos = Vec::with_capacity(found.len());
    for (path, entry) in found {
        let Some(hash) = entry.content_hash.clone() else {
            continue;
        };
        let thumbnail = has_thumbnail(&have, &hash);
        let meta = meta_exists(&have, &hash)
            .then(|| {
                let mut json = Vec::new();
                let read = node.read_file(space, &meta_path(&hash), &mut json);
                if read.is_err() {
                    json.clear();
                    node.read_file(space, &legacy_meta_path(&hash), &mut json)
                        .ok()?;
                }
                serde_json::from_slice::<Meta>(&json).ok()
            })
            .flatten();
        photos.push(Photo {
            name: entry.name,
            path,
            size: entry.size.unwrap_or(0),
            modified: entry.modified.unwrap_or(0),
            content_hash: hash,
            thumbnail,
            meta,
        });
    }
    Ok(photos)
}

fn walk(
    node: &Node,
    space: &str,
    dir: &str,
    out: &mut Vec<(String, amana_node::EntryDetail)>,
) -> Result<(), amana_node::NodeError> {
    for entry in node.list_detailed(space, dir)? {
        let path = if dir.is_empty() {
            entry.name.clone()
        } else {
            format!("{dir}/{}", entry.name)
        };
        if entry.is_dir {
            if !is_reserved(&path) {
                walk(node, space, &path, out)?;
            }
        } else if is_picture(&entry.name) {
            out.push((path, entry));
        }
    }
    Ok(())
}

/// The bytes of a thumbnail, if it has been made.
pub fn read_thumbnail(node: &Node, space: &str, content_hash: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if node
        .read_file(space, &thumbnail_path(content_hash), &mut out)
        .is_err()
    {
        out.clear();
        node.read_file(space, &legacy_thumbnail_path(content_hash), &mut out)
            .ok()?;
    }
    Some(out)
}

/// A thumbnail to make, run by one of the pool's threads.
type Job = Box<dyn FnOnce() + Send>;

/// The hook: generates a thumbnail for each new picture, removes those of pictures that are gone.
///
/// The thumbnails are made by [`WORKERS`] threads that live as long as the hook: a batch of pictures
/// is a few jobs for them, not a few new threads (each thread keeps a heap of its own).
pub struct Thumbnailer {
    jobs: std::sync::mpsc::Sender<Job>,
}

impl Thumbnailer {
    pub fn hook() -> Arc<dyn Hook> {
        Arc::new(Self::new())
    }

    fn new() -> Self {
        let (jobs, queue) = std::sync::mpsc::channel::<Job>();
        let queue = Arc::new(std::sync::Mutex::new(queue));
        for n in 0..WORKERS {
            let queue = queue.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("amana-thumb-{n}"))
                .spawn(move || {
                    // The lock is held while waiting only: the job runs without it. The thread
                    // ends when the hook is dropped (the sender with it).
                    while let Ok(job) = queue.lock().unwrap_or_else(|e| e.into_inner()).recv() {
                        job();
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!("thumbnail thread {n}: {e}");
            }
        }
        Self { jobs }
    }

    /// Brings the thumbnails of one space in line with its pictures.
    pub fn reconcile(&self, node: &Arc<Node>, space: &str) {
        let mut pictures = BTreeMap::new();
        if collect(node, space, "", &mut pictures).is_err() {
            return;
        }
        let have = existing(node, space, None);

        let todo: Vec<(String, String)> = pictures
            .iter()
            .filter(|(hash, _)| !has_both(&have, hash))
            .map(|(hash, path)| (hash.clone(), path.clone()))
            .collect();
        self.make_all(node, space, todo);

        let wanted: BTreeSet<String> = pictures
            .keys()
            .flat_map(|h| {
                let (shard, stem) = (shard(h), stem(h));
                [
                    format!("{shard}/{stem}.jpg"),
                    format!("{shard}/{stem}.json"),
                    format!("{stem}.jpg"),
                    format!("{stem}.json"),
                ]
            })
            .collect();
        for orphan in have.difference(&wanted) {
            let _ = node.remove(space, &format!("{THUMBNAIL_DIR}/{orphan}"));
        }
    }
}

impl Thumbnailer {
    /// Makes the thumbnails of the pictures just added at these paths, without looking at the rest
    /// of the space: a listing of each folder and of the thumbnails, not a walk of everything. The
    /// thumbnails of what was there before are made up for by [`Thumbnailer::reconcile`].
    pub fn reconcile_paths(&self, node: &Arc<Node>, space: &str, paths: &BTreeSet<String>) {
        let mut folders: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for path in paths {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            folders.entry(dir).or_default().insert(name);
        }
        // The pictures first; then only the thumbnail folders of their hashes are listed.
        let mut found: BTreeMap<String, String> = BTreeMap::new();
        for (dir, names) in folders {
            let Ok(entries) = node.list_detailed(space, dir) else {
                continue;
            };
            for entry in entries {
                if entry.is_dir
                    || !names.contains(entry.name.as_str())
                    || entry.size.unwrap_or(0) > MAX_PICTURE_BYTES
                {
                    continue;
                }
                let Some(hash) = entry.content_hash else {
                    continue;
                };
                let path = if dir.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{dir}/{}", entry.name)
                };
                found.entry(hash).or_insert(path);
            }
        }
        let shards: BTreeSet<String> = found.keys().map(|h| shard(h)).collect();
        let have = existing(node, space, Some(&shards));
        let todo: BTreeMap<String, String> = found
            .into_iter()
            .filter(|(hash, _)| !has_both(&have, hash))
            .collect();
        self.make_all(node, space, todo.into_iter().collect());
    }

    /// Makes these thumbnails on the pool's threads, and returns when all are done. One that fails
    /// is left for a later pass.
    fn make_all(&self, node: &Arc<Node>, space: &str, todo: Vec<(String, String)>) {
        let (done, finished) = std::sync::mpsc::channel::<()>();
        let mut sent = 0;
        for (hash, path) in todo {
            let (node, space, done) = (node.clone(), space.to_string(), done.clone());
            let job: Job = Box::new(move || {
                if let Err(e) = make(&node, &space, &hash, &path) {
                    tracing::debug!("thumbnail of {path}: {e}");
                }
                let _ = done.send(());
            });
            if self.jobs.send(job).is_ok() {
                sent += 1;
            }
        }
        for _ in 0..sent {
            if finished.recv().is_err() {
                break;
            }
        }
    }
}

/// Both the thumbnail and the description of this content are there.
fn has_both(have: &BTreeSet<String>, hash: &str) -> bool {
    has_thumbnail(have, hash) && meta_exists(have, hash)
}

fn has_thumbnail(have: &BTreeSet<String>, hash: &str) -> bool {
    have.contains(&format!("{}/{}.jpg", shard(hash), stem(hash)))
        || have.contains(&format!("{}.jpg", stem(hash)))
}

fn meta_exists(have: &BTreeSet<String>, hash: &str) -> bool {
    have.contains(&format!("{}/{}.json", shard(hash), stem(hash)))
        || have.contains(&format!("{}.json", stem(hash)))
}

impl Hook for Thumbnailer {
    fn name(&self) -> &'static str {
        "thumbnails"
    }

    fn handle(&self, node: &Arc<Node>, events: &[FileEvent]) {
        // What needs the whole space looked at (something left, moved, or the node just
        // started), and what is only pictures that were added.
        let mut whole = BTreeSet::new();
        let mut added: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut all = false;
        for event in events {
            match event {
                FileEvent::Added { space, path } => {
                    if !is_reserved(path) && is_picture(path) {
                        added.entry(space.clone()).or_default().insert(path.clone());
                    }
                }
                FileEvent::Removed { space, path } => {
                    if !is_reserved(path) {
                        whole.insert(space.clone());
                    }
                }
                FileEvent::Moved { space, from, to } => {
                    if !is_reserved(from) || !is_reserved(to) {
                        whole.insert(space.clone());
                    }
                }
                FileEvent::Changed => all = true,
            }
        }
        if all {
            whole.extend(node.spaces().into_iter().map(|s| s.name));
        }
        let owned: BTreeSet<String> = node
            .spaces()
            .into_iter()
            .filter(|s| s.owned) // Only the owner writes in a space.
            .map(|s| s.name)
            .collect();
        for name in &whole {
            if owned.contains(name) {
                self.reconcile(node, name);
            }
        }
        for (name, paths) in &added {
            if owned.contains(name) && !whole.contains(name) {
                self.reconcile_paths(node, name, paths);
            }
        }
    }
}

/// Every picture of the space: content hash → one path where it is.
fn collect(
    node: &Node,
    space: &str,
    dir: &str,
    out: &mut BTreeMap<String, String>,
) -> Result<(), amana_node::NodeError> {
    for entry in node.list_detailed(space, dir)? {
        let path = if dir.is_empty() {
            entry.name.clone()
        } else {
            format!("{dir}/{}", entry.name)
        };
        if entry.is_dir {
            if !is_reserved(&path) {
                collect(node, space, &path, out)?;
            }
        } else if is_picture(&entry.name) && entry.size.unwrap_or(0) <= MAX_PICTURE_BYTES {
            if let Some(hash) = entry.content_hash {
                out.entry(hash).or_insert(path);
            }
        }
    }
    Ok(())
}

/// Reads a picture, writes its thumbnail and its description.
fn make(node: &Node, space: &str, hash: &str, path: &str) -> Result<(), String> {
    let mut bytes = Vec::new();
    node.read_file(space, path, &mut bytes)
        .map_err(|e| e.to_string())?;
    let (jpeg, meta) = thumb::generate(&bytes)?;
    let json = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
    node.add_file(space, &thumbnail_path(hash), jpeg.as_slice())
        .map_err(|e| e.to_string())?;
    node.add_file(space, &meta_path(hash), json.as_slice())
        .map_err(|e| e.to_string())?;
    Ok(())
}

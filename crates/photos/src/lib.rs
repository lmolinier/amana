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
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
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

/// Where the thumbnail and the description of a picture of this content are.
pub fn thumbnail_path(content_hash: &str) -> String {
    format!("{THUMBNAIL_DIR}/{}.jpg", stem(content_hash))
}

pub fn meta_path(content_hash: &str) -> String {
    format!("{THUMBNAIL_DIR}/{}.json", stem(content_hash))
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
    let have: BTreeSet<String> = node
        .list(space, THUMBNAIL_DIR)
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.name)
        .collect();
    let mut found = Vec::new();
    walk(node, space, "", &mut found)?;
    let mut photos = Vec::with_capacity(found.len());
    for (path, entry) in found {
        let Some(hash) = entry.content_hash.clone() else {
            continue;
        };
        let stem = stem(&hash);
        let thumbnail = have.contains(&format!("{stem}.jpg"));
        let meta = have
            .contains(&format!("{stem}.json"))
            .then(|| {
                let mut json = Vec::new();
                node.read_file(space, &meta_path(&hash), &mut json).ok()?;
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
    node.read_file(space, &thumbnail_path(content_hash), &mut out)
        .ok()?;
    Some(out)
}

/// The hook: generates a thumbnail for each new picture, removes those of pictures that are gone.
#[derive(Default)]
pub struct Thumbnailer;

impl Thumbnailer {
    pub fn hook() -> Arc<dyn Hook> {
        Arc::new(Self)
    }

    /// Brings the thumbnails of one space in line with its pictures.
    pub fn reconcile(node: &Node, space: &str) {
        let mut pictures = BTreeMap::new();
        if collect(node, space, "", &mut pictures).is_err() {
            return;
        }
        let have: BTreeSet<String> = node
            .list(space, THUMBNAIL_DIR)
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.name)
            .collect();

        let todo: Vec<(String, String)> = pictures
            .iter()
            .filter(|(hash, _)| !has_both(&have, hash))
            .map(|(hash, path)| (hash.clone(), path.clone()))
            .collect();
        make_all(node, space, &todo);

        let wanted: BTreeSet<String> = pictures
            .keys()
            .flat_map(|h| [format!("{}.jpg", stem(h)), format!("{}.json", stem(h))])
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
    pub fn reconcile_paths(node: &Node, space: &str, paths: &BTreeSet<String>) {
        let mut folders: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for path in paths {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            folders.entry(dir).or_default().insert(name);
        }
        let have: BTreeSet<String> = node
            .list(space, THUMBNAIL_DIR)
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.name)
            .collect();
        let mut todo: BTreeMap<String, String> = BTreeMap::new();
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
                if !has_both(&have, &hash) {
                    let path = if dir.is_empty() {
                        entry.name.clone()
                    } else {
                        format!("{dir}/{}", entry.name)
                    };
                    todo.entry(hash).or_insert(path);
                }
            }
        }
        make_all(node, space, &todo.into_iter().collect::<Vec<_>>());
    }
}

/// Both the thumbnail and the description of this content are there.
fn has_both(have: &BTreeSet<String>, hash: &str) -> bool {
    have.contains(&format!("{}.jpg", stem(hash))) && have.contains(&format!("{}.json", stem(hash)))
}

/// Makes these thumbnails, a few at a time. One that fails is left for a later pass.
fn make_all(node: &Node, space: &str, todo: &[(String, String)]) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(todo.len()) {
            scope.spawn(|| {
                while let Some((hash, path)) = todo.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(e) = make(node, space, hash, path) {
                        tracing::debug!("thumbnail of {path}: {e}");
                    }
                }
            });
        }
    });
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
                Self::reconcile(node, name);
            }
        }
        for (name, paths) in &added {
            if owned.contains(name) && !whole.contains(name) {
                Self::reconcile_paths(node, name, paths);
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

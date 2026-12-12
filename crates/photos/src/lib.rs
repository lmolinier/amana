//! Thumbnails and metadata of the pictures of a space.
//!
//! [`Thumbnailer`] is a node [`Hook`]: it keeps, in each space the node owns, the thumbnails
//! (small JPEGs) and the descriptions (date taken, camera, size, GPS…) of the pictures in hidden
//! *sheets* (`.sheets/<year>/<month>.sheet`, see [`amana_node::sheets`]): a few files for the
//! whole library, not two for each picture. They live in the space, so they are encrypted and
//! replicated like the rest: every device, every reader of a share and every host of the space
//! gets them, and none has to decode the pictures.
//!
//! A picture is known in the sheets by the *content* of its file: making them is idempotent, a
//! renamed picture keeps its thumbnail, and the thumbnail of a picture that is gone is
//! recognised and removed. The thumbnails are made in the background, newest pictures first, as
//! they come and when the node starts, so that they are ready before anyone asks.
//!
//! Spaces from before the sheets have a `.thumbnails/` folder with two files for each picture:
//! they are moved into the sheets, and the folder is removed.

mod external;
mod gate;
pub mod index;
mod jpeg;
mod meta;
pub mod motion;
mod thumb;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use amana_node::{
    sheets::{self, Entry, New},
    FileEvent, Hook, Node,
};
use serde::Serialize;

pub use meta::Meta;

/// The folder the thumbnails were kept in, a file each, before the sheets.
pub const THUMBNAIL_DIR: &str = ".thumbnails";
/// Hidden folders of the applications: their content is not looked at, and a change in it is not
/// a reason to do anything.
pub const RESERVED_DIRS: [&str; 4] = [THUMBNAIL_DIR, sheets::DIR, index::DIR, ".albums"];
/// Pictures larger than this are not decoded.
const MAX_PICTURE_BYTES: u64 = 96 * 1024 * 1024;

/// Is the file too big to be worth making a thumbnail of? A picture is read whole; a video is
/// only read where a frame and the index are, whatever its length.
fn too_big(name: &str, size: u64) -> bool {
    amana_node::media::media_of(name) != Some(amana_node::media::Media::Video)
        && size > MAX_PICTURE_BYTES
}

/// How many thumbnails are made at once. Each one holds a picture and its decoded image in memory,
/// and every one reads and writes on the same disk: a few are enough to hide the waiting (on a
/// network disk, each file costs several round trips), more only crowd a small machine.
const WORKERS: usize = 3;
/// Thumbnails made before they are written to the sheets: the sheets are written once for all of
/// them, and what is made is not lost if the node stops.
const BATCH: usize = 200;

/// Does this file get a thumbnail: a picture of any kind, or a video?
pub fn is_picture(name: &str) -> bool {
    amana_node::media::is_media(name)
}

pub(crate) fn is_reserved(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or("");
    RESERVED_DIRS.contains(&first)
}

/// The hash as it is written in names: hexadecimal only.
pub(crate) fn stem(content_hash: &str) -> String {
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
    /// Whether the thumbnail exists yet.
    pub thumbnail: bool,
    pub meta: Option<Meta>,
}

/// Every picture of a space (any folder), with its description when it has one. Pictures whose
/// thumbnail is not made yet are listed too: the gallery can show them anyway.
pub fn list_photos(node: &Node, space: &str) -> Result<Vec<Photo>, amana_node::NodeError> {
    let have = sheets::present(node, space);
    let mut metas: BTreeMap<String, Meta> = BTreeMap::new();
    sheets::each_meta(node, space, |stem, json| {
        if let Ok(m) = serde_json::from_slice::<Meta>(json) {
            metas.insert(stem.to_string(), m);
        }
    });
    let mut found = Vec::new();
    walk(node, space, "", &mut found)?;
    let mut photos = Vec::with_capacity(found.len());
    for (path, entry) in found {
        let Some(hash) = entry.content_hash.clone() else {
            continue;
        };
        let stem = stem(&hash);
        photos.push(Photo {
            name: entry.name,
            path,
            size: entry.size.unwrap_or(0),
            modified: entry.modified.unwrap_or(0),
            thumbnail: have.contains(&stem),
            meta: metas.get(&stem).cloned(),
            content_hash: hash,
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
    let stem = stem(content_hash);
    if let Some(jpeg) = sheets::thumbnail(node, space, &stem) {
        return Some(jpeg);
    }
    // A space not moved to the sheets yet.
    let shard = stem.get(..2).unwrap_or("_");
    let mut out = Vec::new();
    if node
        .read_file(
            space,
            &format!("{THUMBNAIL_DIR}/{shard}/{stem}.jpg"),
            &mut out,
        )
        .is_err()
    {
        out.clear();
        node.read_file(space, &format!("{THUMBNAIL_DIR}/{stem}.jpg"), &mut out)
            .ok()?;
    }
    Some(out)
}

/// A picture to make a thumbnail of: where it is, and when its file was changed.
#[derive(Clone)]
struct Todo {
    hash: String,
    path: String,
    modified: u64,
    size: u64,
}

/// A thumbnail to make, run by one of the pool's threads.
type Job = Box<dyn FnOnce() + Send>;

/// The hook: generates a thumbnail for each new picture, removes those of pictures that are gone.
///
/// The thumbnails are made by [`WORKERS`] threads that live as long as the hook: a batch of pictures
/// is a few jobs for them, not a few new threads (each thread keeps a heap of its own).
pub struct Thumbnailer {
    jobs: std::sync::mpsc::Sender<Job>,
    /// The pictures (by content) a thumbnail could not be made of: not tried again until the
    /// node restarts, rather than read and decoded again at every pass.
    failed: Arc<std::sync::Mutex<BTreeSet<String>>>,
}

/// How many failures are remembered: more would be a library of broken files.
const REMEMBERED_FAILURES: usize = 50_000;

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
        Self {
            jobs,
            failed: Arc::default(),
        }
    }

    /// Brings the thumbnails of one space in line with its pictures.
    pub fn reconcile(&self, node: &Arc<Node>, space: &str) {
        let mut pictures = BTreeMap::new();
        if collect(node, space, "", &mut pictures).is_err() {
            return;
        }
        migrate(node, space, &pictures);

        let have = sheets::present(node, space);
        let wanted: BTreeSet<String> = pictures.keys().map(|h| stem(h)).collect();
        let todo: Vec<Todo> = pictures
            .into_iter()
            .filter(|(hash, _)| !have.contains(&stem(hash)))
            .map(|(hash, (path, modified, size))| Todo {
                hash,
                path,
                modified,
                size,
            })
            .collect();
        self.make_all(node, space, todo);

        let orphans: BTreeSet<String> = have.difference(&wanted).cloned().collect();
        sheets::remove(node, space, &orphans);
    }

    /// Makes the thumbnails of the pictures just added at these paths, without looking at the rest
    /// of the space: a listing of each folder, not a walk of everything. The thumbnails of what
    /// was there before are made up for by [`Thumbnailer::reconcile`].
    pub fn reconcile_paths(&self, node: &Arc<Node>, space: &str, paths: &BTreeSet<String>) {
        let mut folders: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for path in paths {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            folders.entry(dir).or_default().insert(name);
        }
        let mut found: BTreeMap<String, Todo> = BTreeMap::new();
        for (dir, names) in folders {
            let Ok(entries) = node.list_detailed(space, dir) else {
                continue;
            };
            for entry in entries {
                if entry.is_dir
                    || !names.contains(entry.name.as_str())
                    || too_big(&entry.name, entry.size.unwrap_or(0))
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
                found.entry(hash.clone()).or_insert(Todo {
                    hash,
                    path,
                    modified: entry.modified.unwrap_or(0),
                    size: entry.size.unwrap_or(0),
                });
            }
        }
        let have = sheets::present(node, space);
        let todo: Vec<Todo> = found
            .into_values()
            .filter(|t| !have.contains(&stem(&t.hash)))
            .collect();
        self.make_all(node, space, todo);
    }

    /// Makes these thumbnails, newest pictures first, on the pool's threads, [`BATCH`] at a time,
    /// and writes each batch to the sheets before the next. One that fails is left for a later pass.
    fn make_all(&self, node: &Arc<Node>, space: &str, mut todo: Vec<Todo>) {
        // What failed before is left alone, and so is what needs a program this node does not have.
        {
            let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
            todo.retain(|t| {
                !failed.contains(&t.hash)
                    && (external::available()
                        || amana_node::media::media_of(&t.path)
                            == Some(amana_node::media::Media::Picture))
            });
        }
        todo.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.path.cmp(&b.path)));
        const KIND: &str = "thumbnails";
        if todo.is_empty() {
            amana_node::jobs::idle(node, KIND, space);
            return;
        }
        amana_node::jobs::start(node, KIND, space, todo.len());
        // Why some could not be made: reason → (how many, the first one).
        let mut reasons: BTreeMap<String, (usize, String)> = BTreeMap::new();
        for batch in todo.chunks(BATCH) {
            if amana_node::jobs::paused(KIND) {
                amana_node::jobs::stopped(node, KIND, space);
                return;
            }
            // The node holds more than it aims to: what is more urgent has the room first.
            amana_shared_kernel::memory::wait_for_room();
            let (done, finished) = std::sync::mpsc::channel::<Result<New, (String, String)>>();
            let mut sent = 0;
            for item in batch.iter().cloned() {
                let (node, space, done) = (node.clone(), space.to_string(), done.clone());
                let failed = self.failed.clone();
                let path = item.path.clone();
                let job: Job = Box::new(move || {
                    // A decoder that panics must not take the thread with it (the pool would shrink
                    // at each one), and the picture is told as failed, with the reason.
                    let tried = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        make(&node, &space, &item)
                    }))
                    .unwrap_or_else(|panic| {
                        let text = panic
                            .downcast_ref::<&str>()
                            .map(|s| s.to_string())
                            .or_else(|| panic.downcast_ref::<String>().cloned())
                            .unwrap_or_default();
                        Err(Failure::of_file(format!("the decoder panicked: {text}")))
                    });
                    let made = match tried {
                        Ok(made) => Ok(made),
                        Err(e) => {
                            tracing::debug!("thumbnail of {}: {}", item.path, e.why);
                            if e.permanent {
                                let mut failed = failed.lock().unwrap_or_else(|e| e.into_inner());
                                if failed.len() >= REMEMBERED_FAILURES {
                                    failed.clear();
                                }
                                failed.insert(item.hash.clone());
                            }
                            Err((e.why, item.path.clone()))
                        }
                    };
                    let _ = done.send(made);
                });
                if self.jobs.send(job).is_ok() {
                    sent += 1;
                } else {
                    let (count, _) = reasons
                        .entry("no thumbnail thread left to make it".to_string())
                        .or_insert((0, path));
                    *count += 1;
                }
            }
            drop(done);
            let mut made = Vec::with_capacity(sent);
            for _ in 0..sent {
                match finished.recv() {
                    Ok(Ok(new)) => made.push(new),
                    Ok(Err((why, path))) => {
                        let (count, _) = reasons.entry(why).or_insert((0, path));
                        *count += 1;
                    }
                    Err(_) => break,
                }
            }
            let (ok, failed) = (made.len(), batch.len() - made.len());
            if let Err(e) = sheets::store(node, space, made) {
                tracing::warn!("thumbnail sheets of {space}: {e}");
                amana_node::jobs::finish(node, KIND, space, Some(e.to_string()));
                return;
            }
            amana_node::jobs::advance(node, KIND, space, ok, failed);
            amana_node::jobs::note(node, KIND, space, why_not(&reasons));
        }
        amana_node::jobs::finish(node, KIND, space, None);
    }
}

/// The most frequent reasons thumbnails could not be made, each with how many and an example.
fn why_not(reasons: &BTreeMap<String, (usize, String)>) -> String {
    let mut all: Vec<_> = reasons.iter().collect();
    all.sort_by_key(|(_, (count, _))| std::cmp::Reverse(*count));
    all.iter()
        .take(3)
        .map(|(why, (count, example))| format!("{count} × {why} (e.g. {example})"))
        .collect::<Vec<_>>()
        .join("; ")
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

/// Every picture of the space: content hash → one path where it is, and when it was changed.
fn collect(
    node: &Node,
    space: &str,
    dir: &str,
    out: &mut BTreeMap<String, (String, u64, u64)>,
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
        } else if is_picture(&entry.name) && !too_big(&entry.name, entry.size.unwrap_or(0)) {
            if let Some(hash) = entry.content_hash {
                out.entry(hash).or_insert((
                    path,
                    entry.modified.unwrap_or(0),
                    entry.size.unwrap_or(0),
                ));
            }
        }
    }
    Ok(())
}

/// Why a thumbnail could not be made, and whether trying again could change that.
struct Failure {
    why: String,
    /// The file is the problem (it cannot be decoded, it is too large): the same again next time.
    /// Otherwise the disk or the network was (a read that failed): worth another try.
    permanent: bool,
}

impl Failure {
    fn of_file(why: impl ToString) -> Self {
        Self {
            why: why.to_string(),
            permanent: true,
        }
    }

    fn of_reading(why: impl ToString) -> Self {
        Self {
            why: why.to_string(),
            permanent: false,
        }
    }
}

/// Reads a picture or a video and makes its thumbnail and its description.
fn make(node: &Arc<Node>, space: &str, item: &Todo) -> Result<New, Failure> {
    let (jpeg, meta) = match amana_node::media::media_of(&item.path) {
        Some(amana_node::media::Media::Picture) | None => picture(node, space, item)?,
        Some(media) => external::thumbnail(node, space, &item.path, item.size, media)?,
    };
    let json = serde_json::to_vec(&meta).map_err(Failure::of_file)?;
    Ok(New {
        month: sheets::month_of(meta.taken.as_deref(), item.modified),
        entry: Entry {
            stem: stem(&item.hash),
            meta: json,
            jpeg,
        },
    })
}

/// A picture the node decodes itself: the start of the file tells what that will take, the memory
/// is waited for, then the file is read and decoded.
fn picture(node: &Node, space: &str, item: &Todo) -> Result<(Vec<u8>, Meta), Failure> {
    // A JPEG may have megabytes of metadata before its picture: the start is read again, longer,
    // until the frame header is in it.
    let mut asked = thumb::PREFIX;
    let plan = loop {
        let mut prefix = Vec::new();
        node.read_range(space, &item.path, 0, asked as u64, &mut prefix)
            .map_err(Failure::of_reading)?;
        if thumb::needs_more(&prefix, asked) {
            asked = (asked * 2).min(thumb::MAX_PREFIX);
            continue;
        }
        break thumb::plan(&prefix, item.size).map_err(Failure::of_file)?;
    };
    let _memory = amana_shared_kernel::memory::reserve(plan.cost as u64);
    let mut bytes = Vec::with_capacity(usize::try_from(item.size).unwrap_or(0));
    node.read_file(space, &item.path, &mut bytes)
        .map_err(Failure::of_reading)?;
    thumb::generate(&bytes, &plan).map_err(Failure::of_file)
}

/// Moves the thumbnails of a space from before the sheets (`.thumbnails/`, two files for each
/// picture) into them, newest first, and removes the folder. The ones of pictures that are gone
/// are left behind; the ones that cannot be read are made again by the next pass.
fn migrate(node: &Node, space: &str, pictures: &BTreeMap<String, (String, u64, u64)>) {
    let Ok(listed) = node.list_detailed(space, THUMBNAIL_DIR) else {
        return;
    };
    // name (without extension) → where its two files are, relative to the folder
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for entry in listed {
        if entry.is_dir {
            for inner in node
                .list_detailed(space, &format!("{THUMBNAIL_DIR}/{}", entry.name))
                .unwrap_or_default()
            {
                if let Some(name) = inner.name.strip_suffix(".jpg") {
                    files.insert(name.to_string(), format!("{}/", entry.name));
                }
            }
        } else if let Some(name) = entry.name.strip_suffix(".jpg") {
            files.insert(name.to_string(), String::new());
        }
    }
    let have = sheets::present(node, space);
    let mut todo: Vec<(String, String, u64)> = pictures
        .iter()
        .filter_map(|(hash, (_, modified, _))| {
            let stem = stem(hash);
            let at = files.get(&stem)?;
            (!have.contains(&stem)).then(|| (stem, at.clone(), *modified))
        })
        .collect();
    todo.sort_by_key(|t| std::cmp::Reverse(t.2));
    for batch in todo.chunks(BATCH) {
        let mut made = Vec::with_capacity(batch.len());
        for (stem, at, modified) in batch {
            let mut jpeg = Vec::new();
            let path = format!("{THUMBNAIL_DIR}/{at}{stem}.jpg");
            if node.read_file(space, &path, &mut jpeg).is_err() {
                continue;
            }
            let Some(jpeg) = sheets::shrink_jpeg(&jpeg, sheets::SIDE) else {
                continue;
            };
            let mut json = Vec::new();
            let path = format!("{THUMBNAIL_DIR}/{at}{stem}.json");
            if node.read_file(space, &path, &mut json).is_err() {
                json.clear();
            }
            let taken = serde_json::from_slice::<Meta>(&json)
                .ok()
                .and_then(|m| m.taken);
            made.push(New {
                month: sheets::month_of(taken.as_deref(), *modified),
                entry: Entry {
                    stem: stem.clone(),
                    meta: json,
                    jpeg,
                },
            });
        }
        if let Err(e) = sheets::store(node, space, made) {
            tracing::warn!("moving the thumbnails of {space} to sheets: {e}");
            return;
        }
    }
    // One removal for the whole folder: a version of the space, not one for each file.
    if let Err(e) = node.remove(space, THUMBNAIL_DIR) {
        tracing::warn!("removing {THUMBNAIL_DIR} of {space}: {e}");
    }
}

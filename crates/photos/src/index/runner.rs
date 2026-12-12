//! The hook that keeps the indexes of the spaces a node owns up to date, on a thread of its own:
//! an index can take hours on a large library, and the thumbnails must not wait for it.

use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    panic::AssertUnwindSafe,
    sync::{
        mpsc::{self, RecvTimeoutError},
        Arc, Mutex, Weak,
    },
    time::Duration,
};

use amana_node::{jobs, sheets, FileEvent, Hook, IndexStat, Node};

use super::{
    config::{self, Config},
    standard,
    store::{New, Record, Store},
    Indexer, Input,
};
use crate::{is_picture, is_reserved, stem, Meta};

/// Records made before they are written: what is made is not lost if the node stops.
const BATCH: usize = 100;
/// How long the thread waits for things to calm down before it works: a burst of uploads, and the
/// thumbnails that follow, are one pass.
const QUIET: Duration = Duration::from_secs(3);

enum Message {
    Look(Weak<Node>, String),
}

/// The version a space had when it was counted, and what the count found.
type Counted = (Option<u64>, Vec<IndexStat>);

pub struct IndexHook {
    work: mpsc::Sender<Message>,
    indexers: Arc<Vec<Box<dyn Indexer>>>,
    /// What was counted of a space, with the number of its version then: counting reads every
    /// record, and a page that shows it asks every few seconds.
    counted: Mutex<HashMap<(String, String), Counted>>,
}

impl IndexHook {
    /// The hook with the indexers the node has.
    pub fn hook() -> Arc<dyn Hook> {
        Self::with(standard())
    }

    pub fn with(indexers: Vec<Box<dyn Indexer>>) -> Arc<dyn Hook> {
        let (work, queue) = mpsc::channel::<Message>();
        let indexers = Arc::new(indexers);
        let thread_indexers = indexers.clone();
        let spawned = std::thread::Builder::new()
            .name("amana-index".into())
            .spawn(move || run(queue, &thread_indexers));
        if let Err(e) = spawned {
            tracing::warn!("index thread: {e}");
        }
        Arc::new(Self {
            work,
            indexers,
            counted: Mutex::new(HashMap::new()),
        })
    }
}

fn run(queue: mpsc::Receiver<Message>, indexers: &[Box<dyn Indexer>]) {
    let mut nodes: HashMap<String, Weak<Node>> = HashMap::new();
    let mut asked: BTreeSet<String> = BTreeSet::new();
    loop {
        // Wait for something, then for quiet.
        let Ok(Message::Look(node, space)) = queue.recv() else {
            return;
        };
        nodes.insert(space.clone(), node);
        asked.insert(space);
        loop {
            match queue.recv_timeout(QUIET) {
                Ok(Message::Look(node, space)) => {
                    nodes.insert(space.clone(), node);
                    asked.insert(space);
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        for space in std::mem::take(&mut asked) {
            if let Some(node) = nodes.get(&space).and_then(Weak::upgrade) {
                pass(&node, &space, indexers);
            }
        }
    }
}

impl Hook for IndexHook {
    fn name(&self) -> &'static str {
        "indexes"
    }

    fn handle(&self, node: &Arc<Node>, events: &[FileEvent]) {
        let mut spaces: BTreeSet<String> = BTreeSet::new();
        let mut all = false;
        let mut note = |space: &String, path: &str| {
            // What this hook writes is not a reason to look again; what a person decided is.
            if !path.starts_with(&format!("{}/", super::store::DIR)) || config::is_input(path) {
                spaces.insert(space.clone());
            }
        };
        for event in events {
            match event {
                FileEvent::Added { space, path } | FileEvent::Removed { space, path } => {
                    note(space, path);
                }
                FileEvent::Moved { space, from, to } => {
                    note(space, from);
                    note(space, to);
                }
                FileEvent::Changed => all = true,
            }
        }
        let owned: BTreeSet<String> = node
            .spaces()
            .into_iter()
            .filter(|s| s.owned)
            .map(|s| s.name)
            .collect();
        if all {
            spaces.extend(owned.iter().cloned());
        }
        for space in spaces.into_iter().filter(|s| owned.contains(s)) {
            let _ = self.work.send(Message::Look(Arc::downgrade(node), space));
        }
    }

    fn index_status(&self, node: &Node) -> Vec<IndexStat> {
        let mut out = Vec::new();
        for space in node.spaces().into_iter().filter(|s| s.owned) {
            let key = (node.identity_id_string(), space.name.clone());
            let version = node.latest_seq(&space.name).ok().flatten();
            let known = self
                .counted
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .filter(|(at, _)| at.is_some() && *at == version)
                .map(|(_, stats)| stats.clone());
            let stats = known.unwrap_or_else(|| {
                let stats = self.count(node, &space.name);
                self.counted
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, (version, stats.clone()));
                stats
            });
            out.extend(stats);
        }
        out
    }

    fn rebuild(&self, node: &Node, kind: &str) {
        if !self.indexers.iter().any(|i| i.kind() == kind) {
            return;
        }
        for space in node.spaces().into_iter().filter(|s| s.owned) {
            let store = Store::new(node, &space.name, kind);
            let all: BTreeSet<String> = store.versions().into_keys().collect();
            store.remove(&all);
        }
    }
}

impl IndexHook {
    /// Where each indexer stands in one space.
    fn count(&self, node: &Node, space: &str) -> Vec<IndexStat> {
        let config = Config::load(node, space);
        let account: String = node.identity_id_string().chars().take(8).collect();
        let pictures = sheets::present(node, space).len() as u64;
        self.indexers
            .iter()
            .map(|indexer| {
                let enabled = config.enabled(indexer.kind(), indexer.by_default());
                let (mut done, mut with_data) = (0, 0);
                if enabled {
                    let store = Store::new(node, space, indexer.kind());
                    done = store
                        .versions()
                        .values()
                        .filter(|v| **v >= indexer.version())
                        .count() as u64;
                    store.each(|_, _, _| with_data += 1);
                }
                IndexStat {
                    account: account.clone(),
                    kind: indexer.kind().to_string(),
                    space: space.to_string(),
                    enabled,
                    pictures,
                    done,
                    with_data,
                }
            })
            .collect()
    }
}

/// One pass over a space: every indexer that is on makes the records that are missing.
pub fn pass(node: &Arc<Node>, space: &str, indexers: &[Box<dyn Indexer>]) {
    let config = Config::load(node, space);
    let on: Vec<&dyn Indexer> = indexers
        .iter()
        .map(|i| i.as_ref())
        .filter(|i| config.enabled(i.kind(), i.by_default()))
        .collect();
    if on.is_empty() {
        return;
    }
    // (sheet, picture, description) of every picture that has a thumbnail, newest month first.
    let mut pictures: Vec<(String, String, Meta)> = Vec::new();
    sheets::each_meta_in(node, space, |sheet, stem, json| {
        let meta = serde_json::from_slice::<Meta>(json).unwrap_or_default();
        pictures.push((sheet.to_string(), stem.to_string(), meta));
    });
    pictures.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let known: BTreeSet<&str> = pictures.iter().map(|p| p.1.as_str()).collect();

    // Where the pictures are, only if somebody reads them: a walk of the whole space.
    let paths: OnceCell<HashMap<String, String>> = OnceCell::new();

    'kinds: for indexer in on {
        let store = Store::new(node, space, indexer.kind());
        let versions = store.versions();
        if !known.is_empty() {
            let gone: BTreeSet<String> = versions
                .keys()
                .filter(|s| !known.contains(s.as_str()))
                .cloned()
                .collect();
            store.remove(&gone);
        }
        let todo: Vec<&(String, String, Meta)> = pictures
            .iter()
            .filter(|p| versions.get(&p.1).is_none_or(|v| *v < indexer.version()))
            .collect();
        if todo.is_empty() {
            jobs::idle(node, indexer.kind(), space);
            continue;
        }
        jobs::start(node, indexer.kind(), space, todo.len());
        tracing::info!(
            "index {}: {} picture(s) to do in {space}",
            indexer.kind(),
            todo.len()
        );
        let params = config.params(indexer.kind());
        for batch in todo.chunks(BATCH) {
            if jobs::paused(indexer.kind()) {
                jobs::stopped(node, indexer.kind(), space);
                continue 'kinds;
            }
            // The node holds more than it aims to: what is more urgent has the room first.
            amana_shared_kernel::memory::wait_for_room();
            let mut made = Vec::with_capacity(batch.len());
            for (sheet, stem, meta) in batch {
                let thumbnail = sheets::thumbnail(node, space, stem).unwrap_or_default();
                let original = || {
                    let map = paths.get_or_init(|| paths_of(node, space));
                    let path = map.get(stem).ok_or("the picture is gone")?;
                    let mut bytes = Vec::new();
                    node.read_file(space, path, &mut bytes)
                        .map_err(|e| e.to_string())?;
                    Ok(bytes)
                };
                let input = Input {
                    stem,
                    meta,
                    thumbnail: &thumbnail,
                    params: &params,
                    original: &original,
                };
                // A model that panics must not end the thread: the picture is left for later.
                let result = std::panic::catch_unwind(AssertUnwindSafe(|| indexer.process(&input)));
                match result {
                    Ok(Ok(body)) => made.push(New {
                        month: month_of_sheet(sheet),
                        record: Record {
                            stem: stem.clone(),
                            version: indexer.version(),
                            body,
                        },
                    }),
                    Ok(Err(e)) => tracing::debug!("index {} of {stem}: {e}", indexer.kind()),
                    Err(_) => tracing::warn!("index {} panicked on {stem}", indexer.kind()),
                }
            }
            let ok = made.len();
            if let Err(e) = store.put(made) {
                tracing::warn!("index {} of {space}: {e}", indexer.kind());
                jobs::finish(node, indexer.kind(), space, Some(e.to_string()));
                return;
            }
            jobs::advance(node, indexer.kind(), space, ok, batch.len() - ok);
        }
        jobs::finish(node, indexer.kind(), space, None);
    }
}

/// Where each picture of the space is, by the name it has in the records. The pictures that have
/// the same content are one.
fn paths_of(node: &Node, space: &str) -> HashMap<String, String> {
    fn walk(node: &Node, space: &str, dir: &str, out: &mut BTreeMap<String, String>) {
        for entry in node.list_detailed(space, dir).unwrap_or_default() {
            let path = if dir.is_empty() {
                entry.name.clone()
            } else {
                format!("{dir}/{}", entry.name)
            };
            if entry.is_dir {
                if !is_reserved(&path) {
                    walk(node, space, &path, out);
                }
            } else if is_picture(&entry.name) {
                if let Some(hash) = entry.content_hash {
                    out.entry(stem(&hash)).or_insert(path);
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(node, space, "", &mut out);
    out.into_iter().collect()
}

/// `2026/05` and `2026/05-2` (the second sheet of the month) are the month `2026-05`.
fn month_of_sheet(sheet: &str) -> String {
    let base = sheet.split_once('-').map_or(sheet, |(a, _)| a);
    base.replace('/', "-")
}

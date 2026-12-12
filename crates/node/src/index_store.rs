//! Where the records of an index are kept: `.index/<kind>/<year>/<month>.rec`.
//!
//! One kind of index (`places`, `faces`…) has its own folder, so that making one never rewrites
//! another, and each month of pictures has its own file (`<month>-2.rec`… when a month has many):
//! a few files for the whole library, like the thumbnail sheets. A record is a few bytes the
//! indexer chose (JSON or binary), named by the content hash of its picture, and carries the
//! version of the indexer that made it: when the indexer improves, the older records are the
//! ones to make again.
//!
//! The files are ordinary files of the space: encrypted and replicated like the rest, so every
//! device and every reader gets the indexes without computing them.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, LazyLock, Mutex},
};

use crate::{Node, NodeError};

/// The hidden folder of a space that holds the indexes, their configuration and their corrections.
pub const DIR: &str = ".index";
/// Records in one file at most: a bigger month goes on in `<month>-2.rec`.
const MAX_PER_FILE: usize = 1000;
/// What the opened files may hold, in bytes.
/// What the opened indexes may hold: 8% of the memory objective of the process (24 MB without one).
fn opened_bytes() -> usize {
    amana_shared_kernel::memory::share(8, 8 << 20, 256 << 20, 24 << 20) as usize
}

const MAGIC: &[u8; 5] = b"AMIX1";

/// One record: the picture (its content hash), the version of the indexer, and what it found.
/// An empty body means "looked at, nothing to note".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub stem: String,
    pub version: u32,
    pub body: Vec<u8>,
}

/// A record to put in the index, with the month (`YYYY-MM`) of its picture.
#[derive(Clone, Debug)]
pub struct New {
    pub month: String,
    pub record: Record,
}

pub(crate) fn encode(records: &[Record]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(records.len() as u32).to_be_bytes());
    for r in records {
        let stem = &r.stem.as_bytes()[..r.stem.len().min(255)];
        out.push(stem.len() as u8);
        out.extend_from_slice(stem);
        out.extend_from_slice(&r.version.to_be_bytes());
        out.extend_from_slice(&(r.body.len() as u32).to_be_bytes());
    }
    for r in records {
        out.extend_from_slice(&r.body);
    }
    out
}

pub(crate) fn decode(bytes: &[u8]) -> Option<Vec<Record>> {
    let mut at = MAGIC.len();
    if bytes.get(..at)? != MAGIC {
        return None;
    }
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    };
    let count = u32_at(at)? as usize;
    at += 4;
    let mut heads = Vec::with_capacity(count.min(1 << 16));
    for _ in 0..count {
        let n = *bytes.get(at)? as usize;
        let stem = std::str::from_utf8(bytes.get(at + 1..at + 1 + n)?).ok()?;
        at += 1 + n;
        let version = u32_at(at)?;
        let len = u32_at(at + 4)? as usize;
        at += 8;
        heads.push((stem.to_string(), version, len));
    }
    let mut out = Vec::with_capacity(heads.len());
    for (stem, version, len) in heads {
        let body = bytes.get(at..at.checked_add(len)?)?.to_vec();
        at += len;
        out.push(Record {
            stem,
            version,
            body,
        });
    }
    (at == bytes.len()).then_some(out)
}

// ----- Opened files ---------------------------------------------------------------------------

type OpenKey = (String, String, String);
#[allow(clippy::type_complexity)]
static OPENED: LazyLock<Mutex<(HashMap<OpenKey, Arc<Vec<Record>>>, usize)>> =
    LazyLock::new(Default::default);
/// One writer at a time: a file is read, changed and written back.
static WRITING: Mutex<()> = Mutex::new(());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A file of an index: its name (`2026/05`, `2026/05-2`) and its records.
struct Part {
    key: String,
    records: Arc<Vec<Record>>,
}

/// The records of one kind of index in one space.
pub struct Store<'a> {
    node: &'a Node,
    space: &'a str,
    kind: &'a str,
}

impl<'a> Store<'a> {
    pub fn new(node: &'a Node, space: &'a str, kind: &'a str) -> Self {
        Self { node, space, kind }
    }

    fn path(&self, key: &str) -> String {
        format!("{DIR}/{}/{key}.rec", self.kind)
    }

    fn open(&self, key: &str, hash: &str) -> Option<Arc<Vec<Record>>> {
        let id = (
            self.node.identity_id_string(),
            self.space.to_string(),
            hash.to_string(),
        );
        if let Some(hit) = lock(&OPENED).0.get(&id) {
            return Some(hit.clone());
        }
        let mut bytes = Vec::new();
        self.node
            .read_file(self.space, &self.path(key), &mut bytes)
            .ok()?;
        let size = bytes.len();
        let records = Arc::new(decode(&bytes)?);
        if size <= opened_bytes() {
            let mut opened = lock(&OPENED);
            if opened.1 + size > opened_bytes() {
                opened.0.clear();
                opened.1 = 0;
            }
            if opened.0.insert(id, records.clone()).is_none() {
                opened.1 += size;
            }
        }
        Some(records)
    }

    /// The files of the index, in the order of their names (so, of their months).
    fn parts(&self) -> Vec<Part> {
        let mut out = Vec::new();
        let base = format!("{DIR}/{}", self.kind);
        for year in self
            .node
            .list_detailed(self.space, &base)
            .unwrap_or_default()
        {
            if !year.is_dir {
                continue;
            }
            let files = self
                .node
                .list_detailed(self.space, &format!("{base}/{}", year.name))
                .unwrap_or_default();
            for file in files.iter().filter(|f| f.name.ends_with(".rec")) {
                let key = format!("{}/{}", year.name, file.name.trim_end_matches(".rec"));
                let Some(hash) = file.content_hash.clone() else {
                    continue;
                };
                if let Some(records) = self.open(&key, &hash) {
                    out.push(Part { key, records });
                }
            }
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        out
    }

    /// Every picture that has a record, with the version of the indexer that made it.
    pub fn versions(&self) -> BTreeMap<String, u32> {
        self.parts()
            .iter()
            .flat_map(|p| p.records.iter().map(|r| (r.stem.clone(), r.version)))
            .collect()
    }

    /// The record of one picture, if it has one and it says something.
    pub fn get(&self, stem: &str) -> Option<Vec<u8>> {
        self.parts()
            .iter()
            .flat_map(|p| p.records.iter())
            .find(|r| r.stem == stem && !r.body.is_empty())
            .map(|r| r.body.clone())
    }

    /// Calls `each` with the file (`2026/05`), the picture and the body of every record that says
    /// something, one file at a time.
    pub fn each(&self, mut each: impl FnMut(&str, &str, &[u8])) {
        for part in self.parts() {
            for r in part.records.iter().filter(|r| !r.body.is_empty()) {
                each(&part.key, &r.stem, &r.body);
            }
        }
    }

    fn flush(&self, key: &str, records: &[Record]) -> Result<(), NodeError> {
        self.node
            .add_file(self.space, &self.path(key), encode(records).as_slice())?;
        Ok(())
    }

    /// Puts records in the files of their months. A picture that already has one gets it replaced.
    pub fn put(&self, items: Vec<New>) -> Result<(), NodeError> {
        let _one = lock(&WRITING);
        let parts = self.parts();
        let mut by_key: BTreeMap<String, Vec<Record>> = parts
            .iter()
            .map(|p| (p.key.clone(), p.records.as_ref().clone()))
            .collect();
        let at: HashMap<String, String> = parts
            .iter()
            .flat_map(|p| p.records.iter().map(|r| (r.stem.clone(), p.key.clone())))
            .collect();
        let mut dirty: BTreeSet<String> = BTreeSet::new();
        for item in items {
            if let Some(key) = at.get(&item.record.stem) {
                let records = by_key.get_mut(key).expect("listed");
                if let Some(slot) = records.iter_mut().find(|r| r.stem == item.record.stem) {
                    *slot = item.record;
                    dirty.insert(key.clone());
                    continue;
                }
            }
            let (year, month) = item.month.split_once('-').unwrap_or(("1970", "01"));
            let base = format!("{year}/{month}");
            let part = |n: usize| {
                if n == 1 {
                    base.clone()
                } else {
                    format!("{base}-{n}")
                }
            };
            let mut n = 1;
            while by_key.contains_key(&part(n + 1)) {
                n += 1;
            }
            if by_key
                .get(&part(n))
                .is_some_and(|r| r.len() >= MAX_PER_FILE)
            {
                n += 1;
            }
            let key = part(n);
            by_key.entry(key.clone()).or_default().push(item.record);
            dirty.insert(key);
        }
        for key in dirty {
            self.flush(&key, &by_key[&key])?;
        }
        Ok(())
    }

    /// Takes the records of pictures that are gone. A file left empty is removed.
    pub fn remove(&self, stems: &BTreeSet<String>) {
        if stems.is_empty() {
            return;
        }
        let _one = lock(&WRITING);
        for part in self.parts() {
            if !part.records.iter().any(|r| stems.contains(&r.stem)) {
                continue;
            }
            let kept: Vec<Record> = part
                .records
                .iter()
                .filter(|r| !stems.contains(&r.stem))
                .cloned()
                .collect();
            if kept.is_empty() {
                let _ = self.node.remove(self.space, &self.path(&part.key));
            } else if let Err(e) = self.flush(&part.key, &kept) {
                tracing::warn!("index {} {}: {e}", self.kind, part.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(stem: &str, version: u32, body: &[u8]) -> Record {
        Record {
            stem: stem.into(),
            version,
            body: body.to_vec(),
        }
    }

    #[test]
    fn records_come_back_as_they_were() {
        let records = vec![
            rec("abc", 1, b"xyz"),
            rec("def0", 2, b""),
            rec("12", 1, &[7; 40]),
        ];
        let bytes = encode(&records);
        assert_eq!(decode(&bytes).unwrap(), records);
        assert!(decode(&bytes[..bytes.len() - 1]).is_none());
        assert!(decode(b"nope").is_none());
        assert_eq!(decode(&encode(&[])).unwrap(), vec![]);
    }
}

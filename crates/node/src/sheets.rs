//! Thumbnail **sheets**: many small thumbnails in one file.
//!
//! A space holds `.sheets/<year>/<month>.sheet` (and `<month>-2.sheet`… when a month has many
//! pictures): the thumbnails and the descriptions of the pictures of that month, one after the
//! other, with next to each a small `.idx` file that is only its header (what is inside). A
//! picture, a file of its own with a description, makes the folder grow with the library and each
//! of them is a disk access; a sheet is read once for the forty or four hundred pictures that
//! are next to each other in the gallery, which is also what a phone asks for next.
//!
//! The sheets are ordinary files of the space (encrypted and replicated like the others). The
//! layout of a sheet is private to this module: a header (magic, count, then for each picture
//! its name and the length of its description and of its JPEG), then the bodies in the same
//! order.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use crate::{Node, NodeError};

/// The hidden folder of a space that holds the sheets.
pub const DIR: &str = ".sheets";
/// The thumbnails fit in a square of this many pixels: small, because a phone gets every one of
/// them before it is asked, and a sheet of a few hundred has to stay a light download.
pub const SIDE: u32 = 256;
/// Pictures in one sheet at most: a bigger month goes on in `<month>-2.sheet`.
pub const MAX_PER_SHEET: usize = 400;

const MAGIC: &[u8; 5] = b"AMSH1";
/// How long what was learnt of a space's sheets (which picture is in which sheet) is trusted
/// when nothing here wrote them (a replica gets them from the owner).
const INDEX_TTL: Duration = Duration::from_secs(30);
/// What the opened sheets may hold, in bytes.
const OPENED_BYTES: usize = 24 * 1024 * 1024;

/// A picture in a sheet: the name (hash of its content), its description (JSON) and its JPEG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub stem: String,
    pub meta: Vec<u8>,
    pub jpeg: Vec<u8>,
}

/// A thumbnail to put in the sheets, with the month (`YYYY-MM`) of the sheet it belongs to.
#[derive(Clone, Debug)]
pub struct New {
    pub month: String,
    pub entry: Entry,
}

fn header(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + entries.len() * 73);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for e in entries {
        out.push(e.stem.len().min(255) as u8);
        out.extend_from_slice(&e.stem.as_bytes()[..e.stem.len().min(255)]);
        out.extend_from_slice(&(e.meta.len() as u32).to_be_bytes());
        out.extend_from_slice(&(e.jpeg.len() as u32).to_be_bytes());
    }
    out
}

/// The sheet as bytes.
pub fn encode(entries: &[Entry]) -> Vec<u8> {
    let mut out = header(entries);
    for e in entries {
        out.extend_from_slice(&e.meta);
        out.extend_from_slice(&e.jpeg);
    }
    out
}

/// The header of a sheet: what is in it and where, and how long the header is.
/// (name, length of the description, length of the JPEG) for each picture.
type Items = Vec<(String, usize, usize)>;

fn parse_header(bytes: &[u8]) -> Option<(Items, usize)> {
    if bytes.get(..5)? != MAGIC {
        return None;
    }
    let count = u32::from_be_bytes(bytes.get(5..9)?.try_into().ok()?) as usize;
    let mut at = 9;
    let mut items = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let len = *bytes.get(at)? as usize;
        let stem = String::from_utf8(bytes.get(at + 1..at + 1 + len)?.to_vec()).ok()?;
        at += 1 + len;
        let meta = u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
        let jpeg = u32::from_be_bytes(bytes.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        at += 8;
        items.push((stem, meta, jpeg));
    }
    Some((items, at))
}

/// The pictures of a sheet, or of its header alone (then without their bodies: `None`).
pub fn decode(bytes: &[u8]) -> Option<Vec<Entry>> {
    let (items, mut at) = parse_header(bytes)?;
    let mut out = Vec::with_capacity(items.len());
    for (stem, meta, jpeg) in items {
        let m = bytes.get(at..at + meta)?.to_vec();
        let j = bytes.get(at + meta..at + meta + jpeg)?.to_vec();
        at += meta + jpeg;
        out.push(Entry {
            stem,
            meta: m,
            jpeg: j,
        });
    }
    Some(out)
}

fn stems_of(header_or_sheet: &[u8]) -> Option<Vec<String>> {
    Some(
        parse_header(header_or_sheet)?
            .0
            .into_iter()
            .map(|(s, _, _)| s)
            .collect(),
    )
}

/// `YYYY-MM` of a picture: the month it was taken, else the month of its file.
pub fn month_of(taken: Option<&str>, modified: u64) -> String {
    if let Some(t) = taken {
        let b = t.as_bytes();
        if b.len() >= 7
            && b[..4].iter().all(u8::is_ascii_digit)
            && b[4] == b'-'
            && b[5..7].iter().all(u8::is_ascii_digit)
            && &t[..4] >= "1970"
        {
            return t[..7].to_string();
        }
    }
    // Seconds, or milliseconds from a source that gives them.
    let secs = if modified > 100_000_000_000 {
        modified / 1000
    } else {
        modified
    };
    chrono::DateTime::from_timestamp(secs as i64, 0)
        .map(|d| d.format("%Y-%m").to_string())
        .unwrap_or_else(|| "1970-01".to_string())
}

/// A JPEG shrunk to fit in `side` pixels (the same JPEG if it already does).
pub fn shrink_jpeg(jpeg: &[u8], side: u32) -> Option<Vec<u8>> {
    use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, ImageFormat};
    let image = image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg).ok()?;
    if image.width() <= side && image.height() <= side {
        return Some(jpeg.to_vec());
    }
    let small = image.resize(side, side, FilterType::Triangle);
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, if side <= 48 { 45 } else { 72 })
        .encode_image(&small.to_rgb8())
        .ok()?;
    Some(out)
}

// ----- What is where -----------------------------------------------------------------------

/// Which picture is in which sheet, for one space.
struct Index {
    at: Instant,
    /// Sheet name (`2026/05`, `2026/05-2`) → hash of its file and what is in it.
    sheets: BTreeMap<String, (String, Vec<String>)>,
    by_stem: HashMap<String, String>,
}

type Key = (String, String);
static INDEXES: LazyLock<Mutex<HashMap<Key, Arc<Index>>>> = LazyLock::new(Default::default);
/// Opened sheets, by (account, space, hash of the file): a sheet that is rewritten has a new
/// hash, so what is kept is never stale.
type OpenKey = (String, String, String);
#[allow(clippy::type_complexity)]
static OPENED: LazyLock<Mutex<(HashMap<OpenKey, Arc<Vec<Entry>>>, usize)>> =
    LazyLock::new(Default::default);
/// One writer at a time: a sheet is read, changed and written back.
static WRITING: Mutex<()> = Mutex::new(());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn path_of(key: &str, ext: &str) -> String {
    format!("{DIR}/{key}.{ext}")
}

fn whose(node: &Node, space: &str) -> Key {
    (node.identity_id_string(), space.to_string())
}

fn invalidate(node: &Node, space: &str) {
    lock(&INDEXES).remove(&whose(node, space));
}

fn build(node: &Node, space: &str) -> Index {
    let mut sheets = BTreeMap::new();
    let mut by_stem = HashMap::new();
    for year in node.list_detailed(space, DIR).unwrap_or_default() {
        if !year.is_dir {
            continue;
        }
        let files = node
            .list_detailed(space, &format!("{DIR}/{}", year.name))
            .unwrap_or_default();
        for sheet in files.iter().filter(|f| f.name.ends_with(".sheet")) {
            let name = sheet.name.trim_end_matches(".sheet");
            let key = format!("{}/{name}", year.name);
            let Some(hash) = sheet.content_hash.clone() else {
                continue;
            };
            let mut head = Vec::new();
            let stems = node
                .read_file(space, &path_of(&key, "idx"), &mut head)
                .ok()
                .and_then(|_| stems_of(&head))
                .or_else(|| {
                    // No (readable) header file next to it: the sheet itself says.
                    let mut whole = Vec::new();
                    node.read_file(space, &path_of(&key, "sheet"), &mut whole)
                        .ok()?;
                    stems_of(&whole)
                });
            let Some(stems) = stems else { continue };
            for s in &stems {
                by_stem.insert(s.clone(), key.clone());
            }
            sheets.insert(key, (hash, stems));
        }
    }
    Index {
        at: Instant::now(),
        sheets,
        by_stem,
    }
}

fn index(node: &Node, space: &str) -> Arc<Index> {
    let key = whose(node, space);
    if let Some(known) = lock(&INDEXES).get(&key) {
        if known.at.elapsed() < INDEX_TTL {
            return known.clone();
        }
    }
    let fresh = Arc::new(build(node, space));
    lock(&INDEXES).insert(key, fresh.clone());
    fresh
}

fn open(node: &Node, space: &str, key: &str, hash: &str) -> Option<Arc<Vec<Entry>>> {
    let id = (
        node.identity_id_string(),
        space.to_string(),
        hash.to_string(),
    );
    if let Some(hit) = lock(&OPENED).0.get(&id) {
        return Some(hit.clone());
    }
    let mut bytes = Vec::new();
    node.read_file(space, &path_of(key, "sheet"), &mut bytes)
        .ok()?;
    let size = bytes.len();
    let entries = Arc::new(decode(&bytes)?);
    drop(bytes);
    if size <= OPENED_BYTES {
        let mut opened = lock(&OPENED);
        if opened.1 + size > OPENED_BYTES {
            opened.0.clear();
            opened.1 = 0;
        }
        if opened.0.insert(id, entries.clone()).is_none() {
            opened.1 += size;
        }
    }
    Some(entries)
}

// ----- Reading -----------------------------------------------------------------------------

fn find(node: &Node, space: &str, stem: &str) -> Option<Entry> {
    let idx = index(node, space);
    let key = idx.by_stem.get(stem)?;
    let (hash, _) = idx.sheets.get(key)?;
    open(node, space, key, hash)?
        .iter()
        .find(|e| e.stem == stem)
        .cloned()
}

/// The thumbnail (JPEG, at most [`SIDE`] pixels) of the picture with this content hash.
pub fn thumbnail(node: &Node, space: &str, stem: &str) -> Option<Vec<u8>> {
    find(node, space, stem).map(|e| e.jpeg)
}

/// Every picture that has a thumbnail in the space.
pub fn present(node: &Node, space: &str) -> BTreeSet<String> {
    index(node, space).by_stem.keys().cloned().collect()
}

/// Calls `each` with the name and the description of every picture, one sheet at a time (a
/// sheet is dropped before the next is read).
pub fn each_meta(node: &Node, space: &str, mut each: impl FnMut(&str, &[u8])) {
    each_meta_in(node, space, |_, stem, meta| each(stem, meta));
}

/// Like [`each_meta`], with the sheet each picture is in (`2026/05`, `2026/05-2`…): its month.
pub fn each_meta_in(node: &Node, space: &str, mut each: impl FnMut(&str, &str, &[u8])) {
    let idx = index(node, space);
    for (key, (hash, _)) in &idx.sheets {
        if let Some(entries) = open(node, space, key, hash) {
            for e in entries.iter() {
                each(key, &e.stem, &e.meta);
            }
        }
    }
}

// ----- Writing -----------------------------------------------------------------------------

fn flush(node: &Node, space: &str, key: &str, entries: &[Entry]) -> Result<(), NodeError> {
    node.add_file(space, &path_of(key, "sheet"), encode(entries).as_slice())?;
    // The header last: a sheet without it is still found (see [`build`]).
    node.add_file(space, &path_of(key, "idx"), header(entries).as_slice())?;
    Ok(())
}

/// Puts thumbnails in the sheets of their months. Those already there are left as they are.
pub fn store(node: &Node, space: &str, items: Vec<New>) -> Result<(), NodeError> {
    let _one = lock(&WRITING);
    invalidate(node, space);
    let idx = index(node, space);
    let mut months: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    for item in items {
        if !idx.by_stem.contains_key(&item.entry.stem) {
            months.entry(item.month).or_default().push(item.entry);
        }
    }
    for (month, mut pending) in months {
        let (year, mm) = month.split_once('-').unwrap_or(("1970", "01"));
        let base = format!("{year}/{mm}");
        let part = |n: usize| {
            if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            }
        };
        // Where the month stands: the number of its last sheet.
        let mut n = 1;
        while idx.sheets.contains_key(&part(n + 1)) {
            n += 1;
        }
        let mut current: Vec<Entry> = match idx.sheets.get(&part(n)) {
            Some((hash, _)) => open(node, space, &part(n), hash)
                .map(|e| e.as_ref().clone())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        pending.dedup_by(|a, b| a.stem == b.stem);
        for entry in pending {
            if current.len() >= MAX_PER_SHEET {
                flush(node, space, &part(n), &current)?;
                n += 1;
                current = Vec::new();
            }
            current.push(entry);
        }
        if !current.is_empty() {
            flush(node, space, &part(n), &current)?;
        }
    }
    invalidate(node, space);
    Ok(())
}

/// Takes pictures out of the sheets (their files are gone). A sheet left empty is removed.
pub fn remove(node: &Node, space: &str, stems: &BTreeSet<String>) {
    if stems.is_empty() {
        return;
    }
    let _one = lock(&WRITING);
    invalidate(node, space);
    let idx = index(node, space);
    for (key, (hash, inside)) in &idx.sheets {
        if !inside.iter().any(|s| stems.contains(s)) {
            continue;
        }
        let Some(entries) = open(node, space, key, hash) else {
            continue;
        };
        let kept: Vec<Entry> = entries
            .iter()
            .filter(|e| !stems.contains(&e.stem))
            .cloned()
            .collect();
        if kept.is_empty() {
            let _ = node.remove(space, &path_of(key, "idx"));
            let _ = node.remove(space, &path_of(key, "sheet"));
        } else if let Err(e) = flush(node, space, key, &kept) {
            tracing::warn!("sheet {key}: {e}");
        }
    }
    invalidate(node, space);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(stem: &str, n: usize) -> Entry {
        Entry {
            stem: stem.into(),
            meta: vec![1; n],
            jpeg: vec![2; n + 1],
        }
    }

    #[test]
    fn a_sheet_comes_back_as_it_was_and_its_header_names_what_is_inside() {
        let entries = vec![entry("abc", 3), entry("def0", 0), entry("12", 10)];
        let bytes = encode(&entries);
        assert_eq!(decode(&bytes).unwrap(), entries);
        let head = header(&entries);
        assert_eq!(stems_of(&head).unwrap(), ["abc", "def0", "12"]);
        assert!(decode(&bytes[..bytes.len() - 1]).is_none());
        assert!(decode(b"nope").is_none());
    }

    #[test]
    fn the_month_is_the_one_taken_or_else_the_one_of_the_file() {
        assert_eq!(month_of(Some("2025-03-14T10:00:00"), 0), "2025-03");
        assert_eq!(month_of(Some("garbage"), 1_700_000_000), "2023-11");
        assert_eq!(month_of(None, 1_700_000_000_000), "2023-11");
    }
}

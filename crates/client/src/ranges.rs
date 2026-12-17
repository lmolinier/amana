//! Reading a file by ranges: only the chunks that hold the bytes asked for are fetched, so that a
//! player can start a video at once and jump about in it, instead of waiting for the whole file.

use std::{collections::VecDeque, sync::Arc};

use amana_library::FileRecord;
use amana_remote::{RemoteReply, RemoteRequest};
use amana_shared_kernel::LockExt;

use crate::{download, unexpected, Client, ClientError, DownloadOptions};

/// How many chunks are kept: the ones just read, and those fetched ahead.
const KEEP: usize = 20;
/// How many chunks after the last one read are fetched in the background: a player reads on, and
/// a wait for the network at each chunk would make the video stutter.
const PREFETCH: usize = 8;
/// How many of them are fetched together, so that the first is there long before the last.
const BATCH: usize = 2;

/// The file being read: its record, where each chunk starts, and the chunks read last.
pub(crate) struct Open {
    space: String,
    path: String,
    record: FileRecord,
    starts: Vec<u64>,
    cache: VecDeque<(usize, Arc<Vec<u8>>)>,
    /// The chunk read last.
    pos: usize,
    /// Whether chunks are being fetched ahead already.
    prefetching: bool,
    /// Which opening this is: what a fetch ahead brings back to another file is dropped.
    id: u64,
    /// How many bytes the network has brought since the opening (what a read or a fetch ahead asked for).
    fetched: u64,
}

/// What a player may know of the reading of a file, to show how far it is buffered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeProgress {
    /// The size of the file.
    pub size: u64,
    /// The bytes the network has brought since the file was opened.
    pub fetched: u64,
    /// Whether chunks are being fetched ahead now.
    pub fetching: bool,
    /// The parts of the file that are held, as (start, end) byte offsets: in order, apart.
    pub held: Vec<(u64, u64)>,
}

impl Open {
    fn new(space: &str, path: &str, record: FileRecord, id: u64) -> Self {
        let mut at = 0u64;
        let starts = record
            .chunks
            .iter()
            .map(|c| {
                let start = at;
                at += u64::from(c.plain_len);
                start
            })
            .collect();
        Self {
            space: space.into(),
            path: path.into(),
            record,
            starts,
            cache: VecDeque::new(),
            pos: 0,
            prefetching: false,
            id,
            fetched: 0,
        }
    }

    /// The parts of the file whose chunks are held, neighbouring chunks joined.
    fn held(&self) -> Vec<(u64, u64)> {
        let mut indexes: Vec<usize> = self.cache.iter().map(|(i, _)| *i).collect();
        indexes.sort_unstable();
        let mut spans: Vec<(u64, u64)> = Vec::new();
        for i in indexes {
            let start = self.starts[i];
            let end = start + u64::from(self.record.chunks[i].plain_len);
            match spans.last_mut() {
                Some(last) if last.1 == start => last.1 = end,
                _ => spans.push((start, end)),
            }
        }
        spans
    }

    /// The chunk that holds the byte `at`.
    fn chunk_at(&self, at: u64) -> usize {
        self.starts.partition_point(|s| *s <= at).saturating_sub(1)
    }

    /// Drops the chunks farthest from where the player is reading, down to [`KEEP`].
    fn evict(&mut self) {
        while self.cache.len() > KEEP {
            let pos = self.pos;
            let Some(far) = self
                .cache
                .iter()
                .enumerate()
                .max_by_key(|(_, (i, _))| i.abs_diff(pos))
                .map(|(k, _)| k)
            else {
                break;
            };
            self.cache.remove(far);
        }
    }

    fn cached(&self, index: usize) -> Option<Arc<Vec<u8>>> {
        self.cache
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, c)| c.clone())
    }
}

impl Client {
    /// How far the file opened by [`Client::open_range`] is buffered, or `None` if `path` is not the
    /// file being read.
    pub fn range_progress(&self, space: &str, path: &str) -> Option<RangeProgress> {
        let guard = self.ranges.locked();
        let open = guard
            .as_ref()
            .filter(|o| o.space == space && o.path == path)?;
        Some(RangeProgress {
            size: open.record.size,
            fetched: open.fetched,
            fetching: open.prefetching,
            held: open.held(),
        })
    }

    /// Opens `path` of `space` to be read by [`Client::read_range`], and gives its size. The file
    /// is looked up once here: the reads that follow do not ask the node again.
    pub fn open_range(&self, space: &str, path: &str) -> Result<u64, ClientError> {
        let record = match self.call(
            &RemoteRequest::FilesPlan {
                space: space.into(),
                path: path.into(),
            },
            None,
        )? {
            RemoteReply::Plan(r) => r,
            other => return unexpected(other),
        };
        let size = record.size;
        let id = self
            .range_opens
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self.ranges.locked() = Some(Open::new(space, path, record, id));
        Ok(size)
    }

    /// Reads up to `len` bytes of the file opened by [`Client::open_range`], from `offset`: less at
    /// the end of the file, nothing past it. Every chunk is checked as it arrives.
    pub fn read_range(
        &self,
        space: &str,
        path: &str,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, ClientError> {
        let open_now = self
            .ranges
            .locked()
            .as_ref()
            .is_some_and(|o| o.space == space && o.path == path);
        if !open_now {
            self.open_range(space, path)?;
        }
        let (first, last, missing) = {
            let guard = self.ranges.locked();
            let Some(open) = guard.as_ref() else {
                return Err(ClientError::Invalid("no file is open for reading".into()));
            };
            let size = open.record.size;
            if offset >= size || len == 0 {
                return Ok(Vec::new());
            }
            let end = size.min(offset.saturating_add(len as u64));
            let (first, last) = (open.chunk_at(offset), open.chunk_at(end - 1));
            let missing: Vec<(usize, amana_library::ChunkRef)> = (first..=last)
                .filter(|i| open.cached(*i).is_none())
                .map(|i| (i, open.record.chunks[i].clone()))
                .collect();
            (first, last, missing)
        };
        // The chunks of this read, held here whatever the cache then drops.
        let mut have: std::collections::HashMap<usize, Arc<Vec<u8>>> =
            std::collections::HashMap::new();
        if !missing.is_empty() {
            let session = self.session()?;
            let refs: Vec<_> = missing.iter().map(|(_, c)| c.clone()).collect();
            let fetched = self.runtime.block_on(download::fetch_chunks(
                &self.network,
                &session,
                &refs,
                DownloadOptions::default(),
                &self.peers,
            ));
            let plains = match fetched {
                Ok(p) => p,
                Err(e) => {
                    // Its peers or its certificate may be the reason: ask again next time.
                    *self.session.locked() = None;
                    self.peers.clear();
                    return Err(e);
                }
            };
            for ((index, _), plain) in missing.iter().zip(plains) {
                have.insert(*index, Arc::new(plain));
            }
        }
        let mut guard = self.ranges.locked();
        let Some(open) = guard.as_mut() else {
            return Err(ClientError::Invalid(
                "the file was closed while it was read".into(),
            ));
        };
        for index in first..=last {
            if let std::collections::hash_map::Entry::Vacant(slot) = have.entry(index) {
                let Some(chunk) = open.cached(index) else {
                    return Err(ClientError::Invalid(
                        "a chunk was dropped before it was read".into(),
                    ));
                };
                slot.insert(chunk);
            }
        }
        let end = open.record.size.min(offset.saturating_add(len as u64));
        let mut out = Vec::with_capacity((end - offset) as usize);
        for index in first..=last {
            let chunk = &have[&index];
            let start = open.starts[index];
            let from = offset.saturating_sub(start) as usize;
            let to = ((end - start) as usize).min(chunk.len());
            out.extend_from_slice(&chunk[from..to]);
        }
        // What was fetched is kept for the reads that follow.
        for (index, _) in &missing {
            if let Some(chunk) = have.get(index) {
                open.fetched += chunk.len() as u64;
                open.cache.retain(|(i, _)| i != index);
                open.cache.push_back((*index, chunk.clone()));
            }
        }
        open.pos = last;
        open.evict();
        // The next chunks are fetched in the background while the player plays what it has.
        let ahead: Vec<(usize, amana_library::ChunkRef)> = if open.prefetching {
            Vec::new()
        } else {
            ((last + 1)..=(last + PREFETCH).min(open.record.chunks.len().saturating_sub(1)))
                .filter(|i| open.cached(*i).is_none())
                .map(|i| (i, open.record.chunks[i].clone()))
                .collect()
        };
        let id = open.id;
        if !ahead.is_empty() {
            open.prefetching = true;
        }
        drop(guard);
        if !ahead.is_empty() {
            self.prefetch(id, ahead);
        }
        Ok(out)
    }

    /// Fetches `ahead` in the background, a few chunks at a time, into the cache of the file
    /// `id`. A failure is dropped: the read that needs the chunk fetches it itself and reports.
    fn prefetch(&self, id: u64, ahead: Vec<(usize, amana_library::ChunkRef)>) {
        let stop = move |ranges: &Arc<std::sync::Mutex<Option<Open>>>| {
            if let Some(open) = ranges.locked().as_mut().filter(|o| o.id == id) {
                open.prefetching = false;
            }
        };
        let Ok(session) = self.session() else {
            stop(&self.ranges);
            return;
        };
        let (network, peers, ranges) = (
            self.network.clone(),
            self.peers.clone(),
            self.ranges.clone(),
        );
        self.runtime.spawn(async move {
            for batch in ahead.chunks(BATCH) {
                let refs: Vec<_> = batch.iter().map(|(_, c)| c.clone()).collect();
                let Ok(plains) = download::fetch_chunks(
                    &network,
                    &session,
                    &refs,
                    DownloadOptions::default(),
                    &peers,
                )
                .await
                else {
                    break;
                };
                let mut guard = ranges.locked();
                let Some(open) = guard.as_mut().filter(|o| o.id == id) else {
                    return;
                };
                for ((index, _), plain) in batch.iter().zip(plains) {
                    open.fetched += plain.len() as u64;
                    if open.cached(*index).is_none() {
                        open.cache.push_back((*index, Arc::new(plain)));
                    }
                }
                open.evict();
            }
            stop(&ranges);
        });
    }
}

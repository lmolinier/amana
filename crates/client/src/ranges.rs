//! Reading a file by ranges: only the chunks that hold the bytes asked for are fetched, so that a
//! player can start a video at once and jump about in it, instead of waiting for the whole file.

use std::{collections::VecDeque, sync::Arc};

use amana_library::FileRecord;
use amana_remote::{RemoteReply, RemoteRequest};
use amana_shared_kernel::LockExt;

use crate::{download, unexpected, Client, ClientError, DownloadOptions};

/// How many chunks are kept for the reads that come next (a player reads a few kilobytes at a time).
const KEEP: usize = 6;
/// How many chunks after the ones asked for are fetched in the same go: the player is going there.
const AHEAD: usize = 1;

/// The file being read: its record, where each chunk starts, and the chunks read last.
pub(crate) struct Open {
    space: String,
    path: String,
    record: FileRecord,
    starts: Vec<u64>,
    cache: VecDeque<(usize, Arc<Vec<u8>>)>,
}

impl Open {
    fn new(space: &str, path: &str, record: FileRecord) -> Self {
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
        }
    }

    /// The chunk that holds the byte `at`.
    fn chunk_at(&self, at: u64) -> usize {
        self.starts.partition_point(|s| *s <= at).saturating_sub(1)
    }

    fn cached(&self, index: usize) -> Option<Arc<Vec<u8>>> {
        self.cache
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, c)| c.clone())
    }
}

impl Client {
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
        *self.ranges.locked() = Some(Open::new(space, path, record));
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
            // Fetched only when a chunk that is asked for is not there; the next one comes with it.
            let needed_missing = (first..=last).any(|i| open.cached(i).is_none());
            let upto = if needed_missing {
                (last + AHEAD).min(open.record.chunks.len() - 1)
            } else {
                last
            };
            let missing: Vec<(usize, amana_library::ChunkRef)> = (first..=upto)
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
        // What was fetched is kept for the reads that follow (the last ones fit the cache).
        for (index, _) in &missing {
            if let Some(chunk) = have.get(index) {
                open.cache.retain(|(i, _)| i != index);
                open.cache.push_back((*index, chunk.clone()));
            }
        }
        while open.cache.len() > KEEP {
            open.cache.pop_front();
        }
        Ok(out)
    }
}

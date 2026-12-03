//! Downloading many chunks from several peers at once, each peer at its own pace.
//!
//! Every peer has a few workers that pull the next chunk from one shared queue, so a fast peer
//! takes more chunks than a slow one: the split follows the speeds without measuring them. A peer
//! that does not have a chunk, that lies, or whose link breaks is set aside *for that chunk* (a
//! broken link, for good), and the chunk goes to another peer. Bytes already received are kept
//! from one peer to the next. When nothing is left to start, an idle worker repeats a chunk that
//! a slower peer has been fetching for a while (the first copy to arrive wins), so the last chunk
//! is not held up by the slowest peer.
//!
//! The consumer sets how far ahead of its own position the workers may start
//! ([`Swarm::allow`]), which bounds memory when the chunks are written in order.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use amana_identity::DeviceId;
use amana_storage::ChunkId;
use tokio::{
    sync::{mpsc, Notify},
    task::JoinSet,
    time::timeout,
};

use crate::{NetError, PartialChunk, Peer};

/// A chunk that a peer has been fetching for this long may be fetched by an idle one too.
const HEDGE_AFTER: Duration = Duration::from_millis(400);
/// How often an idle worker looks again at what there is to do.
const RECHECK: Duration = Duration::from_millis(200);

/// How a chunk ended.
#[derive(Debug)]
pub enum Outcome<T> {
    /// Fetched and accepted by the verifier.
    Done {
        value: T,
        /// Bytes received, as they travelled.
        sealed_len: u64,
        /// The peer that served it.
        from: DeviceId,
    },
    /// No reachable peer has it (or those that do refused or lied).
    Missing,
    /// Links broke before any peer could complete it: asking again later may work. Holds what was
    /// received so far.
    Interrupted(PartialChunk),
}

/// The end of one chunk, by its position in the list given to [`Swarm::start`].
#[derive(Debug)]
pub struct Fetched<T> {
    pub index: usize,
    pub outcome: Outcome<T>,
}

/// Checks the bytes of chunk `index` (their hash was already verified) and turns them into what
/// the consumer wants, or refuses them: the peer is then not asked for this chunk again.
pub type Verify<T> = Box<dyn Fn(usize, &[u8]) -> Option<T> + Send + Sync>;

struct Job {
    id: ChunkId,
    /// Bytes received and not being extended right now.
    partial: Option<PartialChunk>,
    /// Peers that cannot serve this chunk (by position in the peer list).
    tried: Vec<bool>,
    transport_error: bool,
    /// Peers fetching it now, and since when for the oldest.
    running: Vec<usize>,
    started: Option<Instant>,
    finished: bool,
}

struct State {
    jobs: Vec<Job>,
    next: usize,
    allowed: usize,
    retry: VecDeque<usize>,
    alive: Vec<bool>,
    /// A link broke: a chunk that no remaining peer can give is then not known to be missing.
    lost_a_peer: bool,
    unfinished: usize,
}

struct Shared<T> {
    state: Mutex<State>,
    wake: Notify,
    verify: Verify<T>,
    tx: mpsc::UnboundedSender<Fetched<T>>,
}

enum Take {
    Job(usize, PartialChunk),
    Done,
    Wait,
}

/// A download in progress. Dropping it stops the workers.
pub struct Swarm<T> {
    shared: Arc<Shared<T>>,
    rx: mpsc::UnboundedReceiver<Fetched<T>>,
    remaining: usize,
    _workers: JoinSet<()>,
}

impl<T: Send + 'static> Swarm<T> {
    /// Starts fetching `chunks` (some may be partly received already) from `peers`, with
    /// `per_peer` requests at a time to each. Nothing is started before [`Swarm::allow`].
    pub fn start(
        peers: Vec<Peer>,
        chunks: Vec<PartialChunk>,
        per_peer: usize,
        verify: Verify<T>,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let total = chunks.len();
        let jobs: Vec<Job> = chunks
            .into_iter()
            .map(|partial| Job {
                id: *partial.id(),
                partial: Some(partial),
                tried: vec![false; peers.len()],
                transport_error: false,
                running: Vec::new(),
                started: None,
                finished: false,
            })
            .collect();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                unfinished: jobs.len(),
                jobs,
                next: 0,
                allowed: 0,
                retry: VecDeque::new(),
                alive: vec![true; peers.len()],
                lost_a_peer: false,
            }),
            wake: Notify::new(),
            verify,
            tx,
        });
        shared.settle(&mut shared.state.lock().expect("swarm lock"));
        let mut workers = JoinSet::new();
        for (position, peer) in peers.into_iter().enumerate() {
            for _ in 0..per_peer.max(1) {
                workers.spawn(worker(shared.clone(), position, peer.clone()));
            }
        }
        Self {
            shared,
            rx,
            remaining: total,
            _workers: workers,
        }
    }

    /// Lets the workers start the chunks before position `upto`.
    pub fn allow(&self, upto: usize) {
        let mut state = self.shared.state.lock().expect("swarm lock");
        if upto > state.allowed {
            state.allowed = upto;
            drop(state);
            self.shared.wake.notify_waiters();
        }
    }

    /// The next chunk to end, in no particular order. `None` once all have.
    pub async fn next(&mut self) -> Option<Fetched<T>> {
        if self.remaining == 0 {
            return None;
        }
        let fetched = self.rx.recv().await;
        self.remaining -= 1;
        fetched
    }
}

impl<T> Shared<T> {
    fn take(&self, who: usize) -> Take {
        let mut st = self.state.lock().expect("swarm lock");
        if st.unfinished == 0 || !st.alive[who] {
            return Take::Done;
        }
        let total = st.jobs.len();
        while st.next < total && st.jobs[st.next].finished {
            st.next += 1;
        }
        let from_queue = st
            .retry
            .iter()
            .position(|&j| !st.jobs[j].tried[who] && st.jobs[j].running.is_empty());
        let chosen = if let Some(pos) = from_queue {
            st.retry.remove(pos)
        } else if st.next < st.allowed.min(total) {
            st.next += 1;
            Some(st.next - 1)
        } else if st.next >= total {
            // Nothing new to start: repeat a chunk that is taking long on another peer.
            let now = Instant::now();
            let slow = st.jobs.iter().position(|j| {
                !j.finished
                    && !j.tried[who]
                    && j.running.len() == 1
                    && !j.running.contains(&who)
                    && j.started
                        .is_some_and(|s| now.duration_since(s) >= HEDGE_AFTER)
            });
            if let Some(j) = slow {
                st.jobs[j].partial = Some(PartialChunk::new(st.jobs[j].id));
            }
            slow
        } else {
            None
        };
        let Some(index) = chosen else {
            return Take::Wait;
        };
        let job = &mut st.jobs[index];
        job.running.push(who);
        job.started.get_or_insert_with(Instant::now);
        let partial = job
            .partial
            .take()
            .unwrap_or_else(|| PartialChunk::new(job.id));
        Take::Job(index, partial)
    }

    /// A worker's request ended.
    fn complete(
        &self,
        index: usize,
        who: usize,
        from: DeviceId,
        mut partial: PartialChunk,
        result: Result<bool, NetError>,
    ) {
        let id = *partial.id();
        // The verifier may be slow (it decrypts): not under the lock.
        let mut accepted = None;
        let mut transport_error = false;
        let mut have_not = false;
        match result {
            Ok(true) => {
                let sealed_len = partial.received();
                match partial.clone().into_bytes() {
                    Some(bytes) => match (self.verify)(index, &bytes) {
                        Some(value) => accepted = Some((value, sealed_len)),
                        None => partial = PartialChunk::new(id),
                    },
                    None => partial = PartialChunk::new(id),
                }
            }
            Ok(false) => have_not = true,
            Err(e) => transport_error = is_transient(&e),
        }
        let mut st = self.state.lock().expect("swarm lock");
        let job = &mut st.jobs[index];
        job.running.retain(|&p| p != who);
        if job.finished {
            return; // another peer was faster
        }
        if let Some((value, sealed_len)) = accepted {
            job.finished = true;
            job.running.clear();
            st.retry.retain(|&j| j != index);
            st.unfinished -= 1;
            let _ = self.tx.send(Fetched {
                index,
                outcome: Outcome::Done {
                    value,
                    sealed_len,
                    from,
                },
            });
            drop(st);
            self.wake.notify_waiters();
            return;
        }
        job.tried[who] = true;
        job.transport_error |= transport_error;
        if !have_not && job.partial.is_none() {
            job.partial = Some(partial);
        }
        if transport_error {
            st.alive[who] = false;
            st.lost_a_peer = true;
        }
        if st.jobs[index].running.is_empty() && !st.retry.contains(&index) {
            st.retry.push_back(index);
        }
        self.settle(&mut st);
        drop(st);
        self.wake.notify_waiters();
    }

    /// Ends the chunks that no living peer can serve, and drops from the queue those that
    /// someone is already on.
    fn settle(&self, st: &mut State) {
        let alive = st.alive.clone();
        let lost = st.lost_a_peer;
        let mut ended = Vec::new();
        for (index, job) in st.jobs.iter_mut().enumerate() {
            if job.finished || !job.running.is_empty() {
                continue;
            }
            let servable = (0..alive.len()).any(|p| alive[p] && !job.tried[p]);
            if servable {
                continue;
            }
            job.finished = true;
            let partial = job
                .partial
                .take()
                .unwrap_or_else(|| PartialChunk::new(job.id));
            ended.push((
                index,
                if job.transport_error || lost {
                    Outcome::Interrupted(partial)
                } else {
                    Outcome::Missing
                },
            ));
        }
        for (index, outcome) in ended {
            st.unfinished -= 1;
            st.retry.retain(|&j| j != index);
            let _ = self.tx.send(Fetched { index, outcome });
        }
    }
}

/// An error that can go away on retry, as opposed to a refusal or a lying peer.
fn is_transient(e: &NetError) -> bool {
    matches!(
        e,
        NetError::Connect(_) | NetError::Io(_) | NetError::Timeout
    )
}

async fn worker<T: Send + 'static>(shared: Arc<Shared<T>>, who: usize, peer: Peer) {
    let from = peer.device();
    loop {
        let notified = shared.wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        match shared.take(who) {
            Take::Done => return,
            Take::Wait => {
                let _ = timeout(RECHECK, notified).await;
            }
            Take::Job(index, mut partial) => {
                let result = peer.resume_chunk(&mut partial).await;
                shared.complete(index, who, from, partial, result);
            }
        }
    }
}

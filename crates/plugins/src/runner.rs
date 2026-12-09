use amana_shared_kernel::LockExt;
use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex, OnceLock, Weak,
    },
    time::{Duration, Instant},
};

use amana_node::{FileEvent, Hook, Node};
use serde_json::json;

use crate::{
    protocol::{self, Op, Reply},
    PluginSpec,
};

/// Least time between two starts of a plugin that keeps failing.
const RESTART_AFTER: Duration = Duration::from_secs(5);
/// Files told to a plugin in one batch when it is told about the files that already exist.
const REPLAY_BATCH: usize = 200;
/// Folders the daemon keeps for itself in a space: not part of a plugin's files.
const DAEMON_FOLDERS: [&str; 4] = [".thumbnails", ".sheets", ".index", ".albums"];
static SCRATCH: AtomicU64 = AtomicU64::new(0);

/// A plugin, as a node [`Hook`]. Its program runs on a thread of its own: a slow plugin does not
/// hold the other hooks back.
pub struct ExternalPlugin {
    spec: PluginSpec,
    scratch: PathBuf,
    queue: OnceLock<mpsc::Sender<Vec<FileEvent>>>,
    /// What the plugin wrote itself: its echo is not told back to it.
    own_writes: Arc<Mutex<HashSet<(String, String)>>>,
}

impl ExternalPlugin {
    /// `scratch_root` is a directory where the plugin gets a directory of its own.
    pub fn hook(spec: PluginSpec, scratch_root: &Path) -> Arc<dyn Hook> {
        let n = SCRATCH.fetch_add(1, Ordering::Relaxed);
        Arc::new(Self {
            scratch: scratch_root.join(format!("{}-{n}", spec.name)),
            spec,
            queue: OnceLock::new(),
            own_writes: Arc::default(),
        })
    }

    fn relevant(&self, event: &FileEvent) -> bool {
        let in_scope = |space: &String| self.spec.spaces.contains(space);
        match event {
            FileEvent::Added { space, path } => {
                self.spec.wants("added") && in_scope(space) && !self.is_echo(space, path)
            }
            FileEvent::Removed { space, path } => {
                self.spec.wants("removed") && in_scope(space) && !self.is_echo(space, path)
            }
            FileEvent::Moved { space, .. } => self.spec.wants("moved") && in_scope(space),
            FileEvent::Changed => self.spec.wants("changed"),
        }
    }

    fn is_echo(&self, space: &str, path: &str) -> bool {
        self.own_writes
            .locked()
            .remove(&(space.to_string(), path.to_string()))
    }
}

impl Hook for ExternalPlugin {
    fn name(&self) -> &'static str {
        "external plugin"
    }

    fn handle(&self, node: &Arc<Node>, events: &[FileEvent]) {
        let batch: Vec<FileEvent> = events
            .iter()
            .filter(|e| self.relevant(e))
            .cloned()
            .collect();
        // A plugin that wants its past is started even when nothing it listens to happened yet.
        if batch.is_empty() && !(self.spec.replay && self.queue.get().is_none()) {
            return;
        }
        let queue = self.queue.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            let worker = Worker {
                spec: self.spec.clone(),
                scratch: self.scratch.clone(),
                node: Arc::downgrade(node),
                own_writes: self.own_writes.clone(),
                process: None,
                last_start: None,
                next_id: 0,
                replay: VecDeque::new(),
                first_replay_planned: false,
                replay_marker: None,
            };
            let name = format!("amana-plugin-{}", self.spec.name);
            if let Err(e) = std::thread::Builder::new()
                .name(name)
                .spawn(move || worker.run(rx))
            {
                tracing::warn!("plugin {}: {e}", self.spec.name);
            }
            tx
        });
        let _ = queue.send(batch);
    }
}

struct Process {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Worker {
    spec: PluginSpec,
    scratch: PathBuf,
    node: Weak<Node>,
    own_writes: Arc<Mutex<HashSet<(String, String)>>>,
    process: Option<Process>,
    last_start: Option<Instant>,
    next_id: u64,
    /// Files still to be told to the plugin as `added` (it asked for its past).
    replay: VecDeque<FileEvent>,
    first_replay_planned: bool,
    /// Written once a replay requested by the settings went through to the end.
    replay_marker: Option<PathBuf>,
}

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Vec<FileEvent>>) {
        while let Ok(mut batch) = rx.recv() {
            // What piled up while the plugin was busy goes in the same batch.
            while let Ok(more) = rx.try_recv() {
                batch.extend(more);
            }
            let Some(node) = self.node.upgrade() else {
                return;
            };
            self.plan_first_replay(&node);
            if !batch.is_empty() {
                self.run_batch(&node, &batch);
            }
            self.tell_the_past(&node);
        }
    }

    fn run_batch(&mut self, node: &Arc<Node>, events: &[FileEvent]) -> bool {
        let ok = match self.batch(node, events) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("plugin {}: {e}", self.spec.name);
                self.process = None;
                false
            }
        };
        self.clean();
        ok
    }

    /// With `replay = true`: the first time the plugin runs on this node, it is told about every
    /// file that exists. A marker in the node's state remembers that it was done.
    fn plan_first_replay(&mut self, node: &Arc<Node>) {
        if self.first_replay_planned || !self.spec.replay {
            return;
        }
        self.first_replay_planned = true;
        let marker = node
            .dir()
            .join("state")
            .join(format!("plugin-replay-{}", self.spec.name));
        if marker.exists() {
            return;
        }
        for space in self.spec.spaces.clone() {
            if self.allowed(node, &space, false).is_ok() {
                self.replay.extend(existing_files(node, &space));
            }
        }
        self.replay_marker = Some(marker);
    }

    /// Tells the plugin about the files it asked for, a batch at a time, then notes it if the
    /// settings asked for it. A failure drops the rest: it will be asked again at the next start
    /// (a replay by settings), or by the plugin itself.
    fn tell_the_past(&mut self, node: &Arc<Node>) {
        while !self.replay.is_empty() {
            let n = self.replay.len().min(REPLAY_BATCH);
            let chunk: Vec<FileEvent> = self.replay.drain(..n).collect();
            if !self.run_batch(node, &chunk) {
                self.replay.clear();
                self.replay_marker = None;
                return;
            }
        }
        if let Some(marker) = self.replay_marker.take() {
            if let Some(dir) = marker.parent() {
                let _ = fs::create_dir_all(dir);
            }
            let _ = fs::write(&marker, b"done\n");
        }
    }

    fn start(&mut self) -> Result<(), String> {
        if let Some(last) = self.last_start {
            if last.elapsed() < RESTART_AFTER {
                return Err("restarting too fast: this batch is dropped".into());
            }
        }
        self.last_start = Some(Instant::now());
        fs::create_dir_all(&self.scratch).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.scratch, fs::Permissions::from_mode(0o700));
        }
        let (program, args) = self
            .spec
            .command
            .split_first()
            .expect("checked when loaded");
        let mut child = Command::new(program)
            .args(args)
            .current_dir(&self.scratch)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", &self.scratch)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("cannot start {program}: {e}"))?;
        let stdout = child.stdout.take().expect("piped");
        let mut stdin = child.stdin.take().expect("piped");
        // Bounded both ways: a plugin that floods or sends a line without end only stops itself.
        let (tx, lines) = mpsc::sync_channel(64);
        std::thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            while let Some(line) = read_line(&mut stdout, MAX_LINE) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let hello = protocol::hello(&self.spec.name, &self.scratch.to_string_lossy());
        writeln!(stdin, "{hello}").map_err(|e| e.to_string())?;
        self.process = Some(Process {
            child,
            stdin,
            lines,
        });
        // A program that just (re)started knows nothing of what happened before.
        Ok(())
    }

    /// Sends a batch and serves the plugin's requests until it says it is done.
    fn batch(&mut self, node: &Arc<Node>, events: &[FileEvent]) -> Result<(), String> {
        let fresh = self.process.is_none();
        if fresh {
            self.start()?;
        }
        let mut events = events.to_vec();
        if fresh && self.spec.wants("changed") && !events.contains(&FileEvent::Changed) {
            events.insert(0, FileEvent::Changed);
        }
        self.next_id += 1;
        let id = self.next_id;
        let line = protocol::batch(id, &events);
        let timeout = Duration::from_secs(self.spec.timeout_secs);
        let deadline = Instant::now() + timeout;
        {
            let process = self.process.as_mut().expect("started");
            writeln!(process.stdin, "{line}").map_err(|e| format!("the plugin is gone: {e}"))?;
        }
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let process = self.process.as_mut().expect("started");
            let line = process.lines.recv_timeout(left).map_err(|e| match e {
                mpsc::RecvTimeoutError::Timeout => format!("no answer in {timeout:?}: stopped"),
                mpsc::RecvTimeoutError::Disconnected => "the plugin exited".to_string(),
            })?;
            let op: Op = match serde_json::from_str(&line) {
                Ok(op) => op,
                Err(e) => {
                    tracing::warn!("plugin {}: not understood ({e}): {line}", self.spec.name);
                    continue;
                }
            };
            if let Op::Done { id: done } = op {
                if done == id {
                    return Ok(());
                }
                continue;
            }
            if let Op::Replay { space, req } = op {
                let result = self.allowed(node, &space, false).map(|()| {
                    let files = existing_files(node, &space);
                    let count = files.len();
                    self.replay.extend(files);
                    json!({"files": count})
                });
                if let Some(req) = req {
                    let reply = match result {
                        Ok(body) => Reply::ok(req, body),
                        Err(e) => Reply::err(req, e),
                    };
                    let process = self.process.as_mut().expect("started");
                    writeln!(process.stdin, "{}", reply.line())
                        .map_err(|e| format!("the plugin is gone: {e}"))?;
                }
                continue;
            }
            if let Some((req, reply)) = self.serve(node, op) {
                let process = self.process.as_mut().expect("started");
                let text = reply.line();
                let _ = req;
                writeln!(process.stdin, "{text}")
                    .map_err(|e| format!("the plugin is gone: {e}"))?;
            }
        }
    }

    fn allowed(&self, node: &Node, space: &str, write: bool) -> Result<(), String> {
        if !self.spec.spaces.iter().any(|s| s == space) {
            return Err(format!("space `{space}` is not one of this plugin's"));
        }
        let summary = node.spaces().into_iter().find(|s| s.name == space);
        match summary {
            None => Err(format!("unknown space `{space}`")),
            Some(s) if write && !s.owned => Err(format!("space `{space}` is read-only here")),
            Some(_) => Ok(()),
        }
    }

    /// Runs one request. Gives the request number and the reply, if one was asked for.
    fn serve(&self, node: &Arc<Node>, op: Op) -> Option<(u64, Reply)> {
        match op {
            Op::Done { .. } | Op::Replay { .. } => None,
            Op::List { space, path, req } => {
                let result = self
                    .allowed(node, &space, false)
                    .and_then(|()| node.list_detailed(&space, &path).map_err(|e| e.to_string()))
                    .map(|entries| {
                        let entries: Vec<_> = entries
                            .into_iter()
                            .map(|e| {
                                json!({"name": e.name, "dir": e.is_dir, "size": e.size,
                                       "modified": e.modified, "content_hash": e.content_hash})
                            })
                            .collect();
                        json!({"entries": entries})
                    });
                answer(req, result)
            }
            Op::Read { space, path, req } => {
                let result = self.allowed(node, &space, false).and_then(|()| {
                    let n = SCRATCH.fetch_add(1, Ordering::Relaxed);
                    let target = self.scratch.join(format!("read-{n}"));
                    let mut file = fs::File::create(&target).map_err(|e| e.to_string())?;
                    node.read_file(&space, &path, &mut file)
                        .map_err(|e| e.to_string())?;
                    Ok(json!({"file": target.to_string_lossy()}))
                });
                answer(req, result)
            }
            Op::Write {
                space,
                path,
                from,
                req,
            } => {
                let result = self.allowed(node, &space, true).and_then(|()| {
                    let source = self.inside_scratch(&from)?;
                    let file = fs::File::open(source).map_err(|e| e.to_string())?;
                    self.own_writes
                        .locked()
                        .insert((space.clone(), path.clone()));
                    node.add_file(&space, &path, file)
                        .map_err(|e| e.to_string())?;
                    Ok(json!({}))
                });
                answer(req, result)
            }
            Op::Remove { space, path, req } => {
                let result = self.allowed(node, &space, true).and_then(|()| {
                    self.own_writes
                        .locked()
                        .insert((space.clone(), path.clone()));
                    node.remove(&space, &path).map_err(|e| e.to_string())?;
                    Ok(json!({}))
                });
                answer(req, result)
            }
        }
    }

    /// The file named `from`, if it is really inside the scratch directory (symbolic links and
    /// `..` included).
    fn inside_scratch(&self, from: &str) -> Result<PathBuf, String> {
        let root = fs::canonicalize(&self.scratch).map_err(|e| e.to_string())?;
        let file = fs::canonicalize(from).map_err(|e| format!("{from}: {e}"))?;
        if file.starts_with(&root) && file.is_file() {
            Ok(file)
        } else {
            Err("a file to write must be in the scratch directory".into())
        }
    }

    /// Empties the scratch directory between two batches.
    fn clean(&self) {
        if let Ok(entries) = fs::read_dir(&self.scratch) {
            for entry in entries.flatten() {
                let path = entry.path();
                let _ = if path.is_dir() {
                    fs::remove_dir_all(path)
                } else {
                    fs::remove_file(path)
                };
            }
        }
    }
}

fn answer(req: Option<u64>, result: Result<serde_json::Value, String>) -> Option<(u64, Reply)> {
    let req = req?;
    Some((
        req,
        match result {
            Ok(body) => Reply::ok(req, body),
            Err(message) => Reply::err(req, message),
        },
    ))
}

/// The longest line a plugin may send (the reply to a read carries a whole file, in base64).
const MAX_LINE: usize = 64 * 1024 * 1024;

/// The next line, `None` at the end of the output, on a read error, or when the line is longer
/// than `max` bytes (the plugin is then cut off: its channel closes like a plugin that exited).
fn read_line(reader: &mut impl std::io::BufRead, max: usize) -> Option<String> {
    use std::io::Read;
    let mut line = Vec::new();
    let n = reader
        .take(max as u64 + 1)
        .read_until(b'\n', &mut line)
        .ok()?;
    if n == 0 || (line.len() > max && line.last() != Some(&b'\n')) {
        return None;
    }
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    Some(String::from_utf8_lossy(&line).into_owned())
}

/// Every file now in the space, as `added` events (the daemon's own folders left out).
fn existing_files(node: &Node, space: &str) -> Vec<FileEvent> {
    fn walk(node: &Node, space: &str, dir: &str, out: &mut Vec<FileEvent>) {
        let Ok(entries) = node.list_detailed(space, dir) else {
            return;
        };
        for entry in entries {
            let path = if dir.is_empty() {
                entry.name.clone()
            } else {
                format!("{dir}/{}", entry.name)
            };
            if entry.is_dir {
                if !(dir.is_empty() && DAEMON_FOLDERS.contains(&entry.name.as_str())) {
                    walk(node, space, &path, out);
                }
            } else {
                out.push(FileEvent::Added {
                    space: space.to_string(),
                    path,
                });
            }
        }
    }
    let mut out = Vec::new();
    walk(node, space, "", &mut out);
    out
}

#[cfg(test)]
mod line_tests {
    use super::read_line;

    #[test]
    fn lines_are_read_one_by_one_and_a_line_without_end_is_refused() {
        let mut ok = std::io::Cursor::new(b"one\r\ntwo\nlast".to_vec());
        assert_eq!(read_line(&mut ok, 16).as_deref(), Some("one"));
        assert_eq!(read_line(&mut ok, 16).as_deref(), Some("two"));
        assert_eq!(read_line(&mut ok, 16).as_deref(), Some("last"));
        assert_eq!(read_line(&mut ok, 16), None);
        let mut long = std::io::Cursor::new(vec![b'x'; 100]);
        assert_eq!(
            read_line(&mut long, 16),
            None,
            "no newline within the limit"
        );
    }
}

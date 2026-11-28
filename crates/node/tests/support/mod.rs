//! Helpers shared by the node integration tests: members on the loopback interface,
//! pseudo-random data, chunk file walking, admission into a community.
#![allow(dead_code)] // each test binary only uses part of it

use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use amana_node::{KdfParams, NetOptions, Node, NodeError};
use tempfile::TempDir;
use tokio::runtime::Runtime;

pub const PASS: &str = "correct horse battery";

/// A full node in a temporary directory, network started on the loopback interface, with no
/// automatic sync and no port mapping (the tests do not bother the router).
pub struct Member {
    pub node: Arc<Node>,
    pub _dir: TempDir,
}

impl Member {
    pub fn new(rt: &Runtime) -> Self {
        Self::with_options(rt, |_| {})
    }

    /// Like `new`, adjusting the network options.
    pub fn with_options(rt: &Runtime, tweak: impl FnOnce(&mut NetOptions)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        let node = Arc::new(node);
        let listen: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let mut options = NetOptions {
            listen: vec![listen],
            auto_sync: false,
            portmap: false,
            ..NetOptions::default()
        };
        tweak(&mut options);
        node.start_network(rt.handle().clone(), options).unwrap();
        Self { node, _dir: dir }
    }

    pub fn ticket(&self) -> String {
        self.node.net_info().unwrap().ticket
    }

    pub fn fingerprint(&self) -> String {
        self.node.identity_info().unwrap().fingerprint
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        self.node.stop_network();
    }
}

/// Alice founded "Family"; `other` joins it (invitation, request, admission, acceptance).
pub fn admit(alice: &Member, other: &Member) {
    let invite = alice.node.community_invite("Family", 3600).unwrap();
    let started = other.node.community_join(&invite.token).unwrap();
    let welcome = alice
        .node
        .community_admit("Family", &started.token, &other.fingerprint())
        .unwrap();
    other.node.community_accept(&welcome.token).unwrap();
}

/// Incompressible, reproducible pseudo-random data (the seed is even or odd: two seeds `2k`
/// and `2k+1` give the same bytes).
pub fn random(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E3779B97F4A7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// Reads a file of a space into memory.
pub fn read(node: &Node, space: &str, path: &str) -> Result<Vec<u8>, NodeError> {
    let mut out = Vec::new();
    node.read_file(space, path, &mut out)?;
    Ok(out)
}

/// All files under `dir`, sorted, skipping `tmp` directories and (if `skip_packs`) `packs`.
pub fn files_under(dir: &Path, skip_packs: bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, skip_packs: bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name == "tmp" || (skip_packs && name == "packs") {
                    continue;
                }
                walk(&p, skip_packs, out);
            } else {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, skip_packs, &mut out);
    out.sort();
    out
}

/// Loose chunk files in a node's local storage.
pub fn local_chunks(node: &Node) -> Vec<PathBuf> {
    files_under(&node.dir().join("chunks"), true)
}

/// Loose chunk files hosted by a node for others.
pub fn hosted_chunks(node: &Node) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(owners) = fs::read_dir(node.dir().join("hosted")) {
        for o in owners.flatten() {
            out.extend(files_under(&o.path().join("chunks"), true));
        }
    }
    out.sort();
    out
}

/// Flips a bit in the middle of a file.
pub fn flip_a_bit(path: &Path) {
    let mut bytes = fs::read(path).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x10;
    fs::write(path, bytes).unwrap();
}

/// Ages loose chunks by more than two hours (beyond the grace periods).
pub fn age_chunks(dir: &Path) {
    let past = SystemTime::now() - Duration::from_secs(2 * 3600);
    for p in files_under(dir, true) {
        fs::OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(past)
            .unwrap();
    }
}

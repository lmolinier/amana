//! What a person corrects in an index: "these two faces are the same person", "this one is
//! not", "this is where the picture was taken".
//!
//! A model gets things wrong and sometimes the person knows better; their word must survive
//! the next time the index is made again. So a correction is never an edit of the records: it is
//! a fact of its own, kept next to them, that every later reading and every later pass takes
//! into account. Each one is a small file of its own, `.index/_user/<kind>/<id>.json`, so two
//! devices correcting at the same time never overwrite each other, and undoing one is removing
//! its file.
//!
//! What the operations (`op`) and their arguments mean is for the indexer of that kind to say.

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use amana_node::{Node, NodeError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::store::DIR;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Correction {
    /// Sorts by time, and tells two apart.
    pub id: String,
    /// Milliseconds since 1970.
    pub at: u64,
    pub op: String,
    #[serde(default)]
    pub args: Value,
}

fn folder(kind: &str) -> String {
    format!("{DIR}/_user/{kind}")
}

fn new_id(at: u64) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let salt = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(
        "{at:013}-{:08x}",
        salt ^ n.rotate_left(16) ^ std::process::id()
    )
}

/// Records a correction; returns its id.
pub fn add(
    node: &Node,
    space: &str,
    kind: &str,
    op: &str,
    args: Value,
) -> Result<String, NodeError> {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let c = Correction {
        id: new_id(at),
        at,
        op: op.to_string(),
        args,
    };
    let json = serde_json::to_vec(&c).unwrap_or_default();
    node.add_file(
        space,
        &format!("{}/{}.json", folder(kind), c.id),
        json.as_slice(),
    )?;
    Ok(c.id)
}

/// The corrections of a kind, oldest first: the order they have to be applied in.
pub fn list(node: &Node, space: &str, kind: &str) -> Vec<Correction> {
    let dir = folder(kind);
    let mut out = Vec::new();
    for entry in node.list_detailed(space, &dir).unwrap_or_default() {
        if entry.is_dir || !entry.name.ends_with(".json") {
            continue;
        }
        let mut bytes = Vec::new();
        if node
            .read_file(space, &format!("{dir}/{}", entry.name), &mut bytes)
            .is_ok()
        {
            if let Ok(c) = serde_json::from_slice::<Correction>(&bytes) {
                out.push(c);
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Undoes a correction.
pub fn remove(node: &Node, space: &str, kind: &str, id: &str) -> Result<(), NodeError> {
    node.remove(space, &format!("{}/{id}.json", folder(kind)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_sort_by_time() {
        let a = new_id(5);
        let b = new_id(5);
        assert_ne!(a, b);
        assert!(new_id(5) < new_id(6));
    }
}

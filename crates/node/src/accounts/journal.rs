//! Small append-only logs (events, daily usage) kept as JSON lines in a private file.
//!
//! Best effort by design: failing to keep a log must never break what is being logged.

use std::{collections::VecDeque, fs, path::Path};

use serde::Serialize;

/// Appends one JSON line to a private file. Best effort: a failure to keep the log must not
/// break what is being logged.
pub(super) fn append_line<T: Serialize>(path: &Path, value: &T) {
    use std::io::Write;
    let Ok(mut line) = serde_json::to_vec(value) else {
        return;
    };
    line.push(b'\n');
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let _ = options.open(path).and_then(|mut f| f.write_all(&line));
}

/// The last `keep` lines of a JSON-lines file (unreadable lines are skipped). A file that grew
/// well beyond what is kept is rewritten with only those.
pub(super) fn load_lines<T: serde::de::DeserializeOwned + Serialize>(
    path: &Path,
    keep: usize,
) -> VecDeque<T> {
    let Ok(text) = fs::read_to_string(path) else {
        return VecDeque::new();
    };
    let all: Vec<T> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let skip = all.len().saturating_sub(keep);
    let kept: VecDeque<T> = all.into_iter().skip(skip).collect();
    if skip > 4 * keep {
        let body: Vec<u8> = kept
            .iter()
            .filter_map(|v| serde_json::to_vec(v).ok())
            .flat_map(|mut v| {
                v.push(b'\n');
                v
            })
            .collect();
        let _ = amana_store_fs::private::write_atomic_private(path, &body);
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_keeps_its_tail_and_is_compacted_when_it_grows_too_much() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        for n in 0..50u64 {
            append_line(&path, &n);
        }
        fs::write(
            &path,
            format!("{}garbage\n", fs::read_to_string(&path).unwrap()),
        )
        .unwrap();
        let kept: VecDeque<u64> = load_lines(&path, 3);
        assert_eq!(kept, [47, 48, 49], "unreadable lines are skipped");
        // Far beyond what is kept: rewritten.
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 3);
        assert!(load_lines::<u64>(&dir.path().join("none"), 3).is_empty());
    }
}

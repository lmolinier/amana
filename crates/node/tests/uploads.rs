//! An upload that stalls must not hold up the other writers, nor lose its chunks to a collection.

use std::{
    io::Read,
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

use amana_node::{KdfParams, Node};

/// A source that gives a few bytes, then waits for the signal (a client that stops talking).
struct Stalled {
    started: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
    sent: bool,
}

impl Read for Stalled {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.sent {
            self.sent = true;
            let _ = self.started.send(());
            let n = buf.len().min(1000);
            buf[..n].fill(7);
            return Ok(n);
        }
        // Waits for the signal, then ends the stream.
        let _ = self.release.recv();
        Ok(0)
    }
}

#[test]
fn a_stalled_upload_does_not_block_the_other_writers_and_keeps_its_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        dir.path(),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    let node = Arc::new(node);
    node.create_space("docs").unwrap();

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let slow = {
        let node = node.clone();
        thread::spawn(move || {
            let source = Stalled {
                started: started_tx,
                release: release_rx,
                sent: false,
            };
            node.add_file("docs", "slow.bin", source).unwrap();
        })
    };
    started_rx.recv_timeout(Duration::from_secs(10)).unwrap();

    // The slow upload is in progress: the others go through, quickly.
    let began = Instant::now();
    node.add_file("docs", "fast.txt", &b"hello"[..]).unwrap();
    node.make_dir("docs", "folder").unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "writers held up: {:?}",
        began.elapsed()
    );
    assert!(!slow.is_finished());

    // A collection waits for the upload (it would delete its chunks, which no version refers to
    // yet); once it is over, nothing is lost.
    let collector = {
        let node = node.clone();
        thread::spawn(move || node.gc_now(Default::default()).unwrap())
    };
    thread::sleep(Duration::from_millis(300));
    assert!(
        !collector.is_finished(),
        "the collection did not wait for the upload"
    );
    release_tx.send(()).unwrap();
    slow.join().unwrap();
    collector.join().unwrap();

    let mut out = Vec::new();
    node.read_file("docs", "slow.bin", &mut out).unwrap();
    assert_eq!(out, vec![7u8; 1000]);
    let mut out = Vec::new();
    node.read_file("docs", "fast.txt", &mut out).unwrap();
    assert_eq!(out, b"hello");
}

fn node_with_docs() -> (tempfile::TempDir, Node) {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        dir.path(),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    node.create_space("docs").unwrap();
    (dir, node)
}

#[test]
fn files_uploaded_together_make_one_version() {
    let (_dir, node) = node_with_docs();
    let mut body = Vec::new();
    body.extend_from_slice(&[1u8; 5000]);
    body.extend_from_slice(&[2u8; 3]);
    body.extend_from_slice(&[3u8; 700]);
    let files = vec![
        ("a/one.jpg".to_string(), 5000),
        ("a/two.jpg".to_string(), 3),
        ("b/three.jpg".to_string(), 700),
    ];
    let summaries = node
        .add_files_from("docs", files, &mut body.as_slice())
        .unwrap();
    assert_eq!(
        summaries.iter().map(|s| s.size).collect::<Vec<_>>(),
        [5000, 3, 700]
    );
    assert_eq!(node.history("docs").unwrap().len(), 1, "one version");

    let mut out = Vec::new();
    node.read_file("docs", "a/two.jpg", &mut out).unwrap();
    assert_eq!(out, [2u8; 3]);
    let mut out = Vec::new();
    node.read_file("docs", "b/three.jpg", &mut out).unwrap();
    assert_eq!(out, [3u8; 700]);
}

#[test]
fn a_batch_that_ends_early_publishes_nothing() {
    let (_dir, node) = node_with_docs();
    let body = [9u8; 100];
    let files = vec![("a.bin".to_string(), 60), ("b.bin".to_string(), 60)];
    let error = node
        .add_files_from("docs", files, &mut body.as_slice())
        .unwrap_err();
    assert!(error.to_string().contains("b.bin"), "{error}");
    assert!(node.history("docs").unwrap().is_empty(), "no version");
    assert!(node.read_file("docs", "a.bin", &mut Vec::new()).is_err());
}

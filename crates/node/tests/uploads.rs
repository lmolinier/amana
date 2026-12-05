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

//! Rate limits and pauses, over real connections.

mod common;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use amana_net::{ErrorKind, Limits, NetError, Network, Peer, Rate};
use amana_storage::{ChunkId, ChunkStore};
use common::{blob, FakeNode};

const MIB: usize = 1024 * 1024;

struct Duo {
    alice: Arc<FakeNode>,
    net_a: Network,
    net_b: Network,
    bob_to_alice: Peer,
}

async fn duo() -> Duo {
    let alice = FakeNode::with_quota(256 * MIB as u64);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let (net_a, net_b) = (alice.start().await, bob.start().await);
    let bob_to_alice = net_b.connect(net_a.addr()).await.unwrap();
    Duo {
        alice,
        net_a,
        net_b,
        bob_to_alice,
    }
}

impl Duo {
    async fn shutdown(self) {
        self.net_a.shutdown().await;
        self.net_b.shutdown().await;
    }
}

fn limited(up: Option<u64>, down: Option<u64>) -> Limits {
    let r = |v: Option<u64>| v.map_or(Rate::Unlimited, Rate::Limited);
    Limits {
        up: r(up),
        down: r(down),
    }
}

fn assert_between(took: Duration, lo: f64, hi: f64, what: &str) {
    let s = took.as_secs_f64();
    assert!(
        (lo..=hi).contains(&s),
        "{what}: {s:.2} s (expected {lo}-{hi} s)"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_limit_slows_what_a_node_serves() {
    let d = duo().await;
    d.net_a.bandwidth().set(limited(Some(MIB as u64), None)); // Alice sends at 1 MiB/s
    let data = blob(3 * MIB, 1);
    let id = d.alice.chunks.put_bytes(&data).unwrap();
    let t = Instant::now();
    let got = d.bob_to_alice.get_chunk(&id).await.unwrap().unwrap();
    assert_eq!(got, data);
    assert_between(t.elapsed(), 2.4, 5.0, "3 MiB at 1 MiB/s upstream");
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn download_limit_slows_what_a_node_receives() {
    let d = duo().await;
    d.net_b.bandwidth().set(limited(None, Some(MIB as u64))); // Bob receives at 1 MiB/s
    let data = blob(3 * MIB, 2);
    let id = d.alice.chunks.put_bytes(&data).unwrap();
    let t = Instant::now();
    assert_eq!(d.bob_to_alice.get_chunk(&id).await.unwrap().unwrap(), data);
    assert_between(t.elapsed(), 2.4, 5.0, "3 MiB at 1 MiB/s downstream");
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn limits_apply_to_uploads_in_both_roles() {
    let d = duo().await;
    // Bob uploads to Alice: limited by Bob's sending...
    d.net_b.bandwidth().set(limited(Some(MIB as u64), None));
    let up = blob(3 * MIB, 3);
    let id = ChunkId::of(&up);
    let t = Instant::now();
    d.bob_to_alice.put_chunk(id, &up).await.unwrap();
    assert_between(t.elapsed(), 2.4, 5.0, "upload at 1 MiB/s");
    d.net_b.bandwidth().set(Limits::UNLIMITED);
    // ...or by Alice's receiving.
    let up2 = blob(3 * MIB, 4);
    d.net_a.bandwidth().set(limited(None, Some(MIB as u64)));
    let t = Instant::now();
    d.bob_to_alice
        .put_chunk(ChunkId::of(&up2), &up2)
        .await
        .unwrap();
    assert_between(t.elapsed(), 2.4, 5.0, "received upload at 1 MiB/s");
    assert_eq!(d.alice.chunks.get(&id).unwrap(), up);
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn limit_is_shared_by_all_connections() {
    let alice = FakeNode::with_quota(64 * MIB as u64);
    let (bob, carol) = (FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob, &carol]);
    let net_a = alice.start().await;
    let (net_b, net_c) = (bob.start().await, carol.start().await);
    net_a.bandwidth().set(limited(Some(MIB as u64), None));
    let (pb, pc) = (
        net_b.connect(net_a.addr()).await.unwrap(),
        net_c.connect(net_a.addr()).await.unwrap(),
    );
    let data = blob(MIB + MIB / 2, 5);
    let id = alice.chunks.put_bytes(&data).unwrap();
    let t = Instant::now();
    let (x, y) = tokio::join!(pb.get_chunk(&id), pc.get_chunk(&id));
    assert_eq!(x.unwrap().unwrap(), data);
    assert_eq!(y.unwrap().unwrap(), data);
    // 3 MiB in total for 1 MiB/s shared: ~2.75 s, not 1.5 s.
    assert_between(t.elapsed(), 2.3, 5.5, "two clients, 1 MiB/s in total");
    for n in [net_a, net_b, net_c] {
        n.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn limit_change_applies_to_a_transfer_in_progress() {
    let d = duo().await;
    d.net_b.bandwidth().set(limited(None, Some(256 * 1024))); // 4 MiB: ~16 s
    let data = blob(4 * MIB, 6);
    let id = d.alice.chunks.put_bytes(&data).unwrap();
    let bandwidth = d.net_b.bandwidth().clone();
    let t = Instant::now();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        bandwidth.set(Limits::UNLIMITED);
    });
    assert_eq!(d.bob_to_alice.get_chunk(&id).await.unwrap().unwrap(), data);
    assert_between(t.elapsed(), 1.5, 8.0, "limit lifted mid-transfer");
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn control_messages_are_not_throttled() {
    let d = duo().await;
    d.net_a.bandwidth().set(limited(Some(1024), Some(1024))); // 1 KiB/s: next to nothing
    let t = Instant::now();
    for _ in 0..20 {
        d.bob_to_alice.have_chunks(&[]).await.unwrap();
    }
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_directions_refuse_data_and_resume() {
    let d = duo().await;
    let data = blob(MIB, 7);
    let id = d.alice.chunks.put_bytes(&data).unwrap();

    // Alice no longer sends: she answers "busy", but remains reachable.
    d.net_a.bandwidth().set(Limits {
        up: Rate::Paused,
        down: Rate::Unlimited,
    });
    let err = d.bob_to_alice.get_chunk(&id).await.unwrap_err();
    assert!(
        matches!(
            err,
            NetError::Remote {
                kind: ErrorKind::Busy,
                ..
            }
        ),
        "{err:?}"
    );
    d.bob_to_alice
        .have_chunks(&[id])
        .await
        .expect("control messages still go through");

    // Alice no longer receives.
    d.net_a.bandwidth().set(Limits {
        up: Rate::Unlimited,
        down: Rate::Paused,
    });
    let up = blob(MIB, 8);
    let err = d
        .bob_to_alice
        .put_chunk(ChunkId::of(&up), &up)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            NetError::Remote {
                kind: ErrorKind::Busy,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(
        d.bob_to_alice.get_chunk(&id).await.unwrap().is_some(),
        "sending is still allowed"
    );

    // Bob suspends his own sending: local refusal, without touching the network.
    d.net_b.bandwidth().set(Limits {
        up: Rate::Paused,
        down: Rate::Paused,
    });
    d.net_a.bandwidth().set(Limits::UNLIMITED);
    let err = d.bob_to_alice.get_chunk(&id).await.unwrap_err();
    assert!(
        matches!(
            err,
            NetError::Remote {
                kind: ErrorKind::Busy,
                ..
            }
        ),
        "{err:?}"
    );

    // Everything resumes.
    d.net_b.bandwidth().set(Limits::UNLIMITED);
    assert_eq!(d.bob_to_alice.get_chunk(&id).await.unwrap().unwrap(), data);
    d.bob_to_alice
        .put_chunk(ChunkId::of(&up), &up)
        .await
        .unwrap();
    d.shutdown().await;
}

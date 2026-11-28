//! The network under bad conditions: loss, latency, low throughput, outages.
//!
//! Each test routes real nodes through a [`Proxy`] that degrades UDP traffic.
//!
//! **The simulator cannot be bypassed.** iroh discovers direct paths in parallel and uses them
//! as soon as it knows one, including after a reconnection. Here the server listens on IPv4
//! only and the client on IPv6 only: they can only reach each other through the simulator's
//! bridge (`Proxy::bridge`). A safeguard also checks, afterwards, that the transfer's bytes
//! really went through it.

mod common;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use amana_net::{EndpointAddr, NetError, Network, PartialChunk, Timeouts};
use amana_netsim::{Conditions, Proxy};
use amana_storage::{ChunkId, ChunkStore};
use common::{blob, FakeNode};

/// A bridge in front of `server`, and the address to give the client to go through it.
async fn via_proxy(server: &Network, conditions: Conditions, seed: u64) -> (Proxy, EndpointAddr) {
    let real = server.addr();
    let target = *real
        .ip_addrs()
        .find(|a| a.ip().is_loopback())
        .expect("local address");
    let proxy = Proxy::bridge(target, conditions, seed).await.unwrap();
    let addr = EndpointAddr::new(real.id).with_ip_addr(proxy.addr());
    (proxy, addr)
}

fn assert_through_proxy_since(proxy: &Proxy, before: u64, useful: usize) {
    let seen = (proxy.stats().bytes - before) as usize;
    assert!(
        seen >= useful,
        "invalid test bench: {seen} bytes went through the simulator since the reconnection (expected >= {useful})"
    );
    // And not much more: a resume does not retransfer the beginning.
    assert!(
        seen < useful + useful / 2 + 512 * 1024,
        "{seen} bytes exchanged for {useful} useful: the resume retransferred what it already had"
    );
}

fn assert_through_proxy(proxy: &Proxy, at_least: usize) {
    let seen = proxy.stats().bytes as usize;
    assert!(
        seen >= at_least,
        "invalid test bench: only {seen} bytes went through the simulator (expected >= {at_least}); the traffic bypassed it"
    );
}

/// Short timeouts: a cut connection is declared dead in 4 s instead of 30.
fn quick_death() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(8),
        handshake: Duration::from_secs(8),
        stall: Duration::from_secs(10),
        idle: Duration::from_secs(4),
        keep_alive: Duration::from_secs(1),
    }
}

struct Pair {
    alice: Arc<FakeNode>,
    net_a: Network,
    net_b: Network,
}

async fn pair_with(timeouts: Timeouts) -> Pair {
    let alice = FakeNode::with_quota(256 * 1024 * 1024);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    // Alice (server) on IPv4, Bob (client) on IPv6: only the bridge connects them.
    let (net_a, net_b) = (
        alice.start_with(timeouts).await,
        bob.start_v6(timeouts).await,
    );
    Pair {
        alice,
        net_a,
        net_b,
    }
}

impl Pair {
    async fn shutdown(self) {
        self.net_a.shutdown().await;
        self.net_b.shutdown().await;
    }
}

/// Downloads then uploads `size` bytes through `conditions`. Returns the durations.
async fn round_trip_under(conditions: Conditions, size: usize, seed: u64) -> (Duration, Duration) {
    let p = pair_with(Timeouts::default()).await;
    let (proxy, addr) = via_proxy(&p.net_a, conditions, seed).await;
    let peer = p.net_b.connect(addr).await.expect("connection");

    let down = blob(size, seed);
    let down_id = p.alice.chunks.put_bytes(&down).unwrap();
    let t = Instant::now();
    let got = peer.get_chunk(&down_id).await.expect("download");
    let down_time = t.elapsed();
    assert_eq!(got.as_deref(), Some(down.as_slice()));

    let up = blob(size, seed + 1);
    let up_id = ChunkId::of(&up);
    let t = Instant::now();
    peer.put_chunk(up_id, &up).await.expect("upload");
    let up_time = t.elapsed();
    assert_eq!(p.alice.chunks.get(&up_id).unwrap(), up);
    assert_through_proxy(&proxy, 2 * size);
    p.shutdown().await;
    (down_time, up_time)
}

// ----- Continuous degradations --------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn survives_packet_loss() {
    for loss in [0.05, 0.20, 0.30] {
        let (down, up) = round_trip_under(Conditions::perfect().loss(loss), 512 * 1024, 7).await;
        eprintln!(
            "loss {:>2.0} % in each direction, 512 KiB: down {down:?}, up {up:?}",
            loss * 100.0
        );
        assert!(down < Duration::from_secs(90) && up < Duration::from_secs(90));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_high_latency_and_jitter() {
    let conditions = Conditions::perfect()
        .latency(Duration::from_millis(250))
        .jitter(Duration::from_millis(100));
    let (down, up) = round_trip_under(conditions, 1024 * 1024, 11).await;
    eprintln!("latency 250 ms + jitter 100 ms, 1 MiB: down {down:?}, up {up:?}");
    assert!(down < Duration::from_secs(60) && up < Duration::from_secs(60));
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_a_slow_link() {
    // 256 KiB/s per direction, i.e. about 2 Mbit/s.
    let conditions = Conditions::perfect()
        .bandwidth(256 * 1024)
        .queue_limit(Duration::from_secs(1))
        .latency(Duration::from_millis(40));
    let (down, up) = round_trip_under(conditions, 1024 * 1024, 13).await;
    eprintln!("throughput 256 KiB/s, 1 MiB: down {down:?}, up {up:?}");
    // The theoretical minimum is 4 s: we should not be far off.
    assert!(down < Duration::from_secs(20) && up < Duration::from_secs(20));
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_everything_at_once() {
    let conditions = Conditions::perfect()
        .loss(0.10)
        .latency(Duration::from_millis(80))
        .jitter(Duration::from_millis(60))
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1))
        .duplicate(0.05)
        .corrupt(0.02);
    let (down, up) = round_trip_under(conditions, 256 * 1024, 17).await;
    eprintln!("everything at once (10 % loss, 320 ms RTT, 512 KiB/s, duplicates, corruption), 256 KiB: down {down:?}, up {up:?}");
    assert!(down < Duration::from_secs(90) && up < Duration::from_secs(90));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_very_slow_but_steady_link_does_not_time_out() {
    // 48 KiB/s with stall timeouts of 4 s: 1 MiB takes more than 20 s, well beyond any global
    // timeout of 4 s, but bytes keep arriving continuously.
    let timeouts = Timeouts {
        stall: Duration::from_secs(4),
        ..Timeouts::default()
    };
    let p = pair_with(timeouts).await;
    let conditions = Conditions::perfect()
        .bandwidth(48 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr) = via_proxy(&p.net_a, conditions, 23).await;
    let peer = p.net_b.connect(addr).await.unwrap();
    let data = blob(1024 * 1024, 23);
    let id = p.alice.chunks.put_bytes(&data).unwrap();
    let started = Instant::now();
    let got = peer
        .get_chunk(&id)
        .await
        .expect("a slow but alive link must not fail");
    let took = started.elapsed();
    eprintln!("1 MiB at 48 KiB/s with a 4 s tolerance: {took:?}");
    assert!(
        took > Duration::from_secs(15),
        "the test bench must have slowed the transfer"
    );
    assert_eq!(got.unwrap(), data);
    assert_through_proxy(&proxy, data.len());
    p.shutdown().await;
}

// ----- Outages ------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_short_partition_during_a_transfer_is_ridden_out() {
    let p = pair_with(Timeouts::default()).await;
    // 512 KiB/s: 4 MiB take about 8 s; a 4 s outage lands mid-transfer.
    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr) = via_proxy(&p.net_a, conditions, 19).await;
    let peer = p.net_b.connect(addr).await.unwrap();
    let data = blob(4 * 1024 * 1024, 19);
    let id = p.alice.chunks.put_bytes(&data).unwrap();

    let proxy = Arc::new(proxy);
    let cutter = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2000)).await;
            proxy.blackhole(true);
            tokio::time::sleep(Duration::from_secs(4)).await;
            proxy.blackhole(false);
        })
    };
    let started = Instant::now();
    let got = peer
        .get_chunk(&id)
        .await
        .expect("the transfer must survive the outage");
    eprintln!(
        "4 s outage in the middle of a 4 MiB transfer: finished in {:?}",
        started.elapsed()
    );
    assert_eq!(got.unwrap(), data);
    cutter.await.unwrap();
    assert_through_proxy(&proxy, data.len());
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_link_fails_fast_and_a_new_connection_works_once_it_is_back() {
    let p = pair_with(quick_death()).await;
    let (proxy, addr) = via_proxy(&p.net_a, Conditions::perfect(), 29).await;
    let peer = p.net_b.connect(addr.clone()).await.unwrap();
    let data = blob(256 * 1024, 29);
    let id = p.alice.chunks.put_bytes(&data).unwrap();
    assert!(peer.get_chunk(&id).await.unwrap().is_some());

    // Hard outage: the request fails within a few seconds, it does not hang.
    proxy.blackhole(true);
    let started = Instant::now();
    let err = peer.get_chunk(&id).await.unwrap_err();
    eprintln!("dead link: failed in {:?} ({err})", started.elapsed());
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );

    // The connection is declared dead; once the link is back, a new connection works.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!peer.is_open(), "the cut connection must be declared dead");
    proxy.blackhole(false);
    let again = p.net_b.connect(addr).await.expect("reconnection");
    assert_eq!(again.get_chunk(&id).await.unwrap().unwrap(), data);
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_resumes_where_it_stopped_after_the_connection_died() {
    let p = pair_with(quick_death()).await;
    // 512 KiB/s: 4 MiB take about 8 s.
    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr) = via_proxy(&p.net_a, conditions, 31).await;
    let proxy = Arc::new(proxy);
    let peer = p.net_b.connect(addr.clone()).await.unwrap();
    let data = blob(4 * 1024 * 1024, 31);
    let id = p.alice.chunks.put_bytes(&data).unwrap();

    // 8 s outage (longer than the 4 s idle timeout) after 3 s of transfer.
    let cutter = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            proxy.blackhole(true);
            tokio::time::sleep(Duration::from_secs(8)).await;
            proxy.blackhole(false);
        })
    };
    let mut partial = PartialChunk::new(id);
    let err = peer
        .resume_chunk(&mut partial)
        .await
        .expect_err("the connection must die mid-transfer");
    let kept = partial.received();
    eprintln!(
        "outage: {err}; {kept} bytes already received out of {}",
        data.len()
    );
    assert!(kept > 0 && (kept as usize) < data.len(), "{kept}");

    // The link comes back: new connection, and we resume without redownloading everything.
    cutter.await.unwrap();
    let mark = p.alice.range_log.lock().unwrap().len();
    let bytes_before = proxy.stats().bytes;
    let fresh = p.net_b.connect(addr).await.expect("reconnection");
    assert!(fresh.resume_chunk(&mut partial).await.unwrap());
    assert_eq!(partial.into_bytes().unwrap(), data);
    // The resumed transfer did go through the simulator (no direct path possible).
    assert_through_proxy_since(&proxy, bytes_before, data.len() - kept as usize);

    // Proof (independent of the network): the server was only queried from the byte where we
    // had stopped, and served exactly what was missing.
    let asked: Vec<(u64, usize)> = p.alice.range_log.lock().unwrap()[mark..].to_vec();
    let served: usize = asked.iter().map(|(_, len)| *len).sum();
    eprintln!(
        "resume: first request {:?}, i.e. {served} bytes requested for the {} remaining",
        asked.first(),
        data.len() as u64 - kept
    );
    assert_eq!(asked.first().map(|(o, _)| *o), Some(kept), "{asked:?}");
    assert!(asked.iter().all(|(o, _)| *o >= kept), "{asked:?}");
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_resumes_where_the_host_stopped() {
    let p = pair_with(quick_death()).await;
    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr) = via_proxy(&p.net_a, conditions, 37).await;
    let proxy = Arc::new(proxy);
    let peer = p.net_b.connect(addr.clone()).await.unwrap();
    let data = blob(4 * 1024 * 1024, 37);
    let id = ChunkId::of(&data);

    let cutter = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            proxy.blackhole(true);
            tokio::time::sleep(Duration::from_secs(8)).await;
            proxy.blackhole(false);
        })
    };
    let err = peer
        .put_chunk(id, &data)
        .await
        .expect_err("the connection must die mid-upload");
    let kept = p
        .alice
        .partials
        .lock()
        .unwrap()
        .values()
        .map(|v| v.len())
        .max()
        .unwrap_or(0);
    eprintln!(
        "outage: {err}; the host already has {kept} bytes out of {}",
        data.len()
    );
    assert!(kept > 0 && kept < data.len(), "{kept}");
    assert!(
        p.alice.chunks.get(&id).is_err(),
        "an incomplete chunk must never be served as hosted"
    );

    cutter.await.unwrap();
    let mark = p.alice.put_log.lock().unwrap().len();
    let bytes_before = proxy.stats().bytes;
    let fresh = p.net_b.connect(addr).await.expect("reconnection");
    assert!(
        fresh.put_chunk(id, &data).await.unwrap(),
        "the upload must complete"
    );
    assert_eq!(p.alice.chunks.get(&id).unwrap(), data);
    assert_through_proxy_since(&proxy, bytes_before, data.len() - kept);

    // Proof (independent of the network): we first probe where the host currently is, then send
    // only the rest. Nothing it already had is resent.
    let sent: Vec<(u64, usize)> = p.alice.put_log.lock().unwrap()[mark..].to_vec();
    let payload: usize = sent.iter().map(|(_, len)| *len).sum();
    eprintln!(
        "resume: first parts {:?}, i.e. {payload} bytes for the {} remaining",
        &sent[..sent.len().min(2)],
        data.len() - kept
    );
    assert_eq!(sent.first(), Some(&(0, 0)), "probe expected: {sent:?}");
    assert!(
        sent[1..].iter().all(|(o, _)| *o as usize >= kept),
        "{sent:?}"
    );
    assert_eq!(payload, data.len() - kept);
    p.shutdown().await;
}

// ----- Failing or lying peers ---------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_never_answers_times_out_instead_of_hanging() {
    let timeouts = Timeouts {
        stall: Duration::from_secs(2),
        ..Timeouts::default()
    };
    let p = pair_with(timeouts).await;
    let (_proxy, addr) = via_proxy(&p.net_a, Conditions::perfect(), 41).await;
    let peer = p.net_b.connect(addr).await.unwrap();
    let id = p.alice.chunks.put_bytes(&blob(64 * 1024, 41)).unwrap();

    // The server is stalled (failing disk, for example): 8 s of delay per piece.
    p.alice
        .stall_ms
        .store(8_000, std::sync::atomic::Ordering::SeqCst);
    let started = Instant::now();
    let err = peer.get_chunk(&id).await.unwrap_err();
    assert!(matches!(err, NetError::Timeout), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );

    // The connection stays healthy: without the stall, the same request goes through.
    p.alice
        .stall_ms
        .store(0, std::sync::atomic::Ordering::SeqCst);
    assert!(peer.get_chunk(&id).await.unwrap().is_some());
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_lies_about_the_bytes_is_caught_and_its_progress_discarded() {
    let p = pair_with(Timeouts::default()).await;
    let (_proxy, addr) = via_proxy(&p.net_a, Conditions::perfect(), 43).await;
    let peer = p.net_b.connect(addr).await.unwrap();
    let data = blob(1024 * 1024, 43);
    let id = p.alice.chunks.put_bytes(&data).unwrap();

    p.alice
        .corrupt_chunks
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut partial = PartialChunk::new(id);
    let err = peer.resume_chunk(&mut partial).await.unwrap_err();
    assert!(matches!(err, NetError::HashMismatch), "{err}");
    assert_eq!(partial.received(), 0, "the dubious bytes must be discarded");
    assert!(partial.clone().into_bytes().is_none());

    // An honest peer takes over with the same resume state.
    p.alice
        .corrupt_chunks
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(peer.resume_chunk(&mut partial).await.unwrap());
    assert_eq!(partial.into_bytes().unwrap(), data);
    p.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_continues_with_another_peer_from_the_same_offset() {
    let (alice, bob, dave) = (FakeNode::new(), FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob, &dave]);
    let timeouts = quick_death();
    let (net_a, net_b, net_d) = (
        alice.start_with(timeouts).await,
        bob.start_v6(timeouts).await,
        dave.start_with(timeouts).await,
    );
    // Alice is reachable through a slow link that eventually gets cut; Dave through a normal link.
    let conditions = Conditions::perfect()
        .bandwidth(512 * 1024)
        .queue_limit(Duration::from_secs(1));
    let (proxy, addr_a) = via_proxy(&net_a, conditions, 53).await;
    let proxy = Arc::new(proxy);
    // Dave is also on IPv4: Bob reaches him through a bridge, but without degradation.
    let (_dave_bridge, addr_d) = via_proxy(&net_d, Conditions::perfect(), 54).await;
    let from_alice = net_b.connect(addr_a).await.unwrap();
    let from_dave = net_b.connect(addr_d).await.unwrap();

    let data = blob(4 * 1024 * 1024, 53);
    let id = alice.chunks.put_bytes(&data).unwrap();
    dave.chunks.put(id, &data).unwrap();

    let cutter = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            proxy.blackhole(true);
        })
    };
    let mut partial = PartialChunk::new(id);
    from_alice
        .resume_chunk(&mut partial)
        .await
        .expect_err("Alice's link is cut mid-transfer");
    cutter.await.unwrap();
    let kept = partial.received();
    eprintln!("Alice cut off after {kept} bytes out of {}", data.len());
    assert!(kept > 0 && (kept as usize) < data.len());

    // Dave takes over, exactly where Alice stopped.
    assert!(from_dave.resume_chunk(&mut partial).await.unwrap());
    assert_eq!(partial.into_bytes().unwrap(), data);
    let asked: Vec<u64> = dave
        .range_log
        .lock()
        .unwrap()
        .iter()
        .map(|(o, _)| *o)
        .collect();
    assert_eq!(asked.first(), Some(&kept), "{asked:?}");
    assert!(
        asked.iter().all(|o| *o >= kept),
        "Dave must not serve the beginning again: {asked:?}"
    );
    net_a.shutdown().await;
    net_b.shutdown().await;
    net_d.shutdown().await;
}

/// CUBIC / BBR comparison (slow: run by hand with `--ignored --nocapture`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "comparison measurement, slow"]
async fn compare_congestion_controllers() {
    let scenarios: Vec<(&str, Conditions)> = vec![
        ("clean local network", Conditions::perfect()),
        (
            "clean ADSL: 1 MiB/s, 40 ms RTT",
            Conditions::perfect()
                .bandwidth(1024 * 1024)
                .latency(Duration::from_millis(20))
                .queue_limit(Duration::from_millis(300)),
        ),
        (
            "2 % loss, 100 ms RTT",
            Conditions::perfect()
                .loss(0.02)
                .latency(Duration::from_millis(50)),
        ),
        (
            "5 % loss, 100 ms RTT",
            Conditions::perfect()
                .loss(0.05)
                .latency(Duration::from_millis(50)),
        ),
        (
            "10 % loss, 100 ms RTT",
            Conditions::perfect()
                .loss(0.10)
                .latency(Duration::from_millis(50)),
        ),
        (
            "mobile: 10 % loss, 1 MiB/s, 100 ms RTT, jitter",
            Conditions::perfect()
                .loss(0.10)
                .bandwidth(1024 * 1024)
                .latency(Duration::from_millis(50))
                .jitter(Duration::from_millis(40))
                .queue_limit(Duration::from_millis(500)),
        ),
    ];
    for controller in ["cubic", "bbr"] {
        std::env::set_var("AMANA_TEST_CONGESTION", controller); // "cubic" forces CUBIC, any other value: BBR
        eprintln!("== {controller}");
        for (name, conditions) in &scenarios {
            let mut times = Vec::new();
            for run in 0..3u64 {
                let (down, _) = round_trip_under(conditions.clone(), 1024 * 1024, 100 + run).await;
                times.push(down.as_secs_f64());
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            eprintln!(
                "   {name:<56} median {:>6.2} s  (min {:.2}, max {:.2})",
                times[1], times[0], times[2]
            );
        }
    }
}

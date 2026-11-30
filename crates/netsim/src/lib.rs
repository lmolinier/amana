//! Bad-network simulator, to test resilience without administrator rights.
//!
//! A [`Proxy`] sits between a UDP client and server and degrades what passes through: loss,
//! latency, jitter (hence reordering), limited bandwidth with a finite queue, duplication,
//! corruption, and total outage (`blackhole`). Conditions can be changed on the fly, which makes
//! it possible to simulate an outage or a degradation in the middle of a transfer.
//!
//! ```text
//!   client ──► [proxy:public address] ──► server
//!   client ◄── [proxy]                ◄── server
//! ```
//!
//! The client believes it is talking to the server at the proxy's address. Each client gets its
//! own server-side socket, like a NAT.
//!
//! Random decisions come from a generator initialized with a seed: with the same seed, the same
//! packets are lost (durations, however, depend on the scheduler).

use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use tokio::{net::UdpSocket, task::JoinHandle, time::Instant};

/// Conditions applied **in each direction**.
#[derive(Clone, Debug, PartialEq)]
pub struct Conditions {
    /// Probability of losing a packet (0.0 to 1.0).
    pub loss: f64,
    /// Fixed delay added to each packet.
    pub latency: Duration,
    /// Random delay variation (up to `jitter` extra): causes reordering.
    pub jitter: Duration,
    /// Maximum throughput in bytes per second, per direction. `None`: unlimited.
    pub bandwidth: Option<u64>,
    /// Maximum wait in the link queue: beyond that, the packet is lost (like a real router queue
    /// overflowing).
    pub queue_limit: Duration,
    /// Probability of duplicating a packet.
    pub duplicate: f64,
    /// Probability of flipping a bit of a packet (encryption will reject it: loss effect).
    pub corrupt: f64,
}

impl Conditions {
    /// A perfect network.
    pub fn perfect() -> Self {
        Self {
            loss: 0.0,
            latency: Duration::ZERO,
            jitter: Duration::ZERO,
            bandwidth: None,
            queue_limit: Duration::from_millis(500),
            duplicate: 0.0,
            corrupt: 0.0,
        }
    }

    pub fn loss(mut self, probability: f64) -> Self {
        self.loss = probability;
        self
    }

    /// Delay **in each direction**: the round-trip time is double.
    pub fn latency(mut self, one_way: Duration) -> Self {
        self.latency = one_way;
        self
    }

    pub fn jitter(mut self, jitter: Duration) -> Self {
        self.jitter = jitter;
        self
    }

    /// Throughput in bytes per second, in each direction.
    pub fn bandwidth(mut self, bytes_per_second: u64) -> Self {
        self.bandwidth = Some(bytes_per_second);
        self
    }

    pub fn duplicate(mut self, probability: f64) -> Self {
        self.duplicate = probability;
        self
    }

    pub fn corrupt(mut self, probability: f64) -> Self {
        self.corrupt = probability;
        self
    }

    pub fn queue_limit(mut self, limit: Duration) -> Self {
        self.queue_limit = limit;
        self
    }
}

impl Default for Conditions {
    fn default() -> Self {
        Self::perfect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub forwarded: u64,
    pub dropped: u64,
    pub duplicated: u64,
    pub corrupted: u64,
    pub bytes: u64,
}

#[derive(Default)]
struct Counters {
    forwarded: AtomicU64,
    dropped: AtomicU64,
    duplicated: AtomicU64,
    corrupted: AtomicU64,
    bytes: AtomicU64,
}

#[derive(Clone, Copy)]
enum Direction {
    ToServer = 0,
    ToClient = 1,
}

struct Shared {
    conditions: Mutex<Conditions>,
    blackhole: AtomicBool,
    rng: Mutex<u64>,
    /// Instant when the link is free again, per direction (throughput serialization).
    link_free: [Mutex<Option<Instant>>; 2],
    counters: Counters,
}

impl Shared {
    fn random(&self) -> f64 {
        let mut state = self.rng.lock().expect("generator");
        // xorshift64*
        *state ^= *state >> 12;
        *state ^= *state << 25;
        *state ^= *state >> 27;
        let value = state.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (value >> 11) as f64 / (1u64 << 53) as f64
    }

    fn drop_packet(&self) -> Vec<(Instant, Vec<u8>)> {
        self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        Vec::new()
    }

    /// Decides a packet's fate: the copies to deliver, each with its deadline.
    fn schedule(&self, direction: Direction, mut packet: Vec<u8>) -> Vec<(Instant, Vec<u8>)> {
        if self.blackhole.load(Ordering::SeqCst) {
            return self.drop_packet();
        }
        let c = self.conditions.lock().expect("conditions").clone();
        if self.random() < c.loss {
            return self.drop_packet();
        }
        if !packet.is_empty() && self.random() < c.corrupt {
            let at = (self.random() * packet.len() as f64) as usize % packet.len();
            packet[at] ^= 1 << ((self.random() * 8.0) as u32 % 8);
            self.counters.corrupted.fetch_add(1, Ordering::Relaxed);
        }

        let now = Instant::now();
        // Serialization on the link: a packet waits for the previous ones to be sent.
        let mut ready = now;
        if let Some(rate) = c.bandwidth {
            let mut free = self.link_free[direction as usize].lock().expect("link");
            let start = free.map_or(now, |f| f.max(now));
            if start - now > c.queue_limit {
                return self.drop_packet(); // queue full
            }
            let transmit = Duration::from_secs_f64(packet.len() as f64 / rate.max(1) as f64);
            ready = start + transmit;
            *free = Some(ready);
        }
        let jitter = c.jitter.mul_f64(self.random());
        let deliver_at = ready + c.latency + jitter;

        let mut copies = vec![(deliver_at, packet.clone())];
        if self.random() < c.duplicate {
            self.counters.duplicated.fetch_add(1, Ordering::Relaxed);
            copies.push((deliver_at + Duration::from_millis(1), packet));
        }
        self.counters
            .forwarded
            .fetch_add(copies.len() as u64, Ordering::Relaxed);
        copies
    }
}

/// A UDP proxy that degrades traffic to `target`.
pub struct Proxy {
    addr: SocketAddr,
    shared: Arc<Shared>,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

type Upstreams = Arc<tokio::sync::Mutex<HashMap<SocketAddr, Arc<UdpSocket>>>>;

impl Proxy {
    /// Starts the proxy on `127.0.0.1` (free port). `seed` makes losses reproducible.
    pub async fn start(target: SocketAddr, conditions: Conditions, seed: u64) -> io::Result<Proxy> {
        Self::start_on(
            "127.0.0.1:0".parse().expect("address"),
            target,
            conditions,
            seed,
        )
        .await
    }

    /// A **bridge** proxy: it listens on IPv6 (`[::1]`) and talks to the server over IPv4, or
    /// the reverse. An IPv6-only client and an IPv4-only server can only reach each other through
    /// it: no direct path exists, even after a reconnection. This guarantees the simulator cannot
    /// be bypassed.
    pub async fn bridge(
        target: SocketAddr,
        conditions: Conditions,
        seed: u64,
    ) -> io::Result<Proxy> {
        let listen: SocketAddr = if target.is_ipv4() {
            "[::1]:0".parse().expect("address")
        } else {
            "127.0.0.1:0".parse().expect("address")
        };
        Self::start_on(listen, target, conditions, seed).await
    }

    /// Starts the proxy on a chosen listen address.
    pub async fn start_on(
        listen: SocketAddr,
        target: SocketAddr,
        conditions: Conditions,
        seed: u64,
    ) -> io::Result<Proxy> {
        let front = Arc::new(UdpSocket::bind(listen).await?);
        let addr = front.local_addr()?;
        let shared = Arc::new(Shared {
            conditions: Mutex::new(conditions),
            blackhole: AtomicBool::new(false),
            rng: Mutex::new(seed | 1),
            link_free: [Mutex::new(None), Mutex::new(None)],
            counters: Counters::default(),
        });
        let tasks = Arc::new(Mutex::new(Vec::new()));
        let upstreams: Upstreams = Arc::new(tokio::sync::Mutex::new(HashMap::new()));

        let main = {
            let (front, shared, tasks) = (front.clone(), shared.clone(), tasks.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65_536];
                loop {
                    let Ok((len, client)) = front.recv_from(&mut buf).await else {
                        return;
                    };
                    let Some(upstream) =
                        upstream_for(&upstreams, client, target, &front, &shared, &tasks).await
                    else {
                        continue;
                    };
                    shared
                        .counters
                        .bytes
                        .fetch_add(len as u64, Ordering::Relaxed);
                    for (at, packet) in shared.schedule(Direction::ToServer, buf[..len].to_vec()) {
                        let upstream = upstream.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep_until(at).await;
                            let _ = upstream.send(&packet).await;
                        });
                    }
                }
            })
        };
        tasks.lock().expect("tasks").push(main);
        Ok(Proxy {
            addr,
            shared,
            tasks,
        })
    }

    /// Address to give the client in place of the server's.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Changes the conditions on the fly (immediate effect on new packets).
    pub fn set(&self, conditions: Conditions) {
        *self.shared.conditions.lock().expect("conditions") = conditions;
    }

    /// Total outage (`true`) or restoration (`false`), in both directions.
    pub fn blackhole(&self, on: bool) {
        self.shared.blackhole.store(on, Ordering::SeqCst);
    }

    pub fn stats(&self) -> Stats {
        let c = &self.shared.counters;
        Stats {
            forwarded: c.forwarded.load(Ordering::Relaxed),
            dropped: c.dropped.load(Ordering::Relaxed),
            duplicated: c.duplicated.load(Ordering::Relaxed),
            corrupted: c.corrupted.load(Ordering::Relaxed),
            bytes: c.bytes.load(Ordering::Relaxed),
        }
    }

    pub fn shutdown(&self) {
        for task in self.tasks.lock().expect("tasks").drain(..) {
            task.abort();
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The socket that talks to the server on behalf of this client (created at the first packet).
async fn upstream_for(
    upstreams: &Upstreams,
    client: SocketAddr,
    target: SocketAddr,
    front: &Arc<UdpSocket>,
    shared: &Arc<Shared>,
    tasks: &Arc<Mutex<Vec<JoinHandle<()>>>>,
) -> Option<Arc<UdpSocket>> {
    let mut map = upstreams.lock().await;
    if let Some(socket) = map.get(&client) {
        return Some(socket.clone());
    }
    let local = if target.is_ipv4() {
        "127.0.0.1:0"
    } else {
        "[::1]:0"
    };
    let socket = UdpSocket::bind(local).await.ok()?;
    socket.connect(target).await.ok()?;
    let socket = Arc::new(socket);
    map.insert(client, socket.clone());
    // Server replies, sent back to the client from the proxy's address.
    let handle = tokio::spawn(relay_back(
        socket.clone(),
        front.clone(),
        client,
        shared.clone(),
    ));
    tasks.lock().expect("tasks").push(handle);
    Some(socket)
}

async fn relay_back(
    upstream: Arc<UdpSocket>,
    front: Arc<UdpSocket>,
    client: SocketAddr,
    shared: Arc<Shared>,
) {
    let mut buf = vec![0u8; 65_536];
    loop {
        let Ok(len) = upstream.recv(&mut buf).await else {
            return;
        };
        shared
            .counters
            .bytes
            .fetch_add(len as u64, Ordering::Relaxed);
        for (at, packet) in shared.schedule(Direction::ToClient, buf[..len].to_vec()) {
            let front = front.clone();
            tokio::spawn(async move {
                tokio::time::sleep_until(at).await;
                let _ = front.send_to(&packet, client).await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A UDP echo server.
    async fn echo_server() -> (SocketAddr, JoinHandle<()>) {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let mut buf = vec![0u8; 65_536];
            while let Ok((len, from)) = socket.recv_from(&mut buf).await {
                let _ = socket.send_to(&buf[..len], from).await;
            }
        });
        (addr, task)
    }

    /// Sends `count` packets of `size` bytes and returns those that came back (we stop waiting
    /// after `wait` of silence).
    ///
    /// Reception happens **during** sending: otherwise replies pile up in the kernel buffer (on
    /// Linux, ~768 bytes per small packet out of 212 KiB) and overflow, which adds a loss to the
    /// test that it does not simulate.
    async fn ping(proxy: &Proxy, count: usize, size: usize, wait: Duration) -> Vec<Vec<u8>> {
        let client = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let reader = {
            let client = client.clone();
            tokio::spawn(async move {
                let mut received = Vec::new();
                let mut buf = vec![0u8; 65_536];
                while let Ok(Ok((len, _))) =
                    tokio::time::timeout(wait, client.recv_from(&mut buf)).await
                {
                    received.push(buf[..len].to_vec());
                }
                received
            })
        };
        for i in 0..count {
            let mut packet = vec![0u8; size];
            packet[..8].copy_from_slice(&(i as u64).to_be_bytes());
            client.send_to(&packet, proxy.addr()).await.unwrap();
            // Hand the thread over after every packet: the proxy must empty its socket before
            // the next one arrives. In a burst of 50 (a 1 KiB packet takes ~2.3 KiB of the
            // 212 KiB kernel buffer), a loaded machine overflows that buffer and the test
            // sees losses the simulation did not ask for.
            tokio::task::yield_now().await;
        }
        reader.await.unwrap()
    }

    #[tokio::test]
    async fn a_perfect_link_delivers_everything() {
        let (server, _task) = echo_server().await;
        let proxy = Proxy::start(server, Conditions::perfect(), 1)
            .await
            .unwrap();
        let got = ping(&proxy, 200, 100, Duration::from_millis(500)).await;
        assert_eq!(got.len(), 200);
        assert_eq!(proxy.stats().dropped, 0);
    }

    #[tokio::test]
    async fn loss_drops_about_the_requested_share() {
        let (server, _task) = echo_server().await;
        // 30% in each direction: a round trip survives with 0.7 × 0.7 ≈ 49%.
        let proxy = Proxy::start(server, Conditions::perfect().loss(0.3), 42)
            .await
            .unwrap();
        let got = ping(&proxy, 2000, 50, Duration::from_millis(800)).await;
        let rate = got.len() as f64 / 2000.0;
        assert!((0.42..0.56).contains(&rate), "{rate}");
        assert!(proxy.stats().dropped > 800);
    }

    #[tokio::test]
    async fn latency_adds_to_the_round_trip() {
        let (server, _task) = echo_server().await;
        let proxy = Proxy::start(
            server,
            Conditions::perfect().latency(Duration::from_millis(120)),
            1,
        )
        .await
        .unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let started = Instant::now();
        client.send_to(b"ping", proxy.addr()).await.unwrap();
        let mut buf = [0u8; 16];
        client.recv_from(&mut buf).await.unwrap();
        let rtt = started.elapsed();
        assert!(rtt >= Duration::from_millis(235), "{rtt:?}");
        assert!(rtt < Duration::from_millis(400), "{rtt:?}");
    }

    #[tokio::test]
    async fn a_narrow_link_takes_the_time_the_bandwidth_implies() {
        let (server, _task) = echo_server().await;
        // 100 KiB/s, 4 s queue: 100 packets of 1 KiB (100 KiB) take about 1 s per direction.
        let conditions = Conditions::perfect()
            .bandwidth(100 * 1024)
            .queue_limit(Duration::from_secs(4));
        let proxy = Proxy::start(server, conditions, 1).await.unwrap();
        let started = Instant::now();
        let got = ping(&proxy, 100, 1024, Duration::from_secs(5)).await;
        assert_eq!(got.len(), 100, "the queue must absorb everything");
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(1800), "{took:?}"); // outbound then return
    }

    #[tokio::test]
    async fn an_overflowing_queue_drops_packets() {
        let (server, _task) = echo_server().await;
        // 10 KiB/s and a 100 ms queue: out of 100 KiB sent at once, almost everything overflows.
        let conditions = Conditions::perfect()
            .bandwidth(10 * 1024)
            .queue_limit(Duration::from_millis(100));
        let proxy = Proxy::start(server, conditions, 1).await.unwrap();
        let got = ping(&proxy, 100, 1024, Duration::from_millis(600)).await;
        assert!(got.len() < 20, "{}", got.len());
        assert!(proxy.stats().dropped > 70);
    }

    #[tokio::test]
    async fn a_blackhole_cuts_everything_until_it_is_lifted() {
        let (server, _task) = echo_server().await;
        let proxy = Proxy::start(server, Conditions::perfect(), 1)
            .await
            .unwrap();
        proxy.blackhole(true);
        assert!(ping(&proxy, 20, 20, Duration::from_millis(200))
            .await
            .is_empty());
        proxy.blackhole(false);
        assert_eq!(
            ping(&proxy, 20, 20, Duration::from_millis(300)).await.len(),
            20
        );
    }

    #[tokio::test]
    async fn jitter_reorders_and_duplication_duplicates() {
        let (server, _task) = echo_server().await;
        let conditions = Conditions::perfect()
            .latency(Duration::from_millis(20))
            .jitter(Duration::from_millis(60))
            .duplicate(0.2);
        let proxy = Proxy::start(server, conditions, 3).await.unwrap();
        let got = ping(&proxy, 200, 20, Duration::from_millis(900)).await;
        let ids: Vec<u64> = got
            .iter()
            .map(|p| u64::from_be_bytes(p[..8].try_into().unwrap()))
            .collect();
        assert!(ids.len() > 220, "duplicates expected: {}", ids.len());
        assert!(ids.windows(2).any(|w| w[1] < w[0]), "reordering expected");
        assert!(proxy.stats().duplicated > 0);
    }

    #[tokio::test]
    async fn corruption_alters_packets() {
        let (server, _task) = echo_server().await;
        let proxy = Proxy::start(server, Conditions::perfect().corrupt(0.5), 5)
            .await
            .unwrap();
        let got = ping(&proxy, 200, 64, Duration::from_millis(400)).await;
        let altered = got
            .iter()
            .filter(|p| p[8..].iter().any(|b| *b != 0))
            .count();
        assert!(altered > 40, "{altered}");
        assert!(proxy.stats().corrupted > 0);
    }

    #[tokio::test]
    async fn a_bridge_links_two_ip_families_that_cannot_talk_directly() {
        let (server, _task) = echo_server().await; // IPv4
        assert!(server.is_ipv4());
        let proxy = Proxy::bridge(server, Conditions::perfect(), 1)
            .await
            .unwrap();
        assert!(proxy.addr().is_ipv6(), "the proxy must listen on IPv6");
        // An IPv6 client cannot write directly to the IPv4 server...
        let client = UdpSocket::bind("[::1]:0").await.unwrap();
        assert!(client.send_to(b"direct", server).await.is_err());
        // ...but goes through the bridge.
        client.send_to(b"ping", proxy.addr()).await.unwrap();
        let mut buf = [0u8; 16];
        let (len, from) = tokio::time::timeout(Duration::from_secs(1), client.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..len], b"ping");
        assert_eq!(from, proxy.addr());
    }

    #[tokio::test]
    async fn conditions_change_while_running() {
        let (server, _task) = echo_server().await;
        let proxy = Proxy::start(server, Conditions::perfect(), 1)
            .await
            .unwrap();
        assert_eq!(
            ping(&proxy, 50, 20, Duration::from_millis(200)).await.len(),
            50
        );
        proxy.set(Conditions::perfect().loss(1.0));
        assert!(ping(&proxy, 50, 20, Duration::from_millis(200))
            .await
            .is_empty());
        proxy.set(Conditions::perfect());
        assert_eq!(
            ping(&proxy, 50, 20, Duration::from_millis(300)).await.len(),
            50
        );
    }
}

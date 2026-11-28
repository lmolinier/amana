//! Simulateur de mauvais réseau, pour tester la résilience sans droits administrateur.
//!
//! Un [`Proxy`] se place entre un client et un serveur UDP et dégrade ce qui passe: perte,
//! latence, gigue (donc déséquencement), débit limité avec file d'attente finie, duplication,
//! corruption, et coupure totale (`blackhole`). Les conditions se changent à chaud, ce qui permet
//! de simuler une coupure ou une dégradation en plein transfert.
//!
//! ```text
//!   client ──► [proxy:adresse publique] ──► serveur
//!   client ◄── [proxy]                  ◄── serveur
//! ```
//!
//! Le client croit parler au serveur à l'adresse du proxy. Chaque client reçoit son propre socket
//! côté serveur, comme un NAT.
//!
//! Les décisions aléatoires viennent d'un générateur initialisé par une graine: avec la même
//! graine, les mêmes paquets sont perdus (les durées, elles, dépendent de l'ordonnanceur).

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

/// Conditions appliquées **dans chaque sens**.
#[derive(Clone, Debug, PartialEq)]
pub struct Conditions {
    /// Probabilité de perdre un paquet (0.0 à 1.0).
    pub loss: f64,
    /// Délai fixe ajouté à chaque paquet.
    pub latency: Duration,
    /// Variation aléatoire du délai (jusqu'à `jitter` en plus): provoque le déséquencement.
    pub jitter: Duration,
    /// Débit maximal en octets par seconde, par sens. `None`: illimité.
    pub bandwidth: Option<u64>,
    /// Attente maximale dans la file du lien: au-delà, le paquet est perdu (comme une vraie
    /// file de routeur qui déborde).
    pub queue_limit: Duration,
    /// Probabilité de dupliquer un paquet.
    pub duplicate: f64,
    /// Probabilité d'altérer un bit d'un paquet (le chiffrement le fera rejeter: effet de perte).
    pub corrupt: f64,
}

impl Conditions {
    /// Un réseau parfait.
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

    /// Délai **dans chaque sens**: le temps d'aller-retour est le double.
    pub fn latency(mut self, one_way: Duration) -> Self {
        self.latency = one_way;
        self
    }

    pub fn jitter(mut self, jitter: Duration) -> Self {
        self.jitter = jitter;
        self
    }

    /// Débit en octets par seconde, dans chaque sens.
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
    /// Instant où le lien est de nouveau libre, par sens (sérialisation du débit).
    link_free: [Mutex<Option<Instant>>; 2],
    counters: Counters,
}

impl Shared {
    fn random(&self) -> f64 {
        let mut state = self.rng.lock().expect("générateur");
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

    /// Décide du sort d'un paquet: les copies à livrer, chacune avec son échéance.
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
        // Sérialisation sur le lien: un paquet attend que les précédents soient partis.
        let mut ready = now;
        if let Some(rate) = c.bandwidth {
            let mut free = self.link_free[direction as usize].lock().expect("lien");
            let start = free.map_or(now, |f| f.max(now));
            if start - now > c.queue_limit {
                return self.drop_packet(); // file pleine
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

/// Un proxy UDP qui dégrade le trafic vers `target`.
pub struct Proxy {
    addr: SocketAddr,
    shared: Arc<Shared>,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

type Upstreams = Arc<tokio::sync::Mutex<HashMap<SocketAddr, Arc<UdpSocket>>>>;

impl Proxy {
    /// Démarre le proxy sur `127.0.0.1` (port libre). `seed` rend les pertes reproductibles.
    pub async fn start(target: SocketAddr, conditions: Conditions, seed: u64) -> io::Result<Proxy> {
        Self::start_on(
            "127.0.0.1:0".parse().expect("adresse"),
            target,
            conditions,
            seed,
        )
        .await
    }

    /// Un proxy **passerelle**: il écoute en IPv6 (`[::1]`) et parle au serveur en IPv4, ou
    /// l'inverse. Un client en IPv6 seul et un serveur en IPv4 seul ne peuvent se joindre que par
    /// lui: aucun chemin direct n'existe, même après une reconnexion. C'est ce qui garantit que
    /// le simulateur ne peut pas être contourné.
    pub async fn bridge(
        target: SocketAddr,
        conditions: Conditions,
        seed: u64,
    ) -> io::Result<Proxy> {
        let listen: SocketAddr = if target.is_ipv4() {
            "[::1]:0".parse().expect("adresse")
        } else {
            "127.0.0.1:0".parse().expect("adresse")
        };
        Self::start_on(listen, target, conditions, seed).await
    }

    /// Démarre le proxy sur une adresse d'écoute choisie.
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
        tasks.lock().expect("tâches").push(main);
        Ok(Proxy {
            addr,
            shared,
            tasks,
        })
    }

    /// Adresse à donner au client à la place de celle du serveur.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Change les conditions à chaud (effet immédiat sur les nouveaux paquets).
    pub fn set(&self, conditions: Conditions) {
        *self.shared.conditions.lock().expect("conditions") = conditions;
    }

    /// Coupure totale (`true`) ou rétablissement (`false`), dans les deux sens.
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
        for task in self.tasks.lock().expect("tâches").drain(..) {
            task.abort();
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Le socket qui parle au serveur au nom de ce client (créé au premier paquet).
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
    // Réponses du serveur, renvoyées au client depuis l'adresse du proxy.
    let handle = tokio::spawn(relay_back(
        socket.clone(),
        front.clone(),
        client,
        shared.clone(),
    ));
    tasks.lock().expect("tâches").push(handle);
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

    /// Un serveur d'écho UDP.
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

    /// Envoie `count` paquets de `size` octets et renvoie ceux qui sont revenus (on cesse
    /// d'attendre après `wait` de silence).
    ///
    /// La réception se fait **pendant** l'envoi: sinon les réponses s'empilent dans le tampon du
    /// noyau (sous Linux, ~768 octets par petit paquet sur 212 Kio) et débordent, ce qui ajoute au
    /// test une perte qu'il ne simule pas.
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
            if i % 50 == 49 {
                tokio::task::yield_now().await;
            }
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
        // 30 % dans chaque sens: un aller-retour survit avec 0,7 × 0,7 ≈ 49 %.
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
        // 100 Kio/s, file de 4 s: 100 paquets de 1 Kio (100 Kio) mettent environ 1 s par sens.
        let conditions = Conditions::perfect()
            .bandwidth(100 * 1024)
            .queue_limit(Duration::from_secs(4));
        let proxy = Proxy::start(server, conditions, 1).await.unwrap();
        let started = Instant::now();
        let got = ping(&proxy, 100, 1024, Duration::from_secs(5)).await;
        assert_eq!(got.len(), 100, "la file doit tout absorber");
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(1800), "{took:?}"); // aller puis retour
    }

    #[tokio::test]
    async fn an_overflowing_queue_drops_packets() {
        let (server, _task) = echo_server().await;
        // 10 Kio/s et 100 ms de file: sur 100 Kio envoyés d'un coup, presque tout déborde.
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
        assert!(ids.len() > 220, "des doublons attendus: {}", ids.len());
        assert!(
            ids.windows(2).any(|w| w[1] < w[0]),
            "du déséquencement attendu"
        );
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
        assert!(proxy.addr().is_ipv6(), "le proxy doit écouter en IPv6");
        // Un client IPv6 ne peut pas écrire directement au serveur IPv4...
        let client = UdpSocket::bind("[::1]:0").await.unwrap();
        assert!(client.send_to(b"direct", server).await.is_err());
        // ...mais passe par la passerelle.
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

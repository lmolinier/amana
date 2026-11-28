//! `rendezvous`: le service de rendez-vous d'Amana.
//!
//! ```text
//! rendezvous --listen 127.0.0.1:8080 --db /var/lib/amana/rendezvous.sqlite
//! ```
//!
//! Le serveur parle HTTP en clair: placez-le **derrière un proxy inverse qui termine le TLS**
//! (Caddy, nginx…), et passez `--trust-proxy` pour que la limitation de débit voie l'adresse du
//! client. Il ne garde que des adresses et des certificats d'appareil qui expirent en quinze
//! minutes (voir `amana-rendezvous-proto`).

use std::{collections::HashSet, net::SocketAddr, path::PathBuf, sync::Arc};

use amana_rendezvous::{serve, Config, Service, SqliteStore};
use amana_rendezvous_proto::member_from_hex;
use amana_shared_kernel::SystemClock;
use clap::Parser;

#[derive(Parser)]
#[command(version, about = "Service de rendez-vous d'Amana (annuaire de routes)")]
struct Args {
    /// Adresse d'écoute.
    #[arg(long, default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// Fichier de la base SQLite.
    #[arg(long, default_value = "rendezvous.sqlite")]
    db: PathBuf,
    /// Lire l'adresse du client dans `X-Forwarded-For` (derrière un proxy inverse seulement).
    #[arg(long)]
    trust_proxy: bool,
    /// Serveur privé: seuls les membres listés dans ce fichier (une clé publique hexadécimale par
    /// ligne, `#` pour les commentaires) sont admis. Sans lui, le serveur est ouvert (avec quotas).
    #[arg(long)]
    allow_file: Option<PathBuf>,
    /// Nombre maximal de membres connus.
    #[arg(long, default_value_t = 10_000)]
    max_members: usize,
}

fn read_allowlist(path: &PathBuf) -> Result<HashSet<amana_identity::MemberId>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = HashSet::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        out.insert(
            member_from_hex(line)
                .map_err(|_| format!("{}:{}: clé de membre illisible", path.display(), i + 1))?,
        );
    }
    Ok(out)
}

#[tokio::main]
async fn main() -> Result<(), String> {
    let args = Args::parse();
    let allow = args.allow_file.as_ref().map(read_allowlist).transpose()?;
    if let Some(allow) = &allow {
        eprintln!("Serveur privé: {} membre(s) admis.", allow.len());
    }
    let store =
        SqliteStore::open(&args.db).map_err(|e| format!("base {}: {e}", args.db.display()))?;
    let service = Arc::new(Service::new(
        Box::new(store),
        Arc::new(SystemClock),
        Config {
            max_members: args.max_members,
            allow,
            ..Config::default()
        },
    ));
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|e| format!("écoute sur {}: {e}", args.listen))?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    eprintln!("Rendez-vous à l'écoute sur http://{bound}");
    if !args.listen.ip().is_loopback() && !args.trust_proxy {
        eprintln!(
            "Attention: écoute hors boucle locale, en HTTP clair. Placez un proxy TLS devant."
        );
    }
    serve(listener, service, args.trust_proxy, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .map_err(|e| e.to_string())
}

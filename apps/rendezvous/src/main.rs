//! `rendezvous`: the Amana rendezvous service.
//!
//! ```text
//! rendezvous --listen 127.0.0.1:8080 --db /var/lib/amana/rendezvous.sqlite
//! ```
//!
//! The server speaks plain HTTP: put it **behind a reverse proxy that terminates TLS** (Caddy,
//! nginx...), and pass `--trust-proxy` so that rate limiting sees the client's address. It only
//! keeps addresses and device certificates that expire after fifteen minutes (see
//! `amana-rendezvous-proto`).

use std::{collections::HashSet, net::SocketAddr, path::PathBuf, sync::Arc};

use amana_rendezvous::{serve, Config, Service, SqliteStore};
use amana_rendezvous_proto::member_from_hex;
use amana_shared_kernel::SystemClock;
use clap::Parser;

#[derive(Parser)]
#[command(version, about = "Amana rendezvous service (route directory)")]
struct Args {
    /// Listen address.
    #[arg(long, default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// SQLite database file.
    #[arg(long, default_value = "rendezvous.sqlite")]
    db: PathBuf,
    /// Read the client address from `X-Forwarded-For` (behind a reverse proxy only).
    #[arg(long)]
    trust_proxy: bool,
    /// Private server: only the members listed in this file (one hex public key per line, `#` for
    /// comments) are admitted. Without it, the server is open (with quotas).
    #[arg(long)]
    allow_file: Option<PathBuf>,
    /// Maximum number of known members.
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
                .map_err(|_| format!("{}:{}: unreadable member key", path.display(), i + 1))?,
        );
    }
    Ok(out)
}

#[tokio::main]
async fn main() -> Result<(), String> {
    let args = Args::parse();
    let allow = args.allow_file.as_ref().map(read_allowlist).transpose()?;
    if let Some(allow) = &allow {
        eprintln!("Private server: {} member(s) admitted.", allow.len());
    }
    let store =
        SqliteStore::open(&args.db).map_err(|e| format!("database {}: {e}", args.db.display()))?;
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
        .map_err(|e| format!("listening on {}: {e}", args.listen))?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    eprintln!("Rendezvous listening on http://{bound}");
    if !args.listen.ip().is_loopback() && !args.trust_proxy {
        eprintln!(
            "Warning: listening outside loopback, over plain HTTP. Put a TLS proxy in front."
        );
    }
    serve(listener, service, args.trust_proxy, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .map_err(|e| e.to_string())
}

//! `amanad`: le daemon du nœud.
//!
//! Il déverrouille le nœud une fois (phrase secrète), garde la clé en mémoire, sert la CLI sur
//! un socket Unix privé et, sauf `--no-network`, parle aux autres nœuds de confiance.

use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{atomic::AtomicBool, Arc},
    time::Duration,
};

use amana_app::{default_data_dir, read_passphrase, socket_path, PassphraseSource};
use amana_node::{control, NetOptions, Node};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "amanad", version, about = "Daemon du nœud Amana")]
struct Cli {
    /// Répertoire de données (défaut: $AMANA_DATA_DIR ou ~/.amana).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Déverrouille le nœud et sert les requêtes de la CLI et des pairs.
    Run(RunArgs),
}

#[derive(clap::Args)]
struct RunArgs {
    /// Lit la phrase secrète dans ce fichier (première ligne).
    #[arg(long)]
    passphrase_file: Option<PathBuf>,
    /// Lit la phrase secrète sur l'entrée standard.
    #[arg(long)]
    passphrase_stdin: bool,
    /// Socket de contrôle (défaut: <données>/run/amanad.sock).
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Adresse UDP d'écoute du réseau, répétable (défaut: 0.0.0.0:7653).
    #[arg(long = "listen")]
    listen: Vec<SocketAddr>,
    /// Adresse publique à ajouter au billet, répétable (redirection de port sur la box).
    #[arg(long = "advertise")]
    advertise: Vec<SocketAddr>,
    /// Ne pas démarrer le réseau: le nœud ne parle à personne.
    #[arg(long)]
    no_network: bool,
    /// Secondes entre deux synchronisations automatiques (0: désactivées).
    #[arg(long, default_value_t = 60)]
    sync_interval: u64,
    /// Espace offert à chaque membre pour héberger ses sauvegardes, en Gio.
    #[arg(long, default_value_t = 50)]
    hosting_quota_gib: u64,
    /// Nombre d'hébergeurs chez qui répliquer chaque espace.
    #[arg(long, default_value_t = 2)]
    replication: usize,
    /// Contrôle de congestion: `bbr` (défaut, bien plus rapide quand le lien perd des paquets) ou
    /// `cubic` (plus courtois avec les autres flux de la connexion, mais lent sous perte).
    #[arg(long, value_enum, default_value_t = CongestionArg::Bbr)]
    congestion: CongestionArg,
    /// Silence toléré (en secondes) avant d'abandonner un échange. Un transfert lent mais continu
    /// n'est jamais abandonné.
    #[arg(long, default_value_t = 60)]
    stall_timeout: u64,
    /// Ne pas demander à la box d'ouvrir un port (UPnP, NAT-PMP, PCP). À utiliser si la découverte
    /// multicast gêne (pare-feu) ou si l'on ne veut pas que le daemon modifie la box.
    #[arg(long)]
    no_portmap: bool,
    /// Heures entre deux audits des hébergeurs (0: pas d'audit automatique; `amana audit` reste
    /// disponible).
    #[arg(long, default_value_t = 6)]
    audit_interval_hours: u64,
    /// Jours entre deux passes complètes de vérification d'intégrité du stockage (0: aucune
    /// passe automatique; `amana verify --now` reste disponible). Le débit disque de la
    /// vérification se règle avec `amana limits set --disk`.
    #[arg(long, default_value_t = 7)]
    scrub_interval_days: u64,
    /// Service de rendez-vous (`https://rendezvous.exemple.org`): ce nœud y publie ses routes
    /// (certificat d'appareil, adresses, relais), et `amana net add --member <identité>` y
    /// retrouve celles d'un autre membre sans billet. Le service ne voit aucune donnée.
    #[arg(long)]
    rendezvous: Option<String>,
    /// URL du relais de traversée de NAT (`https://relay.exemple.org`). Il aide au perçage et sert
    /// de repli chiffré de bout en bout quand aucune liaison directe n'est possible.
    #[arg(long)]
    relay: Option<String>,
    /// Certificat (PEM) d'une autorité à faire confiance pour le relais, en plus des autorités
    /// habituelles: pour un relais à certificat auto-signé ou d'une autorité privée.
    #[arg(long, requires = "relay")]
    relay_ca: Option<PathBuf>,
    /// Port UDP de découverte d'adresse du relais (QUIC), s'il en propose.
    #[arg(long, requires = "relay")]
    relay_quic_port: Option<u16>,
    /// Fichier contenant le jeton d'accès du relais, s'il en exige un.
    #[arg(long, requires = "relay")]
    relay_token_file: Option<PathBuf>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum CongestionArg {
    Cubic,
    Bbr,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
    match cli.command {
        Command::Run(args) => match run(&data_dir, args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("amanad: {message}");
                ExitCode::FAILURE
            }
        },
    }
}

fn run(data_dir: &Path, args: RunArgs) -> Result<(), String> {
    let source = PassphraseSource::from_flags(args.passphrase_file, args.passphrase_stdin);
    let passphrase = read_passphrase(&source, "Phrase secrète: ", false)?;
    let node = Arc::new(Node::open(data_dir, &passphrase).map_err(|e| e.to_string())?);
    drop(passphrase);
    node.set_hosting_quota(args.hosting_quota_gib.saturating_mul(1024 * 1024 * 1024));
    node.set_replication_factor(args.replication);
    node.apply_limits_now();
    node.start_maintenance(amana_node::MaintenanceOptions {
        scrub_interval: Duration::from_secs(args.scrub_interval_days * 24 * 3600),
    })
    .map_err(|e| format!("démarrage de l'entretien: {e}"))?;

    let socket = args.socket.unwrap_or_else(|| socket_path(data_dir));
    let listener =
        control::bind_socket(&socket).map_err(|e| format!("socket {}: {e}", socket.display()))?;

    let status = node.status();
    eprintln!(
        "amanad: nœud {} déverrouillé, à l'écoute sur {}",
        &status.member_id[..8],
        socket.display()
    );

    // Le runtime asynchrone du réseau vit autant que le daemon.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("amana-net")
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    if !args.no_network {
        let mut options = NetOptions::default();
        if !args.listen.is_empty() {
            options.listen = args.listen;
        }
        options.advertise = args.advertise;
        options.auto_sync = args.sync_interval > 0;
        options.sync_interval = Duration::from_secs(args.sync_interval.max(1));
        options.timeouts.stall = Duration::from_secs(args.stall_timeout.max(5));
        options.congestion = match args.congestion {
            CongestionArg::Cubic => amana_node::Congestion::Cubic,
            CongestionArg::Bbr => amana_node::Congestion::Bbr,
        };
        options.portmap = !args.no_portmap;
        options.rendezvous = args.rendezvous.clone();
        options.audit_interval = Duration::from_secs(args.audit_interval_hours * 3600);
        if let Some(url) = &args.relay {
            let mut relay = amana_node::RelaySettings::new(url.clone());
            relay.quic_port = args.relay_quic_port;
            if let Some(file) = &args.relay_token_file {
                let token = std::fs::read_to_string(file)
                    .map_err(|e| format!("lecture du jeton du relais: {e}"))?;
                relay.auth_token = Some(token.trim().to_string());
            }
            if let Some(file) = &args.relay_ca {
                relay.extra_ca_pem = Some(
                    std::fs::read(file)
                        .map_err(|e| format!("lecture du certificat du relais: {e}"))?,
                );
            }
            options.relay = Some(relay);
        }
        let info = node
            .start_network(runtime.handle().clone(), options)
            .map_err(|e| {
                format!(
                    "démarrage du réseau: {e}\n\
                 (un autre nœud écoute-t-il déjà ce port ? choisissez-en un avec --listen, \
                 ou désactivez le réseau avec --no-network)"
                )
            })?;
        eprintln!(
            "amanad: réseau actif, appareil {}, adresses: {}",
            &info.device[..8],
            info.addresses.join(", ")
        );
        eprintln!("amanad: pour vous joindre, donnez le billet de `amana net info`");
    } else {
        eprintln!("amanad: réseau désactivé (--no-network)");
    }

    let shutdown = Arc::new(AtomicBool::new(false));
    let result =
        control::serve(node.clone(), listener, shutdown).map_err(|e| format!("serveur: {e}"));
    node.stop_network();
    let _ = fs::remove_file(&socket);
    eprintln!("amanad: arrêté");
    result
}

//! `amanad`: the node daemon.
//!
//! It unlocks the node once (passphrase), keeps the key in memory, serves the CLI on a private
//! Unix socket and, unless `--no-network`, talks to the other trusted nodes.

use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{atomic::AtomicBool, Arc},
    time::Duration,
};

use amana_app::{default_data_dir, read_passphrase, socket_path, PassphraseSource};
use amana_node::{control, AccountLauncher, NetOptions, Node};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "amanad", version, about = "Amana node daemon")]
struct Cli {
    /// Data directory (default: $AMANA_DATA_DIR, then `data_dir` of the configuration file, then
    /// ~/.amana).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Unlock the node and serve requests from the CLI and from peers.
    Run(Box<RunArgs>),
    /// Print the shell completion script (bash, zsh, fish, elvish or powershell).
    Completions {
        /// The shell to generate completions for.
        shell: clap_complete::Shell,
    },
}

/// Every option also reads an `AMANAD_*` environment variable (named after the flag:
/// `--relay-token-file` is `AMANAD_RELAY_TOKEN_FILE`; lists are comma-separated), so
/// that systemd, launchd and containers can configure the daemon without a command line. A flag
/// given on the command line wins.
#[derive(clap::Args)]
struct RunArgs {
    /// Configuration file (TOML) with any of these settings, under the flags' names with
    /// underscores (`relay_token_file = "…"`). Default: `amanad.toml` in the data directory, if
    /// it exists. Precedence: command line, environment, file, default.
    #[arg(long, env = "AMANAD_CONFIG")]
    config: Option<PathBuf>,
    /// Read the passphrase from this file (first line).
    #[arg(long, env = "AMANAD_PASSPHRASE_FILE")]
    passphrase_file: Option<PathBuf>,
    /// Read the passphrase from standard input.
    #[arg(long)]
    passphrase_stdin: bool,
    /// Control socket (default: <data>/run/amanad.sock).
    #[arg(long, env = "AMANAD_SOCKET")]
    socket: Option<PathBuf>,

    /// UDP address to listen on for the network, repeatable (default: 0.0.0.0:7653).
    #[arg(long = "listen", env = "AMANAD_LISTEN", value_delimiter = ',')]
    listen: Vec<SocketAddr>,
    /// Public address to add to the ticket, repeatable (port forward on the router).
    #[arg(long = "advertise", env = "AMANAD_ADVERTISE", value_delimiter = ',')]
    advertise: Vec<SocketAddr>,
    /// Do not start the network: the node talks to nobody.
    #[arg(long, env = "AMANAD_NO_NETWORK")]
    no_network: bool,
    /// File declaring plugins (programs that react to the changes in the files of a space), see
    /// docs/plugins.md. Default: `plugins.toml` in the data directory, if it exists.
    #[arg(long, env = "AMANAD_PLUGINS_FILE")]
    plugins_file: Option<PathBuf>,
    /// Do not make thumbnails of the pictures (kept in each space, in `.sheets/`).
    #[arg(long, env = "AMANAD_NO_THUMBNAILS")]
    no_thumbnails: bool,
    /// Seconds between two automatic synchronizations (0: disabled).
    #[arg(long, env = "AMANAD_SYNC_INTERVAL", default_value_t = 60)]
    sync_interval: u64,
    /// Space offered to each member to host their backups, in GiB (default 50). Quotas set with
    /// `amana quota set` take precedence.
    #[arg(long, env = "AMANAD_HOSTING_QUOTA_GIB")]
    hosting_quota_gib: Option<u64>,
    /// Memory the daemon aims to stay within, in MB. What decoding pictures may use (and the
    /// biggest picture it will decode) is worked out from it. Default: three quarters of the
    /// limit of the control group the daemon runs in (a systemd `MemoryMax`, a container's limit),
    /// else 40% of the machine's memory.
    #[arg(long, env = "AMANAD_MEMORY_MB")]
    memory_mb: Option<u64>,
    /// Directory holding one file per family account, named after the account, whose first line
    /// is that account's passphrase: those accounts are unlocked at start-up. Without it, each
    /// person unlocks their own account with `amana remote unlock` after a restart.
    #[arg(long, env = "AMANAD_ACCOUNT_PASSPHRASE_DIR")]
    account_passphrase_dir: Option<PathBuf>,
    /// Faster, weaker passphrase hashing for accounts created from now on (tests only).
    #[arg(long, hide = true)]
    insecure_fast_kdf: bool,
    /// Number of hosts to replicate each space to.
    #[arg(long, env = "AMANAD_REPLICATION", default_value_t = 2)]
    replication: usize,
    /// Congestion control: `bbr` (default, much faster when the link drops packets) or `cubic`
    /// (more polite to the connection's other flows, but slow under loss).
    #[arg(long, env = "AMANAD_CONGESTION", value_enum, default_value_t = CongestionArg::Bbr)]
    congestion: CongestionArg,
    /// Silence tolerated (in seconds) before giving up on an exchange. A slow but continuous
    /// transfer is never abandoned.
    #[arg(long, env = "AMANAD_STALL_TIMEOUT", default_value_t = 60)]
    stall_timeout: u64,
    /// Do not ask the router to open a port (UPnP, NAT-PMP, PCP). Use this if multicast
    /// discovery gets in the way (firewall) or if you do not want the daemon to modify the
    /// router.
    #[arg(long, env = "AMANAD_NO_PORTMAP")]
    no_portmap: bool,
    /// Hours between two audits of the hosts (0: no automatic audit; `amana audit` remains
    /// available).
    #[arg(long, env = "AMANAD_AUDIT_INTERVAL_HOURS", default_value_t = 6)]
    audit_interval_hours: u64,
    /// Days between two full storage integrity check passes (0: no automatic pass;
    /// `amana verify --now` remains available). The check's disk rate is set with
    /// `amana limits set --disk`.
    #[arg(long, env = "AMANAD_SCRUB_INTERVAL_DAYS", default_value_t = 7)]
    scrub_interval_days: u64,
    /// Serve the web interface on this TCP address (`127.0.0.1:7680`): sign in, register the
    /// devices of an account, browse and edit spaces, manage shares. Plain HTTP: keep it on a
    /// loopback address, or put a reverse proxy that terminates TLS in front of it.
    #[arg(long, env = "AMANAD_WEB")]
    web: Option<SocketAddr>,
    /// Serve the route directory to anyone: this node answers "where is this member?" for other
    /// nodes (signed requests, in memory, rate-limited). It is the distributed replacement of the
    /// central rendezvous service; it reveals the addresses members chose to publish, never data.
    #[arg(long, env = "AMANAD_SERVE_DIRECTORY")]
    serve_directory: bool,
    /// Directory node to start from, repeatable: a ticket (`amana-peer:…`) or
    /// `<device id>@<host>:<port>` (the name is looked up at start-up). Other directory
    /// nodes are learned from it. With one, `amana net add --member <identity>` finds a member
    /// without a central service.
    #[arg(
        long = "directory-node",
        env = "AMANAD_DIRECTORY_NODE",
        value_delimiter = ','
    )]
    directory_nodes: Vec<String>,
    /// Signed bootstrap list (directory nodes and relays to start from). The default is the
    /// official list of the repository, signed by its CI.
    #[arg(long, env = "AMANAD_BOOTSTRAP_URL", default_value = amana_bootstrap::DEFAULT_URL)]
    bootstrap_url: String,
    /// Public key (hexadecimal) the bootstrap list must be signed with, for a community that
    /// publishes its own list. Default: the official key.
    #[arg(long, env = "AMANAD_BOOTSTRAP_KEY")]
    bootstrap_key: Option<String>,
    /// Do not fetch the bootstrap list.
    #[arg(long, env = "AMANAD_NO_BOOTSTRAP")]
    no_bootstrap: bool,
    /// Rendezvous service (`https://rendezvous.example.org`): this node publishes its routes
    /// there (device certificate, addresses, relay), and `amana net add --member <identity>`
    /// finds another member's routes there without a ticket. The service sees no data.
    #[arg(long, env = "AMANAD_RENDEZVOUS")]
    rendezvous: Option<String>,
    /// URL of the NAT traversal relay (`https://relay.example.org`). It helps with hole punching
    /// and serves as an end-to-end encrypted fallback when no direct link is possible.
    #[arg(long, env = "AMANAD_RELAY")]
    relay: Option<String>,
    /// Certificate (PEM) of an authority to trust for the relay, in addition to the usual
    /// authorities: for a relay with a self-signed certificate or one from a private authority.
    #[arg(long, env = "AMANAD_RELAY_CA", requires = "relay")]
    relay_ca: Option<PathBuf>,
    /// UDP address-discovery port of the relay (QUIC), if it offers one.
    #[arg(long, env = "AMANAD_RELAY_QUIC_PORT", requires = "relay")]
    relay_quic_port: Option<u16>,
    /// File containing the relay's access token, if it requires one.
    #[arg(long, env = "AMANAD_RELAY_TOKEN_FILE", requires = "relay")]
    relay_token_file: Option<PathBuf>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum CongestionArg {
    Cubic,
    Bbr,
}

/// The settings a configuration file may hold: those of `amanad run` that have an environment
/// variable (all but the one-shot flags), except the file's own path.
fn setting_keys() -> std::collections::BTreeSet<String> {
    use clap::Args;
    let definition = RunArgs::augment_args(clap::Command::new("amanad"));
    let mut keys = amana_app::daemon_config::keys_of(
        definition
            .get_arguments()
            .filter_map(|a| a.get_env())
            .map(|name| name.to_string_lossy().into_owned()),
    );
    keys.remove("config");
    keys
}

/// Applies the configuration file, if any, before the command line is read for good: its values
/// become the environment variables that the options already understand (see `daemon_config`).
fn apply_config_file() -> Result<(), String> {
    // A first, tolerant reading, only to know which file and which data directory.
    let Ok(probe) = Cli::try_parse() else {
        return Ok(());
    };
    let Command::Run(args) = probe.command else {
        return Ok(());
    };
    let data_dir = probe.data_dir.unwrap_or_else(default_data_dir);
    let Some(path) = amana_app::daemon_config::locate(args.config.as_deref(), &data_dir)? else {
        return Ok(());
    };
    let keys = setting_keys();
    let applied = amana_app::daemon_config::apply(&path, &keys)?;
    eprintln!(
        "amanad: configuration read from {} ({applied} setting(s))",
        path.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    if let Err(message) = apply_config_file() {
        eprintln!("amanad: {message}");
        return ExitCode::FAILURE;
    }
    let cli = Cli::parse();
    let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
    match cli.command {
        Command::Completions { shell } => {
            amana_app::print_completions(shell, &mut <Cli as clap::CommandFactory>::command());
            ExitCode::SUCCESS
        }
        Command::Run(args) => match run(&data_dir, *args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("amanad: {message}");
                ExitCode::FAILURE
            }
        },
    }
}

/// Where the bootstrap list comes from and how it is checked.
struct BootstrapSettings {
    url: String,
    key: amana_crypto::VerifyingKey,
    cache: PathBuf,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn bootstrap_settings(
    args: &RunArgs,
    data_dir: &Path,
) -> Result<Option<BootstrapSettings>, String> {
    if args.no_bootstrap {
        return Ok(None);
    }
    let key = match &args.bootstrap_key {
        Some(hex_key) => amana_bootstrap::parse_key(hex_key)
            .ok_or("--bootstrap-key: 64 hexadecimal characters expected")?,
        None => amana_bootstrap::pinned_key(),
    };
    Ok(Some(BootstrapSettings {
        url: args.bootstrap_url.clone(),
        key,
        cache: data_dir.join("bootstrap-list.json"),
    }))
}

/// Fetches the signed list now and then a day apart; its directory nodes are handed to the node.
/// A failure is not fatal: the cached list (or the flags) remain.
fn spawn_bootstrap_refresh(
    node: Arc<Node>,
    settings: BootstrapSettings,
    shutdown: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut last_serial = 0;
        while !shutdown.load(std::sync::atomic::Ordering::SeqCst) {
            let mut wait = 24 * 3600;
            let cache = amana_bootstrap::Cache {
                path: &settings.cache,
            };
            match amana_bootstrap::refresh(&settings.url, &cache, &settings.key, unix_now()) {
                Ok(list) => {
                    let added = node.directory_add_nodes(&list.directory_nodes);
                    if list.serial != last_serial {
                        last_serial = list.serial;
                        eprintln!(
                            "amanad: bootstrap list {}: {} directory node(s) ({added} new), {} relay(s)",
                            list.serial,
                            list.directory_nodes.len(),
                            list.relays.len()
                        );
                    }
                }
                Err(e) => {
                    eprintln!("amanad: bootstrap list: {e}");
                    wait = 600;
                }
            }
            // A day, or a retry in ten minutes after a failure; woken early by the shutdown.
            for _ in 0..wait {
                if shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    });
}

fn run(data_dir: &Path, args: RunArgs) -> Result<(), String> {
    match amana_shared_kernel::memory::configure(args.memory_mb) {
        Some(o) => eprintln!(
            "amanad: memory objective {} MB ({})",
            o.bytes >> 20,
            o.source.describe()
        ),
        None => {
            eprintln!("amanad: no memory objective (none given, none found): default thresholds")
        }
    }
    amana_shared_kernel::memory::watch();
    let bootstrap = bootstrap_settings(&args, data_dir)?;
    let source = PassphraseSource::from_flags(args.passphrase_file, args.passphrase_stdin);
    let passphrase = read_passphrase(&source, "Passphrase: ", false)?;
    let node = Arc::new(Node::open(data_dir, &passphrase).map_err(|e| e.to_string())?);
    drop(passphrase);
    if let Some(gib) = args.hosting_quota_gib {
        node.set_hosting_quota(gib.saturating_mul(1024 * 1024 * 1024));
    }
    node.set_replication_factor(args.replication);
    node.apply_limits_now();
    node.start_maintenance(amana_node::MaintenanceOptions {
        scrub_interval: Duration::from_secs(args.scrub_interval_days * 24 * 3600),
    })
    .map_err(|e| format!("starting maintenance: {e}"))?;
    let plugins = Arc::new(load_plugins(args.plugins_file.as_deref(), data_dir)?);
    start_hooks(&node, args.no_thumbnails, &plugins, data_dir)?;

    let socket = args.socket.unwrap_or_else(|| socket_path(data_dir));
    let listener =
        control::bind_socket(&socket).map_err(|e| format!("socket {}: {e}", socket.display()))?;

    let status = node.status();
    eprintln!(
        "amanad: node {} unlocked, listening on {}",
        &status.member_id[..8],
        socket.display()
    );

    // The network's async runtime lives as long as the daemon.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        // The node's disk calls run on blocking threads, one per request in flight, and a slow
        // disk (a network share) keeps them waiting: without a cap each waiting request opened a
        // thread, and each thread kept a heap of its own. The others wait their turn.
        .max_blocking_threads(32)
        .thread_name("amana-net")
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    // SIGTERM (systemd, launchd, `docker stop`) and SIGINT (Ctrl-C) end the daemon cleanly, like
    // `amana stop`: accounts and network stopped, socket removed. Without a handler, a daemon
    // running as a container's first process would ignore SIGTERM.
    let shutdown = Arc::new(AtomicBool::new(false));
    for kind in [
        tokio::signal::unix::SignalKind::terminate(),
        tokio::signal::unix::SignalKind::interrupt(),
    ] {
        let shutdown = shutdown.clone();
        runtime.spawn(async move {
            if let Ok(mut stream) = tokio::signal::unix::signal(kind) {
                stream.recv().await;
                eprintln!("amanad: stop signal received, shutting down");
                shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
    }
    let mut account_net: Option<NetOptions> = None;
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
        options.serve_directory = args.serve_directory;
        options.directory_seeds = args.directory_nodes.clone();
        // The last list we accepted gives a first set of directory nodes at once.
        if let Some(settings) = &bootstrap {
            let cache = amana_bootstrap::Cache {
                path: &settings.cache,
            };
            if let Some(list) = cache.load(&settings.key, unix_now()) {
                options.directory_seeds.extend(list.directory_nodes);
            }
        }
        options.audit_interval = Duration::from_secs(args.audit_interval_hours * 3600);
        if let Some(url) = &args.relay {
            let mut relay = amana_node::RelaySettings::new(url.clone());
            relay.quic_port = args.relay_quic_port;
            if let Some(file) = &args.relay_token_file {
                let token = std::fs::read_to_string(file)
                    .map_err(|e| format!("reading the relay token: {e}"))?;
                relay.auth_token = Some(token.trim().to_string());
            }
            if let Some(file) = &args.relay_ca {
                relay.extra_ca_pem = Some(
                    std::fs::read(file)
                        .map_err(|e| format!("reading the relay certificate: {e}"))?,
                );
            }
            options.relay = Some(relay);
        }
        // Accounts listen on the same interfaces as the daemon, on ports chosen by the system.
        let mut for_accounts = options.clone();
        for address in &mut for_accounts.listen {
            address.set_port(0);
        }
        for_accounts.advertise = Vec::new();
        for_accounts.portmap = options.portmap;
        account_net = Some(for_accounts);
        let info = node
            .start_network(runtime.handle().clone(), options)
            .map_err(|e| {
                format!(
                    "starting the network: {e}\n\
                 (is another node already listening on this port? choose one with --listen, \
                 or disable the network with --no-network)"
                )
            })?;
        eprintln!(
            "amanad: network active, device {}, addresses: {}",
            &info.device[..8],
            info.addresses.join(", ")
        );
        eprintln!("amanad: to be reached, give out the ticket from `amana net info`");
        if let Some(settings) = bootstrap {
            spawn_bootstrap_refresh(node.clone(), settings, shutdown.clone());
        }
    } else {
        eprintln!("amanad: network disabled (--no-network)");
    }

    // Family accounts: each is a node of its own, started like this one.
    let launcher: AccountLauncher = {
        let handle = runtime.handle().clone();
        let scrub_interval = Duration::from_secs(args.scrub_interval_days * 24 * 3600);
        let no_thumbnails = args.no_thumbnails;
        let plugins = plugins.clone();
        let data_dir = data_dir.to_path_buf();
        Arc::new(move |account: &Arc<Node>| {
            account.apply_limits_now();
            // A plugin reads the files of the accounts it works for: only those that asked.
            let for_accounts: Vec<_> = plugins
                .iter()
                .filter(|p| p.family_accounts)
                .cloned()
                .collect();
            start_hooks(account, no_thumbnails, &for_accounts, &data_dir)
                .map_err(amana_node::NodeError::Corrupted)?;
            account
                .start_maintenance(amana_node::MaintenanceOptions { scrub_interval })
                .map_err(amana_node::NodeError::Io)?;
            if let Some(options) = &account_net {
                account.start_network(handle.clone(), options.clone())?;
            }
            Ok(())
        })
    };
    let kdf = if args.insecure_fast_kdf {
        amana_node::KdfParams::INSECURE_FAST
    } else {
        amana_node::KdfParams::STRONG
    };
    node.enable_accounts(launcher, kdf)
        .map_err(|e| format!("accounts: {e}"))?;
    if let Some(dir) = &args.account_passphrase_dir {
        node.accounts_unlock_from(dir)
            .map_err(|e| format!("accounts: {e}"))?;
    }

    let web = match args.web {
        Some(address) => {
            let listener = std::net::TcpListener::bind(address)
                .map_err(|e| format!("web interface on {address}: {e}"))?;
            eprintln!("amanad: web interface on http://{address}/");
            if !address.ip().is_loopback() {
                eprintln!(
                    "amanad: warning: {address} is not a loopback address and the web interface \
                     speaks plain HTTP: put a reverse proxy with TLS in front of it"
                );
            }
            let (node, shutdown) = (node.clone(), shutdown.clone());
            Some(std::thread::spawn(move || {
                if let Err(e) = amana_web::serve(node, listener, shutdown) {
                    eprintln!("amanad: web interface stopped: {e}");
                }
            }))
        }
        None => None,
    };

    let result = control::serve(node.clone(), listener, shutdown.clone())
        .map_err(|e| format!("server: {e}"));
    // `control::serve` returns on `amana stop` too, which does not set the signal flag.
    shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
    // The stop below waits for the web interface (its open connections), the accounts and the
    // network, and any of them can hang on a client or a disk that does not answer. The service
    // manager gives up after 30 s and kills the process wherever it is, in the middle of a write,
    // with the socket file left behind: end it ourselves before that, with the socket removed.
    {
        let socket = socket.clone();
        let _ = std::thread::Builder::new()
            .name("amana-stop".into())
            .spawn(move || {
                std::thread::sleep(STOP_DEADLINE);
                eprintln!("amanad: the stop took more than {STOP_DEADLINE:?}, leaving now");
                let _ = fs::remove_file(&socket);
                std::process::exit(0);
            });
    }
    if let Some(web) = web {
        let _ = web.join();
    }
    node.accounts_stop();
    node.stop_network();
    let _ = fs::remove_file(&socket);
    eprintln!("amanad: stopped");
    result
}

/// How long the stop may take before the daemon ends itself (the service files give it 30 s).
const STOP_DEADLINE: Duration = Duration::from_secs(20);

/// The plugins declared in the plugins file (the one asked for, else `plugins.toml` in the data
/// directory if there is one).
fn load_plugins(
    asked: Option<&Path>,
    data_dir: &Path,
) -> Result<Vec<amana_plugins::PluginSpec>, String> {
    match asked {
        Some(path) => amana_plugins::load(path),
        None => {
            let default = data_dir.join("plugins.toml");
            if default.is_file() {
                amana_plugins::load(&default)
            } else {
                Ok(Vec::new())
            }
        }
    }
}

/// The hooks of a node: what reacts to the changes in its files.
fn start_hooks(
    node: &Arc<Node>,
    no_thumbnails: bool,
    plugins: &[amana_plugins::PluginSpec],
    data_dir: &Path,
) -> Result<(), String> {
    let mut hooks: Vec<Arc<dyn amana_node::Hook>> = Vec::new();
    if !no_thumbnails {
        hooks.push(amana_photos::Thumbnailer::hook());
        hooks.push(amana_photos::index::IndexHook::hook());
    }
    let scratch = data_dir.join("plugin-scratch");
    for spec in plugins {
        hooks.push(amana_plugins::ExternalPlugin::hook(spec.clone(), &scratch));
    }
    if hooks.is_empty() {
        return Ok(());
    }
    node.start_hooks(hooks)
        .map_err(|e| format!("starting the hooks: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The documented example lists real settings only: a flag renamed in the code but not in
    /// the example would mislead, and a new one is a new key without anything else to do.
    #[test]
    fn the_example_configuration_only_uses_settings_that_exist() {
        let example = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/amanad.example.toml"),
        )
        .unwrap();
        // Uncomment each setting line, then read the whole file as the daemon would.
        let uncommented: String = example
            .lines()
            .map(|l| match l.strip_prefix("# ") {
                Some(rest)
                    if rest.split_once(" = ").is_some_and(|(key, _)| {
                        !key.is_empty() && key.chars().all(|c| c.is_ascii_lowercase() || c == '_')
                    }) =>
                {
                    rest
                }
                _ => l,
            })
            .map(|l| format!("{l}\n"))
            .collect();
        let settings = amana_app::daemon_config::to_env(&uncommented, &setting_keys()).unwrap();
        assert!(settings.len() >= 20, "{} settings", settings.len());
    }

    /// Every setting of the daemon can be given as an environment variable: containers rely on it.
    #[test]
    fn every_setting_but_the_one_shot_flags_has_an_environment_variable() {
        use clap::CommandFactory;
        let run = Cli::command()
            .find_subcommand("run")
            .expect("run subcommand")
            .clone();
        let without_env: Vec<&str> = run
            .get_arguments()
            .filter(|a| a.get_env().is_none())
            .map(|a| a.get_id().as_str())
            .collect();
        for flag in &without_env {
            assert!(
                ["passphrase_stdin", "insecure_fast_kdf", "help", "version"].contains(flag),
                "`{flag}` has no AMANAD_* environment variable"
            );
        }
    }
}

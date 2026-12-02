//! `amana`: the node's command-line interface.
//!
//! Exit codes: 0 success, 1 error (message on stderr), 2 incorrect usage, 3 daemon unreachable.

use std::{
    io::{self, IsTerminal, Read},
    path::{Path, PathBuf},
    process::ExitCode,
};

use amana_app::{
    default_data_dir, human_size, read_passphrase, read_secret_file, socket_path, PassphraseSource,
};
use amana_node::{
    control::{self, Reply, Request, Response},
    KdfParams, Node,
};
use clap::{Args, Parser, Subcommand};
use serde_json::json;

#[derive(Parser)]
#[command(name = "amana", version, about = "Amana node command line")]
struct Cli {
    /// Data directory (default: $AMANA_DATA_DIR or ~/.amana).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    /// Daemon socket (default: <data>/run/amanad.sock).
    #[arg(long, global = true)]
    socket: Option<PathBuf>,

    /// JSON output, for scripts.
    #[arg(long, global = true)]
    json: bool,

    /// Work on a **remote** node instead of the local daemon: its `amana-peer:` ticket (see
    /// `amana net info` on that node). The key of this client must have been authorized there
    /// (`amana remote init`, then `amana remote authorize` on the node).
    #[arg(long, global = true, env = "AMANA_REMOTE", hide_env_values = true)]
    remote: Option<String>,

    /// This client's key file (default: $AMANA_CLIENT_KEY or ~/.config/amana/client.key).
    #[arg(long, global = true)]
    client_key: Option<PathBuf>,

    /// Relay to reach a remote node that is not directly reachable (`https://relay.example.org`).
    #[arg(long, global = true, requires = "remote")]
    relay: Option<String>,
    /// File containing the relay's access token, if it requires one.
    #[arg(long, global = true, requires = "relay")]
    relay_token_file: Option<PathBuf>,
    /// UDP address-discovery port of the relay (QUIC), if it offers one.
    #[arg(long, global = true, requires = "relay")]
    relay_quic_port: Option<u16>,
    /// Certificate (PEM) of an authority to trust for the relay.
    #[arg(long, global = true, requires = "relay")]
    relay_ca: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum ServiceCommand {
    /// Install the daemon as a service. It asks what it needs to know (or take the answers from
    /// flags), shows what it is about to do, and does it only once you agree.
    Install(ServiceInstallArgs),
    /// Remove the service. Your data, settings and passphrase file are kept.
    Uninstall(ServiceScopeArgs),
    /// Show whether the service is running.
    Status(ServiceScopeArgs),
}

#[derive(Args)]
struct ServiceScopeArgs {
    /// The system service, which runs at boot as a dedicated user (needs root, Linux only).
    #[arg(long, conflicts_with = "user")]
    system: bool,
    /// The service of the current user.
    #[arg(long)]
    user: bool,
    /// Do not ask: take the flags and the defaults, and go ahead.
    #[arg(long, short = 'y')]
    yes: bool,
    /// Write or remove the files but run no command (systemctl, launchctl, ...).
    #[arg(long, hide = true)]
    files_only: bool,
}

#[derive(Args)]
struct ServiceInstallArgs {
    #[command(flatten)]
    scope: ServiceScopeArgs,
    /// File that holds the node's passphrase (first line), which the service will read.
    #[arg(long, conflicts_with = "passphrase_stdin")]
    passphrase_file: Option<PathBuf>,
    /// Read the node's passphrase from standard input and store it for the service (a file only
    /// the service's user can read).
    #[arg(long)]
    passphrase_stdin: bool,
    /// Create the node (`amana init`) if there is none in the data directory yet; needs the
    /// passphrase and prints the recovery phrase.
    #[arg(long)]
    create_node: bool,
    /// Rendezvous service (`https://rendezvous.example.org`).
    #[arg(long)]
    rendezvous_url: Option<String>,
    /// NAT traversal relay (`https://relay.example.org:8443`).
    #[arg(long)]
    relay_url: Option<String>,
    /// UDP address-discovery port of the relay.
    #[arg(long)]
    relay_udp_port: Option<u16>,
    /// File that holds the relay's access token.
    #[arg(long)]
    relay_token_path: Option<PathBuf>,
    /// Space offered to each member to host their backups, in GiB.
    #[arg(long)]
    hosting_quota_gib: Option<u64>,
    /// Install it without starting it.
    #[arg(long)]
    no_start: bool,
    /// Linux user service: keep it running when you are logged out.
    #[arg(long)]
    linger: bool,
    /// Show what would be done, and do nothing.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct PassphraseArgs {
    /// Read the passphrase from this file (first line).
    #[arg(long)]
    passphrase_file: Option<PathBuf>,
    /// Read the passphrase from standard input.
    #[arg(long)]
    passphrase_stdin: bool,
    /// Very weak key-derivation parameters. **Tests only.**
    #[arg(long, hide = true)]
    insecure_fast_kdf: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Create a node and print the recovery phrase (once).
    Init(PassphraseArgs),
    /// Recreate a node from the 24-word recovery phrase.
    Recover {
        /// Read the recovery phrase from this file (otherwise hidden prompt).
        #[arg(long)]
        mnemonic_file: Option<PathBuf>,
        #[command(flatten)]
        passphrase: PassphraseArgs,
    },
    /// Print the shell completion script (bash, zsh, fish, elvish or powershell).
    Completions {
        /// The shell to generate completions for.
        shell: clap_complete::Shell,
    },
    /// Check whether a newer release exists, and say how to update.
    Update,
    /// Run the daemon as a service (systemd, launchd): guided installation, removal, status.
    #[command(subcommand)]
    Service(ServiceCommand),
    /// Node status.
    Status,
    /// Your public identity, and the token to hand out to receive a share.
    Whoami,
    /// Stop the daemon.
    Stop,
    /// Thin client: remote access to a node (`--remote`), and who may use it.
    #[command(subcommand)]
    Remote(RemoteCommand),
    /// Manage spaces.
    #[command(subcommand)]
    Space(SpaceCommand),
    /// Manage files.
    #[command(subcommand)]
    Files(FilesCommand),
    /// Manage communities.
    #[command(subcommand)]
    Community(CommunityCommand),
    /// Network: peers, synchronization.
    #[command(subcommand)]
    Net(NetCommand),
    /// What this node hosts for other members.
    Hosting,
    /// Disk usage and quotas: free space, what this node stores for itself, what it hosts for
    /// others.
    Usage,
    /// Accounts of a family on this daemon (administrator): create, list, quotas, remove.
    #[command(subcommand)]
    Account(AccountCommand),
    /// Share your spaces with the other accounts of the daemon, and place them under the
    /// administrator's care. As the administrator (no --remote) it acts on the administrator's
    /// own spaces.
    #[command(subcommand)]
    Family(FamilyCommand),
    /// Quotas: how much this node stores for itself, and how much it offers to others.
    #[command(subcommand)]
    Quota(QuotaCommand),
    /// Rate limits and time windows.
    #[command(subcommand)]
    Limits(LimitsCommand),
    /// Group small chunks into pack files (fewer inodes, less wasted space) and compact packs
    /// that are too empty. The daemon does this on its own after each integrity check.
    Pack {
        /// Only measure usage (loose chunks, packed chunks, dead bytes).
        #[arg(long)]
        stats: bool,
    },
    /// Retention: how many versions to keep, and the maximum read-cache size.
    #[command(subcommand)]
    Retention(RetentionCommand),
    /// Storage integrity: state of the background integrity check (`--now`: start it and wait
    /// for it to finish; it re-reads every chunk, at the pace of the disk budget).
    Verify {
        #[arg(long)]
        now: bool,
    },
    /// Delete orphan chunks (no longer referenced by any version of your spaces).
    Gc {
        /// Count what would be deleted, without deleting anything.
        #[arg(long)]
        dry_run: bool,
        /// Also ask hosts to forget your orphan chunks. Risky if another of your devices creates
        /// spaces that this node does not know about yet.
        #[arg(long)]
        hosted: bool,
        /// Do not delete what arrived less than N hours ago.
        #[arg(long, default_value_t = 1)]
        grace_hours: u64,
    },
    /// Check that the hosts of your spaces really hold your data (presence challenges on a
    /// sample of chunks), and resend what is missing.
    Audit {
        /// Chunks challenged per host and per space.
        #[arg(long, default_value_t = amana_node::DEFAULT_AUDIT_SAMPLE)]
        sample: usize,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Subcommand)]
enum FamilyCommand {
    /// Share one of your spaces (read-only) with accounts: `--with alice,bob`, or `--with all`.
    /// The grants are delivered and accepted at once: nothing to copy and paste.
    Share {
        space: String,
        #[arg(long, value_delimiter = ',', required = true)]
        with: Vec<String>,
        /// Also grant access to versions encrypted with old keys.
        #[arg(long)]
        history: bool,
    },
    /// Stop sharing one of your spaces with accounts. The space key rotates.
    Unshare {
        space: String,
        #[arg(long, value_delimiter = ',', required = true)]
        from: Vec<String>,
    },
    /// Who can read one of your spaces.
    Readers { space: String },
    /// Place one of your spaces under the administrator's care (`on`) or take it back (`off`).
    /// While it is, the administrator can read it (they receive its keys, which makes it
    /// recoverable) and can share and unshare it for you. Anything not placed under their care
    /// stays closed to them. Only you can do this: run it with --remote.
    Manage { space: String, state: Switch },
}

#[derive(Subcommand)]
enum AccountCommand {
    /// Share a space of the administrator, or of an account that placed it under the
    /// administrator's care, with accounts.
    Share {
        /// `admin`, or the account that owns the space.
        owner: String,
        space: String,
        #[arg(long, value_delimiter = ',', required = true)]
        with: Vec<String>,
        #[arg(long)]
        history: bool,
    },
    /// Stop sharing such a space with accounts.
    Unshare {
        owner: String,
        space: String,
        #[arg(long, value_delimiter = ',', required = true)]
        from: Vec<String>,
    },
    /// Who can read such a space.
    Readers { owner: String, space: String },
    /// Reserve an account for a family member and print the token they enroll with. They choose
    /// their own passphrase and are the only ones shown their recovery phrase.
    Create {
        /// Lowercase letters, digits and dashes (for example `alice`).
        name: String,
        /// How long the token stays valid, in hours (default 24).
        #[arg(long)]
        ttl_hours: Option<u64>,
        /// Community the account joins (default: the only one, or a new "Family").
        #[arg(long)]
        community: Option<String>,
    },
    /// The accounts, what each stores and hosts, the limits they share and recent events.
    List,
    /// Show or change an account's quotas (`none` removes a limit).
    Quota {
        name: String,
        /// Most the account stores for its own member.
        #[arg(long)]
        storage: Option<String>,
        /// Quota the account offers to each other member.
        #[arg(long)]
        hosting_member: Option<String>,
        /// Most the account hosts for other members together.
        #[arg(long)]
        hosting_total: Option<String>,
    },
    /// Stop an account and forget its key: its owner must unlock it again.
    Lock { name: String },
    /// Delete an account and ALL ITS DATA. Repeat the name with --confirm.
    Remove {
        name: String,
        #[arg(long)]
        confirm: Option<String>,
    },
}

#[derive(Subcommand)]
enum RemoteCommand {
    /// On the client: create this machine's key (once) and print it, to be authorized on the node.
    Init,
    /// Join a daemon with the token the administrator gave you: choose your passphrase, receive
    /// your recovery phrase (shown once) and get the address to use with `--remote`.
    Enroll {
        /// The `amana-enroll:` token.
        token: String,
        /// Read the new passphrase from this file instead of asking for it.
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
    },
    /// Unlock your account after the daemon restarted (it asks for your passphrase).
    Unlock {
        /// Read the passphrase from this file instead of asking for it.
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
    },
    /// On the node: let a client key use the remote control channel.
    Authorize {
        /// The client's key, as printed by `amana remote init` (64 hexadecimal characters).
        key: String,
        /// A name to recognize it by (for example "laptop").
        #[arg(long, default_value = "client")]
        label: String,
    },
    /// On the node: remove a client (start of its key, at least 8 characters).
    Revoke { key: String },
    /// On the node: list the authorized clients.
    List,
}

#[derive(Subcommand)]
enum RetentionCommand {
    /// Show the policy and, per space, the versions whose data is kept.
    Show,
    /// Set the policy (`all` removes a limit). A version is kept if it is the latest, among the
    /// last N, OR newer than D days. The history (dates and signatures) is always kept: only
    /// the data of old versions is released by `amana gc` (or the automatic garbage collection
    /// after each integrity check).
    Set {
        /// Keep at least the last N versions (`all`: no limit).
        #[arg(long)]
        versions: Option<String>,
        /// Keep versions newer than D days (`all`: no limit).
        #[arg(long)]
        days: Option<String>,
        /// Maximum read-cache size, e.g. `20G` (`all`: no limit).
        #[arg(long)]
        cache_max: Option<String>,
    },
    /// Keep everything, with no cache cap (default behavior).
    Clear,
}

#[derive(Subcommand)]
enum QuotaCommand {
    /// Show the quotas in force.
    Show,
    /// Change some quotas, leaving the others (`none` removes a limit). Sizes: `500M`, `20G`.
    Set {
        /// Most this node stores for its own member (spaces, versions, read cache). A write
        /// beyond it is refused.
        #[arg(long)]
        storage: Option<String>,
        /// Quota offered to each other member to host their backups (default 50G).
        #[arg(long)]
        hosting_member: Option<String>,
        /// Most this node hosts for all other members together.
        #[arg(long)]
        hosting_total: Option<String>,
        /// Most all the accounts of the daemon host together.
        #[arg(long)]
        pool_total: Option<String>,
        /// Free disk space that hosting must always leave.
        #[arg(long)]
        min_free: Option<String>,
    },
    /// Give one member a hosting quota of their own (`default` removes it). The member is the
    /// 64-character identifier, or the start (8 characters or more) of one that hosts here.
    Member { member: String, size: String },
}

#[derive(Subcommand)]
enum LimitsCommand {
    /// Show the limits in effect, the time windows and the volume transferred.
    Show,
    /// Set the default limits (outside time windows). Rates: `500K`, `2M`, `unlimited`, `pause`
    /// (K, M, G are powers of 1024, per second).
    Set {
        /// Disk rate of background tasks (integrity check, garbage collection). Default: 20M.
        #[arg(long)]
        disk: Option<String>,
        /// Send rate (what this node serves and deposits with others).
        #[arg(long)]
        up: Option<String>,
        /// Receive rate.
        #[arg(long)]
        down: Option<String>,
    },
    /// Add a time window (node local time). The first matching window wins.
    Add {
        /// Window name.
        name: String,
        /// Days on which it starts: `mon-fri`, `sat,sun`, `all`.
        #[arg(long, default_value = "all")]
        days: String,
        /// Start (HH:MM).
        #[arg(long)]
        from: String,
        /// End, exclusive (HH:MM, up to 24:00). Before the start: the window crosses midnight.
        #[arg(long)]
        to: String,
        #[arg(long)]
        up: Option<String>,
        #[arg(long)]
        down: Option<String>,
        /// Suspend all data transfers during the window.
        #[arg(long, conflicts_with_all = ["up", "down"])]
        pause: bool,
    },
    /// Remove a time window by name.
    Remove { name: String },
    /// Remove all limits and time windows.
    Clear,
}

#[derive(Subcommand)]
enum NetCommand {
    /// This node's network identity and the ticket to hand out so others can connect to it.
    Info,
    /// Add a peer from its ticket (`amana-peer:…`, or `-` for standard input), or by looking it
    /// up by identity in the rendezvous service (`--member`).
    Add {
        #[arg(required_unless_present = "member", conflicts_with = "member")]
        ticket: Option<String>,
        /// Member identity (hexadecimal public key or `amana-member:…` token): its node is looked
        /// up in the rendezvous service (the daemon must have been started with `--rendezvous`).
        /// No ticket to exchange.
        #[arg(long)]
        member: Option<String>,
        /// Connect to this address (ip:port) instead of the ticket's, repeatable. Useful behind a
        /// port forward.
        #[arg(long = "via")]
        via: Vec<std::net::SocketAddr>,
    },
    /// Remove a peer (start of its device id, at least 8 characters).
    Remove { peer: String },
    /// Synchronize now: rosters, versions of shared spaces, replication.
    Sync,
}

#[derive(Subcommand)]
enum SpaceCommand {
    /// Create a space.
    Create { name: String },
    /// List spaces.
    List,
    /// Share a space read-only with a member (`amana-member:…` token).
    Share {
        space: String,
        /// Recipient's identity token (`-` to read it from standard input).
        member: String,
        /// Also grant access to versions encrypted with old keys.
        #[arg(long)]
        history: bool,
    },
    /// Accept a received share (`amana-grant:…` token, or `-` for standard input).
    Accept {
        grant: String,
        /// Local name of the space (default: derived from the share).
        #[arg(long)]
        name: Option<String>,
    },
    /// Download a full local copy of a shared space (and serve it to others again).
    Pull { space: String },
    /// List the readers of a space.
    Readers { space: String },
    /// Remove a reader and rotate the space key (start of its id: at least 8 characters).
    /// Prints the new shares to hand to the remaining readers.
    Revoke { space: String, member: String },
}

#[derive(Subcommand)]
enum FilesCommand {
    /// Add (or replace) a local file in a space.
    Add {
        space: String,
        /// Local file to upload.
        source: PathBuf,
        /// Path in the space (default: file name).
        #[arg(long = "as")]
        path: Option<String>,
    },
    /// Fetch a file from the space into a local file.
    Get {
        space: String,
        path: String,
        dest: PathBuf,
        /// Overwrite the destination if it exists.
        #[arg(long)]
        force: bool,
    },
    /// List a folder of the space.
    Ls {
        space: String,
        #[arg(default_value = "")]
        path: String,
    },
    /// Delete a file or folder (the history keeps it).
    Rm { space: String, path: String },
    /// Create an empty folder (and the folders above it).
    Mkdir { space: String, path: String },
    /// Rename or move a file or folder inside a space (nothing is replaced).
    Mv {
        space: String,
        from: String,
        to: String,
    },
    /// Version history of a space.
    History { space: String },
}

#[derive(Subcommand)]
enum CommunityCommand {
    /// Found a community of which you are the administrator.
    Create { name: String },
    /// List communities.
    List,
    /// Create a single-use invitation (administrators).
    Invite {
        community: String,
        /// Validity period, in minutes.
        #[arg(long, default_value_t = 60)]
        minutes: u64,
    },
    /// Answer a received invitation (`amana-invite:…` token, or `-` for standard input).
    Join { invitation: String },
    /// Admit an applicant (`amana-join:…` token) after checking its fingerprint.
    Admit {
        community: String,
        request: String,
        /// Fingerprint announced by the applicant. Without this option, you are asked for it.
        #[arg(long)]
        fingerprint: Option<String>,
    },
    /// Complete your membership with the received certificate (`amana-welcome:…` token).
    Accept { welcome: String },
    /// List the members of a community.
    Members { community: String },
    /// Remove a member (start of its id: at least 8 characters).
    Remove { community: String, member: String },
    /// Export the roster to synchronize another member.
    Export { community: String },
    /// Import the roster received from another member (`amana-roster:…` token).
    Import { community: String, roster: String },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let data_dir = cli.data_dir.clone().unwrap_or_else(default_data_dir);
    let result = match &cli.command {
        Command::Init(args) => init(&data_dir, args, cli.json),
        Command::Completions { shell } => {
            amana_app::print_completions(*shell, &mut <Cli as clap::CommandFactory>::command());
            Ok(())
        }
        Command::Update => update(cli.json),
        Command::Service(command) => service_command(&cli, command),
        Command::Recover {
            mnemonic_file,
            passphrase,
        } => recover(&data_dir, mnemonic_file.as_deref(), passphrase, cli.json),
        Command::Community(CommunityCommand::Admit {
            community,
            request,
            fingerprint,
        }) => {
            let socket = cli.socket.clone().unwrap_or_else(|| socket_path(&data_dir));
            admit(
                &socket,
                community,
                request,
                fingerprint.as_deref(),
                cli.json,
            )
        }
        Command::Remote(RemoteCommand::Init) => remote_init(&cli),
        Command::Remote(RemoteCommand::Enroll {
            token,
            passphrase_file,
        }) => remote_enroll(&cli, token, passphrase_file.as_deref()),
        Command::Remote(RemoteCommand::Unlock { passphrase_file }) => {
            remote_unlock(&cli, passphrase_file.as_deref())
        }
        Command::Retention(command) => {
            let socket = cli.socket.clone().unwrap_or_else(|| socket_path(&data_dir));
            retention(&socket, command, cli.json)
        }
        Command::Limits(command) => {
            let socket = cli.socket.clone().unwrap_or_else(|| socket_path(&data_dir));
            limits(&socket, command, cli.json)
        }
        Command::Quota(command) => {
            let socket = cli.socket.clone().unwrap_or_else(|| socket_path(&data_dir));
            quota(&socket, command, cli.json)
        }
        Command::Family(FamilyCommand::Manage { .. }) if cli.remote.is_none() => {
            Err(Failure::Message(
                "only the owner of a space can place it under the administrator's care: run this \
                 with --remote, as the account that owns it"
                    .into(),
            ))
        }
        Command::Account(AccountCommand::Quota {
            name,
            storage,
            hosting_member,
            hosting_total,
        }) => {
            let socket = cli.socket.clone().unwrap_or_else(|| socket_path(&data_dir));
            account_quota(
                &socket,
                name,
                [storage, hosting_member, hosting_total],
                cli.json,
            )
        }
        other if cli.remote.is_some() && !matches!(other, Command::Remote(_)) => {
            remote_command(&cli, other)
        }
        other => {
            let socket = cli.socket.clone().unwrap_or_else(|| socket_path(&data_dir));
            via_daemon(&socket, other, cli.json)
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Message(message)) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
        Err(Failure::DaemonUnreachable(socket)) => {
            eprintln!(
                "error: the daemon is not responding ({}).\n\
                 Start it with: amanad run",
                socket.display()
            );
            ExitCode::from(3)
        }
    }
}

enum Failure {
    Message(String),
    DaemonUnreachable(PathBuf),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Message(message)
    }
}

// ----- Local commands (no daemon) -----------------------------------------------------

fn kdf(args: &PassphraseArgs) -> KdfParams {
    if args.insecure_fast_kdf {
        eprintln!("warning: weakened key derivation (--insecure-fast-kdf), tests only");
        KdfParams::INSECURE_FAST
    } else {
        KdfParams::STRONG
    }
}

fn init(data_dir: &Path, args: &PassphraseArgs, as_json: bool) -> Result<(), Failure> {
    let source = PassphraseSource::from_flags(args.passphrase_file.clone(), args.passphrase_stdin);
    let passphrase = read_passphrase(&source, "Choose a passphrase: ", true)?;
    let (node, mnemonic) =
        Node::init(data_dir, &passphrase, kdf(args)).map_err(|e| e.to_string())?;
    let status = node.status();
    if as_json {
        println!(
            "{}",
            json!({
                "data_dir": data_dir,
                "member_id": status.member_id,
                "fingerprint": status.fingerprint,
                "mnemonic": mnemonic,
            })
        );
    } else {
        println!("Node created in {}", data_dir.display());
        println!("Identity: {}", status.fingerprint);
        println!();
        println!("RECOVERY PHRASE (24 words). Write it down on paper and keep it offline.");
        println!("It will never be shown again. Whoever holds it can take over your identity.");
        println!();
        println!("  {mnemonic}");
        println!();
        println!("Then start the daemon with: amanad run");
    }
    Ok(())
}

fn recover(
    data_dir: &Path,
    mnemonic_file: Option<&Path>,
    args: &PassphraseArgs,
    as_json: bool,
) -> Result<(), Failure> {
    let mnemonic = match mnemonic_file {
        Some(path) => read_secret_file(path)?,
        None => rpassword::prompt_password("Recovery phrase (24 words): ")
            .map_err(|e| format!("cannot read input ({e}); use --mnemonic-file"))?,
    };
    let source = PassphraseSource::from_flags(args.passphrase_file.clone(), args.passphrase_stdin);
    let passphrase = read_passphrase(&source, "New passphrase: ", true)?;
    let node = Node::recover(data_dir, mnemonic.trim(), &passphrase, kdf(args))
        .map_err(|e| e.to_string())?;
    let status = node.status();
    let spaces = node.spaces();
    if as_json {
        println!(
            "{}",
            json!({ "member_id": status.member_id, "recovered_spaces": spaces })
        );
    } else {
        println!("Identity recovered: {}", status.fingerprint);
        println!("{} space(s) recovered from local data.", spaces.len());
        println!("Start the daemon with: amanad run");
    }
    Ok(())
}

// ----- Thin client (--remote) ---------------------------------------------------------

fn client_key_path(cli: &Cli) -> PathBuf {
    if let Some(path) = &cli.client_key {
        return path.clone();
    }
    if let Some(path) = std::env::var_os("AMANA_CLIENT_KEY") {
        return PathBuf::from(path);
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"));
    config.join("amana").join("client.key")
}

/// `amana service ...`: the questions and the confirmation are here, the rest is in
/// `amana_app::service`.
fn service_command(cli: &Cli, command: &ServiceCommand) -> Result<(), Failure> {
    use amana_app::service::{self, apply, plan, wizard, Scope};
    use std::io::IsTerminal as _;

    let env = apply::detect_environment()?;
    let layout_of = |scope| service::Layout::of(env.platform, scope, &env);
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    // The scope of an installed service: the one asked for, or the only one there is.
    let installed = |args: &ServiceScopeArgs| -> Result<Scope, String> {
        if args.system {
            return Ok(Scope::System);
        }
        if args.user {
            return Ok(Scope::User);
        }
        let found: Vec<Scope> = [Scope::User, Scope::System]
            .into_iter()
            .filter(|s| env.platform == service::Platform::Linux || *s == Scope::User)
            .filter(|s| layout_of(*s).unit.exists())
            .collect();
        match found.as_slice() {
            [one] => Ok(*one),
            [] => Err("no amanad service is installed (see `amana service install`)".into()),
            _ => {
                Err("both a user and a system service exist: say which (--user or --system)".into())
            }
        }
    };
    let confirm = |question: &str, assume: bool| -> Result<bool, String> {
        if assume {
            Ok(true)
        } else if terminal {
            wizard::Ui::confirm(&mut wizard::TerminalUi, question, true)
        } else {
            Err("not a terminal: add --yes to go ahead (or --dry-run to only see the plan)".into())
        }
    };
    let run_plan = |plan: &plan::Plan, files_only: bool| -> Result<(), String> {
        println!("Doing it:");
        apply::apply(
            plan,
            &mut apply::SystemHost,
            files_only,
            &mut std::io::stdout(),
        )?;
        println!();
        for note in &plan.notes {
            println!("- {note}");
        }
        Ok(())
    };

    // A system service needs root. Rather than ask for `sudo amana ...`, run this very command
    // again through sudo (or doas), with the same arguments and the same terminal.
    let elevate = |why: &str| -> Result<(), Failure> {
        use amana_app::service::elevate;
        let exe =
            std::env::current_exe().map_err(|e| format!("cannot locate this program: {e}"))?;
        let args: Vec<String> = std::env::args().skip(1).collect();
        let Some(elevator) = elevate::find_elevator(elevate::on_path) else {
            return Err(elevate::manual_hint(&exe, &args).into());
        };
        println!(
            "{why} Running it again through {} (it may ask for your password).",
            elevator.program()
        );
        let keep: Vec<String> = ["AMANA_BINDIR"]
            .into_iter()
            .filter(|k| std::env::var_os(k).is_some())
            .map(String::from)
            .collect();
        let argv = elevate::command(elevator, &exe, &elevate::with_system_flag(&args), &keep);
        let status = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .status()
            .map_err(|e| format!("running {}: {e}", elevator.program()))?;
        // The elevated run did the work and said what happened: this one is done.
        std::process::exit(status.code().unwrap_or(1));
    };

    match command {
        ServiceCommand::Install(args) => {
            // Decide user or system first: a system service needs root, so everything else
            // (questions, node check, files) must happen in the elevated run.
            let interactive = terminal && !args.scope.yes;
            let scope = {
                let given = args
                    .scope
                    .system
                    .then_some(Scope::System)
                    .or(args.scope.user.then_some(Scope::User));
                let mut terminal_ui = wizard::TerminalUi;
                let mut ui: Option<&mut dyn wizard::Ui> = if interactive {
                    Some(&mut terminal_ui)
                } else {
                    None
                };
                wizard::choose_scope(&env, given, &mut ui)?
            };
            if scope == Scope::System && env.uid != 0 && env.platform == service::Platform::Linux {
                elevate("A system service is installed as root.")?;
            }
            let passphrase = if let Some(file) = &args.passphrase_file {
                if !file.is_file() {
                    return Err(
                        format!("the passphrase file {} does not exist", file.display()).into(),
                    );
                }
                Some(service::PassphraseSetup::ExistingFile(file.clone()))
            } else if args.passphrase_stdin {
                let secret = read_passphrase(&PassphraseSource::Stdin, "", false)?;
                Some(service::PassphraseSetup::Write(service::Secret::new(
                    secret,
                )))
            } else {
                None
            };
            let answers = wizard::Answers {
                scope: Some(scope),
                data_dir: cli.data_dir.clone(),
                passphrase,
                create_node: args.create_node.then_some(true),
                rendezvous: args.rendezvous_url.clone(),
                relay: args.relay_url.clone(),
                relay_quic_port: args.relay_udp_port,
                relay_token: args.relay_token_path.clone().map(service::RelayToken::File),
                hosting_quota_gib: args.hosting_quota_gib,
                start: args.no_start.then_some(false),
                linger: args.linger.then_some(true),
            };
            let mut ui = wizard::TerminalUi;
            let spec = wizard::complete(
                &env,
                answers,
                if interactive { Some(&mut ui) } else { None },
            )?;
            let plan = plan::install_plan(&spec)?;
            println!("\nThis will:\n{}", plan.describe());
            for step in &plan.steps {
                if let plan::Step::WriteFile { path, .. } = step {
                    if path.exists() {
                        println!("  (replacing the existing {})", path.display());
                    }
                }
            }
            if args.dry_run {
                println!("\n(dry run: nothing was changed)");
                for note in &plan.notes {
                    println!("- {note}");
                }
                return Ok(());
            }
            if !confirm("Go ahead?", args.scope.yes)? {
                return Err("cancelled: nothing was changed".to_string().into());
            }
            run_plan(&plan, args.scope.files_only)?;
        }
        ServiceCommand::Uninstall(args) => {
            let scope = installed(args)?;
            let layout = layout_of(scope);
            if scope == Scope::System && env.uid != 0 {
                elevate("Removing a system service needs root.")?;
            }
            let plan = plan::uninstall_plan(env.platform, scope, &layout, env.uid);
            println!("\nThis will:\n{}", plan.describe());
            if !confirm("Go ahead?", args.yes)? {
                return Err("cancelled: nothing was changed".to_string().into());
            }
            run_plan(&plan, args.files_only)?;
        }
        ServiceCommand::Status(args) => {
            let scope = installed(args)?;
            let argv = plan::status_command(env.platform, scope, env.uid);
            let status = std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .status()
                .map_err(|e| format!("running `{}`: {e}", argv.join(" ")))?;
            if !status.success() {
                return Err(format!("`{}` exited with {status}", argv.join(" ")).into());
            }
        }
    }
    Ok(())
}

/// `amana update`: one request to GitHub, on demand only.
fn update(as_json: bool) -> Result<(), Failure> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| format!("cannot locate the running executable: {e}"))?;
    let report = amana_app::update::check(env!("CARGO_PKG_VERSION"), &exe)?;
    if as_json {
        println!("{}", json!(report));
    } else {
        print!("{}", report.render());
    }
    Ok(())
}

fn remote_init(cli: &Cli) -> Result<(), Failure> {
    let path = client_key_path(cli);
    let key = amana_client::ClientKey::load_or_create(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let device = key.device_id().to_string();
    if cli.json {
        println!("{}", json!({ "key": device, "file": path }));
    } else {
        println!("Client key: {device}");
        println!("(private part stored in {}, mode 0600)\n", path.display());
        println!("On the node, authorize it with:");
        println!("  amana remote authorize {device} --label <name>");
        println!("Then use it with:");
        println!("  amana --remote <ticket from `amana net info`> status");
    }
    Ok(())
}

/// Network options of the thin client, from the global flags.
fn client_options(cli: &Cli) -> Result<amana_client::ClientOptions, Failure> {
    let mut options = amana_client::ClientOptions::default();
    if let Some(url) = &cli.relay {
        let mut relay = amana_client::RelaySettings::new(url.clone());
        relay.quic_port = cli.relay_quic_port;
        if let Some(file) = &cli.relay_token_file {
            relay.auth_token =
                Some(read_secret_file(file).map_err(|e| format!("reading the relay token: {e}"))?);
        }
        if let Some(file) = &cli.relay_ca {
            relay.extra_ca_pem =
                Some(std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?);
        }
        options.relay = Some(relay);
    }
    Ok(options)
}

/// Joins a daemon with the administrator's token: the passphrase is chosen here, and the recovery
/// phrase is shown here, once.
fn remote_enroll(cli: &Cli, token: &str, passphrase_file: Option<&Path>) -> Result<(), Failure> {
    let parsed = amana_client::EnrollToken::parse(token).ok_or_else(|| {
        Failure::Message("this is not an `amana-enroll:` token (copy it whole)".into())
    })?;
    let path = client_key_path(cli);
    let key = amana_client::ClientKey::load_or_create(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let source = PassphraseSource::from_flags(passphrase_file.map(Path::to_path_buf), false);
    let passphrase = read_passphrase(&source, "Choose a passphrase for your account: ", true)?;
    let client = amana_client::Client::new(&parsed.ticket, &key, client_options(cli)?)
        .map_err(|e| e.to_string())?;
    let info = client
        .enroll(&parsed.code, &passphrase)
        .map_err(|e| Failure::Message(e.to_string()))?;
    if cli.json {
        println!(
            "{}",
            json!({
                "account": info.account,
                "recovery_phrase": info.recovery_phrase,
                "member_id": info.member_id,
                "fingerprint": info.fingerprint,
                "remote": parsed.ticket,
                "client_key": path,
            })
        );
        return Ok(());
    }
    println!(
        "Account \"{}\" created. Your fingerprint: {}",
        info.account, info.fingerprint
    );
    println!();
    println!("RECOVERY PHRASE (24 words). Write it down now: it is shown only once, and nobody,");
    println!("including the administrator, can give it back to you.");
    println!();
    println!("  {}", info.recovery_phrase);
    println!();
    println!("Use your account with:");
    println!("  export AMANA_REMOTE={}", parsed.ticket);
    println!("  amana status");
    println!("(your client key is {}, mode 0600)", path.display());
    println!("After the daemon restarts, unlock your account with `amana remote unlock`.");
    Ok(())
}

/// Unlocks the caller's account after a daemon restart.
fn remote_unlock(cli: &Cli, passphrase_file: Option<&Path>) -> Result<(), Failure> {
    let ticket = cli.remote.as_deref().ok_or_else(|| {
        Failure::Message("give the daemon's address with --remote (or AMANA_REMOTE)".into())
    })?;
    let path = client_key_path(cli);
    let key = amana_client::ClientKey::load(&path).map_err(|e| {
        format!(
            "client key {}: {e} (enroll first with `amana remote enroll`)",
            path.display()
        )
    })?;
    let source = PassphraseSource::from_flags(passphrase_file.map(Path::to_path_buf), false);
    let passphrase = read_passphrase(&source, "Passphrase: ", false)?;
    let client =
        amana_client::Client::new(ticket, &key, client_options(cli)?).map_err(|e| e.to_string())?;
    client
        .unlock(&passphrase)
        .map_err(|e| Failure::Message(e.to_string()))?;
    output(&Reply::Done, cli.json)
}

/// `amana account quota`: shows the quotas of an account, or changes the ones given.
fn account_quota(
    socket: &Path,
    name: &str,
    [storage, hosting_member, hosting_total]: [&Option<String>; 3],
    as_json: bool,
) -> Result<(), Failure> {
    let update = account_quota_update(storage, hosting_member, hosting_total)?;
    let request = Request::AccountQuota {
        name: name.to_string(),
        update,
    };
    output(&call_ok(socket, &request)?, as_json)
}

/// Quota arguments of `amana account quota`: nothing given means "show".
fn account_quota_update(
    storage: &Option<String>,
    hosting_member: &Option<String>,
    hosting_total: &Option<String>,
) -> Result<Option<amana_node::QuotaUpdate>, Failure> {
    use amana_node::{schedule::parse_size, Change, QuotaUpdate};
    let size = |text: &Option<String>| -> Result<Change<u64>, Failure> {
        match text {
            None => Ok(Change::Keep),
            Some(t) if matches!(t.trim().to_lowercase().as_str(), "none" | "all") => {
                Ok(Change::Clear)
            }
            Some(t) => parse_size(t)
                .map(Change::Set)
                .map_err(|e| Failure::Message(e.to_string())),
        }
    };
    if storage.is_none() && hosting_member.is_none() && hosting_total.is_none() {
        return Ok(None);
    }
    Ok(Some(QuotaUpdate {
        storage: size(storage)?,
        hosting_member: size(hosting_member)?,
        hosting_total: size(hosting_total)?,
        ..QuotaUpdate::default()
    }))
}

fn remote_command(cli: &Cli, command: &Command) -> Result<(), Failure> {
    use amana_node::{EntryDto, FileSummary, SpaceSummary, VersionDto};

    let ticket = cli.remote.as_deref().unwrap_or_default();
    let path = client_key_path(cli);
    let key = amana_client::ClientKey::load(&path).map_err(|e| {
        format!(
            "client key {}: {e} (create it with `amana remote init`)",
            path.display()
        )
    })?;
    let options = client_options(cli)?;
    let client = amana_client::Client::new(ticket, &key, options).map_err(|e| e.to_string())?;
    let fail = |e: amana_client::ClientError| Failure::Message(e.to_string());

    let reply = match command {
        Command::Status => {
            let s = client.status().map_err(fail)?;
            Reply::Status(s)
        }
        Command::Usage => Reply::Usage(client.usage().map_err(fail)?),
        Command::Family(FamilyCommand::Share {
            space,
            with,
            history,
        }) => Reply::Shared(client.share(space, with, *history).map_err(fail)?),
        Command::Family(FamilyCommand::Unshare { space, from }) => {
            Reply::Shared(client.unshare(space, from).map_err(fail)?)
        }
        Command::Family(FamilyCommand::Readers { space }) => Reply::AccountReaders {
            readers: client.readers(space).map_err(fail)?,
        },
        Command::Family(FamilyCommand::Manage { space, state }) => {
            client
                .manage(space, matches!(state, Switch::On))
                .map_err(fail)?;
            Reply::Done
        }
        Command::Space(SpaceCommand::List) => Reply::Spaces {
            spaces: client.spaces().map_err(fail)?,
        },
        Command::Space(SpaceCommand::Create { name }) => {
            let s: SpaceSummary = client.space_create(name).map_err(fail)?;
            Reply::Space(s)
        }
        Command::Files(FilesCommand::Ls { space, path }) => {
            let entries: Vec<EntryDto> = client.ls(space, path).map_err(fail)?;
            Reply::Entries { entries }
        }
        Command::Files(FilesCommand::Rm { space, path }) => {
            client.rm(space, path).map_err(fail)?;
            Reply::Done
        }
        Command::Files(FilesCommand::Mkdir { space, path }) => {
            client.mkdir(space, path).map_err(fail)?;
            Reply::Done
        }
        Command::Files(FilesCommand::Mv { space, from, to }) => {
            client.mv(space, from, to).map_err(fail)?;
            Reply::Done
        }
        Command::Files(FilesCommand::History { space }) => {
            let versions: Vec<VersionDto> = client.history(space).map_err(fail)?;
            Reply::History { versions }
        }
        Command::Files(FilesCommand::Add {
            space,
            source,
            path,
        }) => {
            let file =
                std::fs::File::open(source).map_err(|e| format!("{}: {e}", source.display()))?;
            if !file.metadata().map_err(|e| e.to_string())?.is_file() {
                return Err(format!("{} is not a file", source.display()).into());
            }
            let name = path.clone().unwrap_or_else(|| {
                source
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            let summary: FileSummary = client
                .put(space, &name, io::BufReader::new(file))
                .map_err(fail)?;
            Reply::File(summary)
        }
        Command::Files(FilesCommand::Get {
            space,
            path,
            dest,
            force,
        }) => {
            let report = remote_get(&client, space, path, dest, *force, cli.json)?;
            Reply::File(FileSummary {
                size: report.size,
                chunks: report.chunks,
                content_hash: report.content_hash,
                modified: report.modified,
            })
        }
        _ => {
            return Err(Failure::Message(
                "this command is not available with --remote (only status, usage, family, \
                 space create/list and files add/get/ls/rm/history are)"
                    .into(),
            ))
        }
    };
    output(&reply, cli.json)
}

/// Downloads into a temporary file next to `dest`, then renames it: a failed or interrupted
/// download never leaves a truncated file under the final name.
fn remote_get(
    client: &amana_client::Client,
    space: &str,
    path: &str,
    dest: &Path,
    force: bool,
    quiet: bool,
) -> Result<amana_client::DownloadReport, Failure> {
    if dest.exists() && !force {
        return Err(format!("{} exists (use --force to overwrite it)", dest.display()).into());
    }
    let mut partial = dest.as_os_str().to_owned();
    partial.push(".amana-part");
    let partial = PathBuf::from(partial);
    let file =
        std::fs::File::create(&partial).map_err(|e| format!("{}: {e}", partial.display()))?;
    let mut out = io::BufWriter::new(file);
    let result = client.get(space, path, &mut out);
    let finished = result.and_then(|report| {
        io::Write::flush(&mut out)?;
        Ok(report)
    });
    drop(out);
    match finished {
        Ok(report) => {
            std::fs::rename(&partial, dest).map_err(|e| format!("{}: {e}", dest.display()))?;
            if !quiet {
                eprintln!(
                    "downloaded from {} of {} reachable peer(s):",
                    report.shares.len(),
                    report.peers_reached
                );
                for share in &report.shares {
                    eprintln!(
                        "  {}  {} chunk(s)  {}",
                        &share.device[..16],
                        share.chunks,
                        human_size(share.bytes)
                    );
                }
            }
            Ok(report)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&partial);
            Err(Failure::Message(e.to_string()))
        }
    }
}

// ----- Commands via the daemon --------------------------------------------------------

fn via_daemon(socket: &Path, command: &Command, as_json: bool) -> Result<(), Failure> {
    let reply = call_ok(socket, &to_request(command))?;
    output(&reply, as_json)
}

/// Send a request to the daemon; an error response becomes a failure.
fn call_ok(socket: &Path, request: &Request) -> Result<Reply, Failure> {
    let response = match control::call(socket, request) {
        Ok(r) => r,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(Failure::DaemonUnreachable(socket.to_path_buf()))
        }
        Err(e) => {
            return Err(Failure::Message(format!(
                "communication with the daemon failed: {e}"
            )))
        }
    };
    match response {
        Response::Error { message, .. } => Err(Failure::Message(message)),
        Response::Ok { reply } => Ok(reply),
    }
}

fn output(reply: &Reply, as_json: bool) -> Result<(), Failure> {
    if as_json {
        println!(
            "{}",
            serde_json::to_string(reply).map_err(|e| e.to_string())?
        );
    } else {
        print_rendered(reply);
    }
    Ok(())
}

/// A token can be passed as an argument, or read from standard input with `-`.
fn token_arg(raw: &str) -> String {
    if raw != "-" {
        return raw.to_string();
    }
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("error: reading standard input: {e}");
        std::process::exit(1);
    }
    input.trim().to_string()
}

/// Retention: each subcommand is a daemon use case; the CLI only reads the arguments.
fn retention(socket: &Path, command: &RetentionCommand, as_json: bool) -> Result<(), Failure> {
    use amana_node::{schedule::parse_size, Change};
    let bad = |e: amana_node::NodeError| Failure::Message(e.to_string());
    let is_all = |t: &str| matches!(t.trim().to_lowercase().as_str(), "all" | "none");
    let count =
        |text: &Option<String>| -> Result<Change<u32>, Failure> {
            match text {
                None => Ok(Change::Keep),
                Some(t) if is_all(t) => Ok(Change::Clear),
                Some(t) => t.trim().parse::<u32>().map(Change::Set).map_err(|_| {
                    Failure::Message(format!("unreadable number: \"{t}\" (or `all`)"))
                }),
            }
        };
    let request = match command {
        RetentionCommand::Show => Request::RetentionGet,
        RetentionCommand::Clear => Request::RetentionSet {
            policy: amana_node::RetentionPolicy::default(),
        },
        RetentionCommand::Set {
            versions,
            days,
            cache_max,
        } => Request::RetentionUpdate {
            versions: count(versions)?,
            days: count(days)?,
            cache_max_bytes: match cache_max {
                None => Change::Keep,
                Some(t) if is_all(t) => Change::Clear,
                Some(t) => Change::Set(parse_size(t).map_err(bad)?),
            },
        },
    };
    output(&call_ok(socket, &request)?, as_json)
}

/// Quotas: the daemon applies the change atomically; the CLI only reads the arguments.
fn quota(socket: &Path, command: &QuotaCommand, as_json: bool) -> Result<(), Failure> {
    use amana_node::{schedule::parse_size, Change, QuotaUpdate};
    let bad = |e: amana_node::NodeError| Failure::Message(e.to_string());
    let is_none = |t: &str| matches!(t.trim().to_lowercase().as_str(), "none" | "all");
    let size = |text: &Option<String>| -> Result<Change<u64>, Failure> {
        match text {
            None => Ok(Change::Keep),
            Some(t) if is_none(t) => Ok(Change::Clear),
            Some(t) => parse_size(t).map(Change::Set).map_err(bad),
        }
    };
    let request = match command {
        QuotaCommand::Show => Request::QuotaGet,
        QuotaCommand::Set {
            storage,
            hosting_member,
            hosting_total,
            pool_total,
            min_free,
        } => Request::QuotaUpdate {
            update: QuotaUpdate {
                storage: size(storage)?,
                hosting_member: size(hosting_member)?,
                hosting_total: size(hosting_total)?,
                pool_total: size(pool_total)?,
                min_free: size(min_free)?,
                member: None,
            },
        },
        QuotaCommand::Member { member, size: text } => {
            let change = if text.trim().eq_ignore_ascii_case("default") {
                Change::Clear
            } else {
                Change::Set(parse_size(text).map_err(bad)?)
            };
            Request::QuotaUpdate {
                update: QuotaUpdate {
                    member: Some((member.clone(), change)),
                    ..QuotaUpdate::default()
                },
            }
        }
    };
    output(&call_ok(socket, &request)?, as_json)
}

/// Limits: each subcommand is a daemon use case (which modifies the policy atomically); the
/// CLI only reads the arguments.
fn limits(socket: &Path, command: &LimitsCommand, as_json: bool) -> Result<(), Failure> {
    use amana_node::schedule::{parse_days, parse_rate, parse_time, LimitSpec, RateSpec, Rule};
    let bad = |e: amana_node::NodeError| Failure::Message(e.to_string());
    let rate = |text: &Option<String>| -> Result<Option<RateSpec>, Failure> {
        text.as_deref().map(parse_rate).transpose().map_err(bad)
    };
    let request = match command {
        LimitsCommand::Show => Request::LimitsGet,
        LimitsCommand::Clear => Request::LimitsClear,
        LimitsCommand::Set { up, down, disk } => Request::LimitsSetDefaults {
            up: rate(up)?,
            down: rate(down)?,
            disk: rate(disk)?,
        },
        LimitsCommand::Add {
            name,
            days,
            from,
            to,
            up,
            down,
            pause,
        } => Request::LimitsAddRule {
            rule: Rule {
                name: name.clone(),
                days: parse_days(days).map_err(bad)?,
                from: parse_time(from).map_err(bad)?,
                to: parse_time(to).map_err(bad)?,
                limits: if *pause {
                    LimitSpec::PAUSED
                } else {
                    LimitSpec {
                        up: rate(up)?.unwrap_or(RateSpec::Unlimited),
                        down: rate(down)?.unwrap_or(RateSpec::Unlimited),
                    }
                },
            },
        },
        LimitsCommand::Remove { name } => Request::LimitsRemoveRule { name: name.clone() },
    };
    output(&call_ok(socket, &request)?, as_json)
}

/// Admitting a member: the administrator confirms the fingerprint announced by the applicant.
fn admit(
    socket: &Path,
    community: &str,
    request: &str,
    fingerprint: Option<&str>,
    as_json: bool,
) -> Result<(), Failure> {
    let from_stdin = request == "-";
    let request = token_arg(request);
    let fingerprint = match fingerprint {
        Some(f) => f.to_string(),
        None => {
            let Reply::JoinInfo(info) = call_ok(
                socket,
                &Request::CommunityInspectJoin {
                    request: request.clone(),
                },
            )?
            else {
                return Err(Failure::Message("unexpected reply from the daemon".into()));
            };
            if from_stdin || !io::stdin().is_terminal() {
                return Err(Failure::Message(format!(
                    "confirmation required: ask the applicant for their fingerprint through another channel, \
                     then rerun with --fingerprint (fingerprint of the request: {})",
                    info.fingerprint
                )));
            }
            eprintln!("The applicant must tell you, through another channel (voice, message),");
            eprintln!("exactly this fingerprint:\n\n  {}\n", info.fingerprint);
            eprint!("Admit this member into \"{community}\"? [y/N] ");
            let mut answer = String::new();
            io::stdin()
                .read_line(&mut answer)
                .map_err(|e| format!("reading the answer: {e}"))?;
            if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
                return Err(Failure::Message("admission cancelled".into()));
            }
            info.fingerprint
        }
    };
    let reply = call_ok(
        socket,
        &Request::CommunityAdmit {
            community: community.to_string(),
            request,
            fingerprint,
        },
    )?;
    output(&reply, as_json)
}

fn to_request(command: &Command) -> Request {
    match command {
        Command::Remote(RemoteCommand::Authorize { key, label }) => Request::RemoteAuthorize {
            device: key.clone(),
            label: label.clone(),
        },
        Command::Remote(RemoteCommand::Revoke { key }) => Request::RemoteRevoke {
            device: key.clone(),
        },
        Command::Remote(RemoteCommand::List) => Request::RemoteList,
        Command::Remote(
            RemoteCommand::Init | RemoteCommand::Enroll { .. } | RemoteCommand::Unlock { .. },
        ) => unreachable!("handled locally"),
        Command::Account(AccountCommand::Create {
            name,
            ttl_hours,
            community,
        }) => Request::AccountCreate {
            name: name.clone(),
            ttl_secs: ttl_hours.map(|h| h.saturating_mul(3600)),
            community: community.clone(),
        },
        Command::Account(AccountCommand::List) => Request::AccountList,
        Command::Account(AccountCommand::Share {
            owner,
            space,
            with,
            history,
        }) => Request::AccountShare {
            owner: owner.clone(),
            space: space.clone(),
            with: with.clone(),
            history: *history,
        },
        Command::Account(AccountCommand::Unshare { owner, space, from }) => {
            Request::AccountUnshare {
                owner: owner.clone(),
                space: space.clone(),
                from: from.clone(),
            }
        }
        Command::Account(AccountCommand::Readers { owner, space }) => Request::AccountReaders {
            owner: owner.clone(),
            space: space.clone(),
        },
        Command::Family(FamilyCommand::Share {
            space,
            with,
            history,
        }) => Request::AccountShare {
            owner: "admin".into(),
            space: space.clone(),
            with: with.clone(),
            history: *history,
        },
        Command::Family(FamilyCommand::Unshare { space, from }) => Request::AccountUnshare {
            owner: "admin".into(),
            space: space.clone(),
            from: from.clone(),
        },
        Command::Family(FamilyCommand::Readers { space }) => Request::AccountReaders {
            owner: "admin".into(),
            space: space.clone(),
        },
        Command::Family(FamilyCommand::Manage { .. }) => {
            unreachable!("`family manage` is refused before reaching the daemon")
        }
        Command::Account(AccountCommand::Lock { name }) => {
            Request::AccountLock { name: name.clone() }
        }
        Command::Account(AccountCommand::Remove { name, confirm }) => Request::AccountRemove {
            name: name.clone(),
            confirm: confirm.clone().unwrap_or_default(),
        },
        Command::Account(AccountCommand::Quota { .. }) => {
            unreachable!("account quotas go through `account_quota`")
        }
        Command::Status => Request::Status,
        Command::Stop => Request::Stop,
        Command::Space(SpaceCommand::Create { name }) => {
            Request::SpaceCreate { name: name.clone() }
        }
        Command::Space(SpaceCommand::List) => Request::SpaceList,
        Command::Files(FilesCommand::Add {
            space,
            source,
            path,
        }) => Request::FilesAdd {
            space: space.clone(),
            path: path.clone().unwrap_or_else(|| {
                source
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            }),
            source: absolute(source),
        },
        Command::Files(FilesCommand::Get {
            space,
            path,
            dest,
            force,
        }) => Request::FilesGet {
            space: space.clone(),
            path: path.clone(),
            dest: absolute(dest),
            overwrite: *force,
        },
        Command::Files(FilesCommand::Ls { space, path }) => Request::FilesLs {
            space: space.clone(),
            path: path.clone(),
        },
        Command::Files(FilesCommand::Rm { space, path }) => Request::FilesRm {
            space: space.clone(),
            path: path.clone(),
        },
        Command::Files(FilesCommand::Mkdir { space, path }) => Request::FilesMkdir {
            space: space.clone(),
            path: path.clone(),
        },
        Command::Files(FilesCommand::Mv { space, from, to }) => Request::FilesMv {
            space: space.clone(),
            from: from.clone(),
            to: to.clone(),
        },
        Command::Files(FilesCommand::History { space }) => Request::FilesHistory {
            space: space.clone(),
        },
        Command::Community(CommunityCommand::Create { name }) => {
            Request::CommunityCreate { name: name.clone() }
        }
        Command::Community(CommunityCommand::List) => Request::CommunityList,
        Command::Whoami => Request::Whoami,
        Command::Hosting => Request::HostingInfo,
        Command::Usage => Request::Usage,
        Command::Pack { stats } => Request::Pack { stats_only: *stats },
        Command::Verify { now } => Request::Verify { now: *now },
        Command::Gc {
            dry_run,
            hosted,
            grace_hours,
        } => Request::Gc {
            dry_run: *dry_run,
            hosted: *hosted,
            grace_hours: Some(*grace_hours),
        },
        Command::Audit { sample } => Request::Audit {
            sample: Some(*sample),
        },
        Command::Net(NetCommand::Info) => Request::NetInfo,
        Command::Net(NetCommand::Add {
            member: Some(member),
            ..
        }) => Request::PeerAddMember {
            member: token_arg(member),
        },
        Command::Net(NetCommand::Add {
            ticket: Some(ticket),
            via,
            ..
        }) => Request::PeerAdd {
            ticket: token_arg(ticket),
            via: via.clone(),
        },
        Command::Net(NetCommand::Add { .. }) => unreachable!("clap requires a ticket or --member"),
        Command::Net(NetCommand::Remove { peer }) => Request::PeerRemove { peer: peer.clone() },
        Command::Net(NetCommand::Sync) => Request::NetSync,
        Command::Space(SpaceCommand::Pull { space }) => Request::SpacePull {
            space: space.clone(),
        },
        Command::Space(SpaceCommand::Share {
            space,
            member,
            history,
        }) => Request::SpaceShare {
            space: space.clone(),
            member: token_arg(member),
            history: *history,
        },
        Command::Space(SpaceCommand::Accept { grant, name }) => Request::SpaceAccept {
            grant: token_arg(grant),
            name: name.clone(),
        },
        Command::Space(SpaceCommand::Readers { space }) => Request::SpaceReaders {
            space: space.clone(),
        },
        Command::Space(SpaceCommand::Revoke { space, member }) => Request::SpaceRevoke {
            space: space.clone(),
            member: member.clone(),
        },
        Command::Community(CommunityCommand::Invite { community, minutes }) => {
            Request::CommunityInvite {
                community: community.clone(),
                ttl_secs: minutes.saturating_mul(60),
            }
        }
        Command::Community(CommunityCommand::Join { invitation }) => Request::CommunityJoin {
            invitation: token_arg(invitation),
        },
        Command::Community(CommunityCommand::Accept { welcome }) => Request::CommunityAccept {
            welcome: token_arg(welcome),
        },
        Command::Community(CommunityCommand::Members { community }) => Request::CommunityMembers {
            community: community.clone(),
        },
        Command::Community(CommunityCommand::Remove { community, member }) => {
            Request::CommunityRemove {
                community: community.clone(),
                member: member.clone(),
            }
        }
        Command::Community(CommunityCommand::Export { community }) => Request::CommunityExport {
            community: community.clone(),
        },
        Command::Community(CommunityCommand::Import { community, roster }) => {
            Request::CommunityImport {
                community: community.clone(),
                roster: token_arg(roster),
            }
        }
        Command::Community(CommunityCommand::Admit { .. }) => {
            unreachable!("admission goes through `admit`")
        }
        Command::Retention(_) => unreachable!("retention goes through `retention`"),
        Command::Limits(_) => unreachable!("limits go through `limits`"),
        Command::Quota(_) => unreachable!("quotas go through `quota`"),
        Command::Init(_)
        | Command::Recover { .. }
        | Command::Completions { .. }
        | Command::Update
        | Command::Service(_) => {
            unreachable!("local commands are handled earlier")
        }
    }
}

/// The daemon has its own working directory: always give it absolute paths.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn print_rendered(reply: &Reply) {
    let r = amana_app::render::render_reply(reply);
    print!("{}", r.out);
    eprint!("{}", r.err);
}

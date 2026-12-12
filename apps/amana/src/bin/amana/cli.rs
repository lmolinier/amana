//! The command line: what `amana` accepts.

use super::*;

#[derive(Parser)]
#[command(name = "amana", version, about = "Amana node command line")]
pub(crate) struct Cli {
    /// Data directory (default: $AMANA_DATA_DIR or ~/.amana).
    #[arg(long, global = true)]
    pub(crate) data_dir: Option<PathBuf>,

    /// Daemon socket (default: <data>/run/amanad.sock).
    #[arg(long, global = true)]
    pub(crate) socket: Option<PathBuf>,

    /// JSON output, for scripts.
    #[arg(long, global = true)]
    pub(crate) json: bool,

    /// Work on a **remote** node instead of the local daemon: its `amana-peer:` ticket (see
    /// `amana net info` on that node). The key of this client must have been authorized there
    /// (`amana remote init`, then `amana remote authorize` on the node).
    #[arg(long, global = true, env = "AMANA_REMOTE", hide_env_values = true)]
    pub(crate) remote: Option<String>,

    /// This client's key file (default: $AMANA_CLIENT_KEY or ~/.config/amana/client.key).
    #[arg(long, global = true)]
    pub(crate) client_key: Option<PathBuf>,

    /// Relay to reach a remote node that is not directly reachable (`https://relay.example.org`).
    #[arg(long, global = true, requires = "remote")]
    pub(crate) relay: Option<String>,
    /// File containing the relay's access token, if it requires one.
    #[arg(long, global = true, requires = "relay")]
    pub(crate) relay_token_file: Option<PathBuf>,
    /// UDP address-discovery port of the relay (QUIC), if it offers one.
    #[arg(long, global = true, requires = "relay")]
    pub(crate) relay_quic_port: Option<u16>,
    /// Certificate (PEM) of an authority to trust for the relay.
    #[arg(long, global = true, requires = "relay")]
    pub(crate) relay_ca: Option<PathBuf>,

    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Subcommand)]
pub(crate) enum ServiceCommand {
    /// Install the daemon as a service. It asks what it needs to know (or take the answers from
    /// flags), shows what it is about to do, and does it only once you agree.
    Install(ServiceInstallArgs),
    /// Remove the service. Your data, settings and passphrase file are kept.
    Uninstall(ServiceScopeArgs),
    /// Show whether the service is running.
    Status(ServiceScopeArgs),
}

#[derive(Args)]
pub(crate) struct ServiceScopeArgs {
    /// The system service, which runs at boot as a dedicated user (needs root, Linux only).
    #[arg(long, conflicts_with = "user")]
    pub(crate) system: bool,
    /// The service of the current user.
    #[arg(long)]
    pub(crate) user: bool,
    /// Do not ask: take the flags and the defaults, and go ahead.
    #[arg(long, short = 'y')]
    pub(crate) yes: bool,
    /// Write or remove the files but run no command (systemctl, launchctl, ...).
    #[arg(long, hide = true)]
    pub(crate) files_only: bool,
}

#[derive(Args)]
pub(crate) struct ServiceInstallArgs {
    #[command(flatten)]
    pub(crate) scope: ServiceScopeArgs,
    /// File that holds the node's passphrase (first line), which the service will read.
    #[arg(long, conflicts_with = "passphrase_stdin")]
    pub(crate) passphrase_file: Option<PathBuf>,
    /// Read the node's passphrase from standard input and store it for the service (a file only
    /// the service's user can read).
    #[arg(long)]
    pub(crate) passphrase_stdin: bool,
    /// Create the node (`amana init`) if there is none in the data directory yet; needs the
    /// passphrase and prints the recovery phrase.
    #[arg(long)]
    pub(crate) create_node: bool,
    /// Rendezvous service (`https://rendezvous.example.org`).
    #[arg(long)]
    pub(crate) rendezvous_url: Option<String>,
    /// NAT traversal relay (`https://relay.example.org:8443`).
    #[arg(long)]
    pub(crate) relay_url: Option<String>,
    /// UDP address-discovery port of the relay.
    #[arg(long)]
    pub(crate) relay_udp_port: Option<u16>,
    /// File that holds the relay's access token.
    #[arg(long)]
    pub(crate) relay_token_path: Option<PathBuf>,
    /// Space offered to each member to host their backups, in GiB.
    #[arg(long)]
    pub(crate) hosting_quota_gib: Option<u64>,
    /// Memory the daemon aims to stay within, in MB (default: the limit of its control group, less a
    /// margin, else half of the machine's memory).
    #[arg(long)]
    pub(crate) memory_mb: Option<u64>,
    /// Install it without starting it.
    #[arg(long)]
    pub(crate) no_start: bool,
    /// Linux user service: keep it running when you are logged out.
    #[arg(long)]
    pub(crate) linger: bool,
    /// Show what would be done, and do nothing.
    #[arg(long)]
    pub(crate) dry_run: bool,
}

#[derive(Args)]
pub(crate) struct PassphraseArgs {
    /// Read the passphrase from this file (first line).
    #[arg(long)]
    pub(crate) passphrase_file: Option<PathBuf>,
    /// Read the passphrase from standard input.
    #[arg(long)]
    pub(crate) passphrase_stdin: bool,
    /// Very weak key-derivation parameters. **Tests only.**
    #[arg(long, hide = true)]
    pub(crate) insecure_fast_kdf: bool,
}

#[derive(Subcommand)]
pub(crate) enum Command {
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
    /// Ask the thumbnails and the plugins to look at every file again: missing thumbnails are made,
    /// plugins are told `changed`. The daemon also does it after each integrity check.
    Rescan,
    /// Background work (thumbnails, indexes): what it is doing, pause and resume.
    #[command(subcommand)]
    Jobs(JobsCommand),
    /// What the daemon keeps in memory, cache by cache.
    Memory,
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
pub(crate) enum Switch {
    On,
    Off,
}

#[derive(Subcommand)]
pub(crate) enum FamilyCommand {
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
pub(crate) enum AccountCommand {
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
pub(crate) enum RemoteCommand {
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
    /// On the node: a single-use code that connects a device (the phone app) without typing its
    /// key. Paste the token it prints in the app.
    Pair {
        /// How long the code works, in minutes.
        #[arg(long, default_value_t = 10)]
        minutes: u64,
    },
    /// On the node: remove a client (start of its key, at least 8 characters), or with
    /// `--unlock-key` only the secret it unlocks its account with.
    Revoke {
        key: String,
        /// Remove only the device's way of unlocking the account without the passphrase.
        #[arg(long)]
        unlock_key: bool,
    },
    /// On the node: list the authorized clients.
    List,
}

#[derive(Subcommand)]
pub(crate) enum JobsCommand {
    /// What each job is doing, per space.
    Status,
    /// Stop a kind of work (`thumbnails`, `places`, `facts`, `geo`), or all of it. The batch in
    /// progress is finished; the pause lasts until `resume` or until the daemon restarts.
    Pause {
        /// The kind of work; all of it when omitted.
        kind: Option<String>,
    },
    /// Lift a pause and pick up what was left.
    Resume {
        /// The kind of work; all of it when omitted.
        kind: Option<String>,
    },
    /// Look for the work that is waiting (thumbnails, indexes) and do it now.
    Run,
    /// Where each index stands, per space: pictures, records made, records that say something.
    Index,
    /// Forget the records of an index (`places`, `facts`, `geo`) and make them again.
    Rebuild {
        /// The kind of index.
        kind: String,
    },
}

#[derive(Subcommand)]
pub(crate) enum RetentionCommand {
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
pub(crate) enum QuotaCommand {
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
pub(crate) enum LimitsCommand {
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
pub(crate) enum NetCommand {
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
pub(crate) enum SpaceCommand {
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
    /// Delete one of your spaces and ALL ITS DATA, here and at the hosts. Repeat the name with
    /// --confirm.
    Delete {
        space: String,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Forget a space shared with you (its owner keeps the data; never one of your own).
    Forget { space: String },
    /// Download a full local copy of a shared space (and serve it to others again).
    Pull { space: String },
    /// List the readers of a space.
    Readers { space: String },
    /// Remove a reader and rotate the space key (start of its id: at least 8 characters).
    /// Prints the new shares to hand to the remaining readers.
    Revoke { space: String, member: String },
}

#[derive(Subcommand)]
pub(crate) enum FilesCommand {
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
pub(crate) enum CommunityCommand {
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
    /// Appoint a member administrator (the founder only; start of its id: at least 8
    /// characters). Prints the update the other members import.
    Promote { community: String, member: String },
    /// Make an administrator an ordinary member again (the founder only, who is always an
    /// administrator; start of its id: at least 8 characters). Prints the update the other
    /// members import.
    Demote { community: String, member: String },
    /// Remove a member (start of its id: at least 8 characters).
    Remove { community: String, member: String },
    /// Leave a community: it disappears from this node (an administrator removes you from it
    /// with `remove`, an invitation brings you back).
    Leave { community: String },
    /// Export the roster to synchronize another member.
    Export { community: String },
    /// Import the roster received from another member (`amana-roster:…` token).
    Import { community: String, roster: String },
}

//! Installing the daemon as a service (systemd or launchd), guided by `amana service install`.
//!
//! Three layers, so that what matters is tested without touching the machine:
//!
//! - the **spec** ([`ServiceSpec`]): everything the person chose, validated;
//! - the **plan** ([`plan::install_plan`]): the files to write and the commands to run, as data
//!   (pure: no I/O), which is also what is shown before anything happens;
//! - the **apply** step ([`apply::apply`]): runs a plan through a [`apply::Host`].
//!
//! The questions themselves ([`wizard`]) are a thin layer on top: they only fill the spec in.

use std::{
    fmt,
    path::{Path, PathBuf},
};

pub mod apply;
pub mod elevate;
pub mod plan;
pub mod render;
pub mod wizard;

/// The name of the unit / launchd label's last part, and of the dedicated system user.
pub const SERVICE_NAME: &str = "amanad";
/// The dedicated user a system service runs as.
pub const SYSTEM_USER: &str = "amana";
/// Where a system service keeps its data.
pub const SYSTEM_DATA_DIR: &str = "/var/lib/amana";
/// Where a system service keeps its configuration.
pub const SYSTEM_CONFIG_DIR: &str = "/etc/amana";
/// Where the programs of a system service live when they have to be put somewhere the service's
/// user can reach them.
pub const SYSTEM_BINDIR: &str = "/usr/local/bin";

/// A directory a dedicated system user can run programs from (not somebody's home).
pub fn system_safe(dir: &Path) -> bool {
    !["/home", "/root", "/Users"]
        .iter()
        .any(|h| dir.starts_with(h))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Runs as the person who installs it, no root needed.
    User,
    /// Runs at boot as a dedicated user (needs root to install).
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// A secret that never shows in logs, plans or error messages.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// How the service gets the node's passphrase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassphraseSetup {
    /// A file that already holds it: the service reads it from there.
    ExistingFile(PathBuf),
    /// The installer writes it to the service's passphrase file (readable by its owner only).
    Write(Secret),
    /// Left to the person: the service will not start until the file exists.
    Later,
}

/// The relay's access token, if it requires one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayToken {
    File(PathBuf),
    Write(Secret),
}

/// Daemon options a service usually needs (everything else stays configurable in `amanad.toml`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DaemonOptions {
    pub rendezvous: Option<String>,
    pub relay: Option<String>,
    pub relay_quic_port: Option<u16>,
    pub relay_token: Option<RelayToken>,
    pub hosting_quota_gib: Option<u64>,
    /// The memory the daemon aims to stay within, in MB (without it, what its control group
    /// allows, less a margin).
    pub memory_mb: Option<u64>,
}

/// The person running the installer, and where the Amana binaries are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Environment {
    pub platform: Platform,
    pub uid: u32,
    pub user: String,
    pub home: PathBuf,
    /// Directory of the running `amana`: `amanad` and `amanad-service` are expected beside it.
    pub bindir: PathBuf,
    /// `$AMANA_DATA_DIR`, or `~/.amana`.
    pub default_data_dir: PathBuf,
}

/// Everything chosen for the service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceSpec {
    pub env: Environment,
    /// Where the service finds `amanad` and `amanad-service`: the installer's own directory,
    /// or, for a system service installed from a user's home, [`SYSTEM_BINDIR`] (the programs
    /// are copied there).
    pub service_bindir: PathBuf,
    pub scope: Scope,
    pub data_dir: PathBuf,
    pub passphrase: PassphraseSetup,
    pub options: DaemonOptions,
    /// Create the node (`amana init`) with the passphrase, because there is none yet.
    pub create_node: bool,
    pub start: bool,
    /// Linux user service: keep it running when the person is logged out.
    pub linger: bool,
}

/// Where everything lives for a given spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub unit: PathBuf,
    pub config_dir: PathBuf,
    pub config_file: PathBuf,
    pub passphrase_file: PathBuf,
    pub relay_token_file: PathBuf,
    /// macOS: where launchd writes the daemon's output.
    pub log_file: Option<PathBuf>,
    /// The user the daemon runs as.
    pub run_as: String,
}

impl Layout {
    pub fn of(platform: Platform, scope: Scope, env: &Environment) -> Self {
        match (platform, scope) {
            (Platform::Linux, Scope::System) => {
                let config = PathBuf::from(SYSTEM_CONFIG_DIR);
                Self {
                    unit: "/etc/systemd/system/amanad.service".into(),
                    config_file: config.join("amanad.toml"),
                    passphrase_file: config.join("passphrase"),
                    relay_token_file: config.join("relay-token"),
                    config_dir: config,
                    log_file: None,
                    run_as: SYSTEM_USER.into(),
                }
            }
            (Platform::Linux, Scope::User) => {
                let config = env.home.join(".config").join("amana");
                Self {
                    unit: env
                        .home
                        .join(".config")
                        .join("systemd")
                        .join("user")
                        .join("amanad.service"),
                    config_file: config.join("amanad.toml"),
                    passphrase_file: config.join("passphrase"),
                    relay_token_file: config.join("relay-token"),
                    config_dir: config,
                    log_file: None,
                    run_as: env.user.clone(),
                }
            }
            // A system service on macOS is refused by `validate`; the user layout is used so
            // that the function stays total.
            (Platform::MacOs, _) => {
                let config = env.home.join(".config").join("amana");
                Self {
                    unit: env
                        .home
                        .join("Library")
                        .join("LaunchAgents")
                        .join("org.amana.amanad.plist"),
                    config_file: config.join("amanad.toml"),
                    passphrase_file: config.join("passphrase"),
                    relay_token_file: config.join("relay-token"),
                    config_dir: config,
                    log_file: Some(env.home.join("Library").join("Logs").join("amanad.log")),
                    run_as: env.user.clone(),
                }
            }
        }
    }
}

impl ServiceSpec {
    /// The programs have to be copied to `service_bindir` first.
    pub fn copies_binaries(&self) -> bool {
        self.service_bindir != self.env.bindir
    }

    pub fn layout(&self) -> Layout {
        Layout::of(self.env.platform, self.scope, &self.env)
    }

    /// Refuses what cannot work, with a message that says what to do.
    pub fn validate(&self) -> Result<(), String> {
        let env = &self.env;
        if self.scope == Scope::System && env.platform == Platform::MacOs {
            return Err(
                "a system service is only available on Linux; on macOS install a user service \
                 (it starts when you log in)"
                    .into(),
            );
        }
        if self.scope == Scope::System && env.uid != 0 {
            return Err(
                "a system service is installed as root (amana asks for it through sudo or doas \
                 by itself: this is a bug if you see this)"
                    .into(),
            );
        }
        if self.scope == Scope::User && env.uid == 0 {
            return Err(
                "a user service belongs to a person, not to root: run it as that person, \
                 or choose a system service (--system)"
                    .into(),
            );
        }
        for (what, path) in [
            ("the data directory", &self.data_dir),
            ("the directory of the amana binaries", &env.bindir),
            (
                "the directory of the service's programs",
                &self.service_bindir,
            ),
            ("the home directory", &env.home),
        ] {
            check_path(what, path)?;
        }
        if !self.data_dir.is_absolute() {
            return Err(format!(
                "the data directory must be an absolute path (got {})",
                self.data_dir.display()
            ));
        }
        if self.scope == Scope::System && !system_safe(&self.service_bindir) {
            return Err(format!(
                "the service runs as the user \"{SYSTEM_USER}\", which cannot run programs from {}",
                self.service_bindir.display()
            ));
        }
        if self.scope == Scope::User && self.copies_binaries() {
            return Err("a user service runs the programs where they are".into());
        }
        match &self.passphrase {
            PassphraseSetup::Write(secret) if secret.expose().is_empty() => {
                return Err("the passphrase is empty".into());
            }
            PassphraseSetup::ExistingFile(path) => check_path("the passphrase file", path)?,
            _ => {}
        }
        if self.create_node && matches!(self.passphrase, PassphraseSetup::Later) {
            return Err(
                "creating the node needs its passphrase now (type it, or give a file that holds it)"
                    .into(),
            );
        }
        let o = &self.options;
        for (what, url) in [
            ("the rendezvous URL", &o.rendezvous),
            ("the relay URL", &o.relay),
        ] {
            if let Some(url) = url {
                if !(url.starts_with("https://") || url.starts_with("http://")) || url.contains(' ')
                {
                    return Err(format!("{what} must be an http(s) URL (got \"{url}\")"));
                }
            }
        }
        if (o.relay_quic_port.is_some() || o.relay_token.is_some()) && o.relay.is_none() {
            return Err("a relay port or token needs a relay URL".into());
        }
        if let Some(RelayToken::File(path)) = &o.relay_token {
            check_path("the relay token file", path)?;
        }
        if o.hosting_quota_gib == Some(0) {
            return Err("the hosting quota must be at least 1 GiB".into());
        }
        if o.memory_mb == Some(0) {
            return Err("the memory objective must be at least 1 MB".into());
        }
        Ok(())
    }
}

/// A Homebrew keg path changes at every upgrade (`.../Cellar/amana/0.4.0/bin`): use the stable
/// link brew keeps for it (`.../opt/amana/bin`) so that the unit survives `brew upgrade`.
pub fn stable_bindir(bindir: &Path) -> PathBuf {
    let parts: Vec<_> = bindir.components().collect();
    if let Some(i) = parts.iter().position(|c| c.as_os_str() == "Cellar") {
        // <prefix>/Cellar/<formula>/<version>/bin
        if parts.len() > i + 3 {
            let prefix: PathBuf = parts[..i].iter().collect();
            let formula = parts[i + 1].as_os_str();
            return prefix.join("opt").join(formula).join("bin");
        }
    }
    bindir.to_path_buf()
}

/// Paths end up in unit files and property lists: refuse the characters that would need quoting
/// rather than quote them wrongly.
fn check_path(what: &str, path: &Path) -> Result<(), String> {
    let text = path.to_string_lossy();
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_whitespace() || "\"'`$%\\<>&;".contains(c))
    {
        return Err(format!(
            "{what} (\"{text}\") contains a space or a special character: choose a plainer path"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;

//! The questions of `amana service install`. They only fill a [`ServiceSpec`] in: whatever the
//! person already gave on the command line is not asked again, and without a terminal (or with
//! `--yes`) every missing answer takes its default.

use std::path::PathBuf;

use amana_node::Node;

use super::{
    system_safe, DaemonOptions, Environment, PassphraseSetup, Platform, RelayToken, Scope, Secret,
    ServiceSpec, SYSTEM_BINDIR, SYSTEM_DATA_DIR,
};

/// What was given up front (command-line flags). `None`: not decided yet.
#[derive(Clone, Debug, Default)]
pub struct Answers {
    pub scope: Option<Scope>,
    pub data_dir: Option<PathBuf>,
    pub passphrase: Option<PassphraseSetup>,
    pub create_node: Option<bool>,
    pub rendezvous: Option<String>,
    pub relay: Option<String>,
    pub relay_quic_port: Option<u16>,
    pub relay_token: Option<RelayToken>,
    pub hosting_quota_gib: Option<u64>,
    pub memory_mb: Option<u64>,
    pub start: Option<bool>,
    pub linger: Option<bool>,
}

/// How questions reach the person. The real one is a terminal; tests script it.
pub trait Ui {
    fn choose(&mut self, question: &str, options: &[&str], default: usize)
        -> Result<usize, String>;
    fn confirm(&mut self, question: &str, default: bool) -> Result<bool, String>;
    fn text(&mut self, question: &str, default: Option<&str>) -> Result<String, String>;
    /// A hidden entry, asked twice when `confirm` is set.
    fn secret(&mut self, question: &str, confirm: bool) -> Result<String, String>;
}

/// User or system service: what was asked for, else a question, else a default (a system
/// service for root, a user service for anybody else; macOS has no system service).
pub fn choose_scope(
    env: &Environment,
    given: Option<Scope>,
    ui: &mut Option<&mut dyn Ui>,
) -> Result<Scope, String> {
    match given {
        Some(scope) => Ok(scope),
        None if env.platform == Platform::MacOs => Ok(Scope::User),
        None => match ui.as_deref_mut() {
            Some(ui) => {
                let labels = [
                    "User service: runs as you, no root needed (starts when you log in, or at \
                     boot with \"lingering\")",
                    "System service: runs at boot as a dedicated user \"amana\" (asks for root \
                     itself)",
                ];
                let default = usize::from(env.uid == 0);
                Ok(
                    match ui.choose("How should the daemon run?", &labels, default)? {
                        0 => Scope::User,
                        _ => Scope::System,
                    },
                )
            }
            None if env.uid == 0 => Ok(Scope::System),
            None => Ok(Scope::User),
        },
    }
}

/// Completes `answers` into a validated spec. `ui`: `None` when there is nobody to ask.
pub fn complete(
    env: &Environment,
    answers: Answers,
    mut ui: Option<&mut dyn Ui>,
) -> Result<ServiceSpec, String> {
    let ui = &mut ui;

    // 1. User or system service.
    let scope = choose_scope(env, answers.scope, ui)?;

    // 2. Where the data lives.
    let default_dir = match scope {
        Scope::System => PathBuf::from(SYSTEM_DATA_DIR),
        Scope::User => env.default_data_dir.clone(),
    };
    let data_dir = match (answers.data_dir, ui.as_deref_mut()) {
        (Some(dir), _) => dir,
        (None, Some(ui)) => {
            let shown = default_dir.to_string_lossy().into_owned();
            let text = ui.text("Where should the node's data live?", Some(&shown))?;
            if text.trim().is_empty() {
                default_dir
            } else {
                PathBuf::from(text.trim())
            }
        }
        (None, None) => default_dir,
    };

    // 3. A node to run: the existing one, or a new one.
    let node_exists = Node::is_initialized(&data_dir);
    let create_node = if node_exists {
        false
    } else {
        match (answers.create_node, ui.as_deref_mut()) {
            (Some(create), _) => create,
            (None, Some(ui)) => ui.confirm(
                &format!(
                    "There is no node in {}. Create it now (you will get its recovery phrase)?",
                    data_dir.display()
                ),
                true,
            )?,
            (None, None) => false,
        }
    };

    // 4. The passphrase the service will use.
    let passphrase = match (answers.passphrase, ui.as_deref_mut()) {
        (Some(setup), _) => setup,
        (None, Some(ui)) if create_node => {
            let typed = ui.secret("Choose the node's passphrase", true)?;
            PassphraseSetup::Write(Secret::new(typed))
        }
        (None, Some(ui)) => {
            let options = [
                "Type it now (the installer stores it in a file only the service's user can read)",
                "A file already holds it",
                "I will put it in the file myself, later",
            ];
            match ui.choose(
                "How does the service get the node's passphrase?",
                &options,
                0,
            )? {
                0 => {
                    PassphraseSetup::Write(Secret::new(ui.secret("The node's passphrase", false)?))
                }
                1 => {
                    let path = ui.text("Path of that file", None)?;
                    let path = PathBuf::from(path.trim());
                    if !path.is_file() {
                        return Err(format!("{} is not a file", path.display()));
                    }
                    PassphraseSetup::ExistingFile(path)
                }
                _ => PassphraseSetup::Later,
            }
        }
        (None, None) => PassphraseSetup::Later,
    };

    // 5. Reaching members behind a router.
    let mut options = DaemonOptions {
        rendezvous: answers.rendezvous,
        relay: answers.relay,
        relay_quic_port: answers.relay_quic_port,
        relay_token: answers.relay_token,
        hosting_quota_gib: answers.hosting_quota_gib,
        memory_mb: answers.memory_mb,
    };
    let network_given = options.rendezvous.is_some() || options.relay.is_some();
    if !network_given {
        if let Some(ui) = ui.as_deref_mut() {
            let wanted = ui.confirm(
                "Use a rendezvous service and a relay? (they let members behind a router find \
                 and reach each other)",
                false,
            )?;
            if wanted {
                options.rendezvous = ask_optional(ui, "Rendezvous URL (empty for none)")?;
                options.relay = ask_optional(ui, "Relay URL (empty for none)")?;
                if options.relay.is_some() {
                    options.relay_quic_port = ask_optional(ui, "Relay QUIC port (empty for none)")?
                        .map(|p| {
                            p.parse::<u16>()
                                .map_err(|_| format!("\"{p}\" is not a port"))
                        })
                        .transpose()?;
                    let choices = [
                        "No token",
                        "Type it now (stored in a private file)",
                        "A file already holds it",
                    ];
                    options.relay_token =
                        match ui.choose("Does the relay need an access token?", &choices, 0)? {
                            0 => None,
                            1 => Some(RelayToken::Write(Secret::new(
                                ui.secret("The relay's access token", false)?,
                            ))),
                            _ => Some(RelayToken::File(PathBuf::from(
                                ui.text("Path of that file", None)?.trim(),
                            ))),
                        };
                }
            }
        }
    }
    if options.hosting_quota_gib.is_none() {
        if let Some(ui) = ui.as_deref_mut() {
            let answer = ui.text(
                "Space offered to each member to host their backups, in GiB",
                Some("50"),
            )?;
            let gib: u64 = answer
                .trim()
                .parse()
                .map_err(|_| format!("\"{}\" is not a number of GiB", answer.trim()))?;
            // 50 is the built-in default: leave it unset so that it follows future defaults.
            if gib != 50 {
                options.hosting_quota_gib = Some(gib);
            }
        }
    }

    // 6. Starting.
    let can_start = !matches!(passphrase, PassphraseSetup::Later);
    let start = match (answers.start, ui.as_deref_mut()) {
        (Some(start), _) => start,
        (None, Some(ui)) if can_start => {
            ui.confirm("Start the service now (and at every boot or login)?", true)?
        }
        (None, _) => can_start,
    };
    let linger = if env.platform == Platform::Linux && scope == Scope::User {
        match (answers.linger, ui.as_deref_mut()) {
            (Some(linger), _) => linger,
            (None, Some(ui)) => ui.confirm(
                "Keep it running when you are logged out (\"lingering\")?",
                true,
            )?,
            (None, None) => false,
        }
    } else {
        false
    };

    // A system service runs as a dedicated user, which cannot run programs from a home
    // directory: offer to copy them where it can.
    let service_bindir = if scope == Scope::System && !system_safe(&env.bindir) {
        let target = PathBuf::from(SYSTEM_BINDIR);
        let agreed = match ui.as_deref_mut() {
            Some(ui) => ui.confirm(
                &format!(
                    "The service's user cannot run programs from {}. Copy amana, amanad and \
                     amanad-service to {}?",
                    env.bindir.display(),
                    target.display()
                ),
                true,
            )?,
            None => true,
        };
        if !agreed {
            return Err(format!(
                "a system service needs the programs in a system location: install Amana \
                 there first (`sudo sh install.sh --prefix {SYSTEM_BINDIR}`)"
            ));
        }
        target
    } else {
        env.bindir.clone()
    };

    let spec = ServiceSpec {
        env: env.clone(),
        service_bindir,
        scope,
        data_dir,
        passphrase,
        options,
        create_node,
        start,
        linger,
    };
    spec.validate()?;
    Ok(spec)
}

fn ask_optional(ui: &mut dyn Ui, question: &str) -> Result<Option<String>, String> {
    let text = ui.text(question, None)?;
    let text = text.trim();
    Ok((!text.is_empty()).then(|| text.to_string()))
}

/// The terminal, with `inquire`.
pub struct TerminalUi;

fn failed(error: inquire::InquireError) -> String {
    match error {
        inquire::InquireError::OperationCanceled | inquire::InquireError::OperationInterrupted => {
            "cancelled: nothing was changed".to_string()
        }
        other => other.to_string(),
    }
}

impl Ui for TerminalUi {
    fn choose(
        &mut self,
        question: &str,
        options: &[&str],
        default: usize,
    ) -> Result<usize, String> {
        let labels: Vec<&str> = options.to_vec();
        inquire::Select::new(question, labels)
            .with_starting_cursor(default)
            .raw_prompt()
            .map(|choice| choice.index)
            .map_err(failed)
    }

    fn confirm(&mut self, question: &str, default: bool) -> Result<bool, String> {
        inquire::Confirm::new(question)
            .with_default(default)
            .prompt()
            .map_err(failed)
    }

    fn text(&mut self, question: &str, default: Option<&str>) -> Result<String, String> {
        let mut prompt = inquire::Text::new(question);
        if let Some(default) = default {
            prompt = prompt.with_default(default);
        }
        prompt.prompt().map_err(failed)
    }

    fn secret(&mut self, question: &str, confirm: bool) -> Result<String, String> {
        let prompt = inquire::Password::new(question)
            .with_display_mode(inquire::PasswordDisplayMode::Masked);
        let prompt = if confirm {
            prompt.with_custom_confirmation_message("Confirm it")
        } else {
            prompt.without_confirmation()
        };
        prompt.prompt().map_err(failed)
    }
}

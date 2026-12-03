//! What installing (or removing) the service comes down to, as data. Pure: nothing here touches
//! the machine, so the plan is what is shown to the person before anything happens.

use std::path::PathBuf;

use super::{
    render, Layout, PassphraseSetup, Platform, RelayToken, Scope, Secret, ServiceSpec,
    SERVICE_NAME, SYSTEM_USER,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Text(String),
    /// Never displayed.
    Secret(Secret),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The dedicated system user (skipped when it exists).
    CreateUser {
        name: String,
        home: PathBuf,
    },
    CreateDir {
        path: PathBuf,
        mode: u32,
        owner: Option<String>,
    },
    WriteFile {
        path: PathBuf,
        mode: u32,
        owner: Option<String>,
        content: Content,
    },
    RemoveFile {
        path: PathBuf,
    },
    /// Copies one of the programs (atomically: a running program keeps working).
    CopyFile {
        from: PathBuf,
        to: PathBuf,
    },
    /// A command. `optional`: a failure is reported but does not stop the rest.
    Run {
        argv: Vec<String>,
        why: String,
        optional: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub steps: Vec<Step>,
    /// What the person has to do next (shown at the end).
    pub notes: Vec<String>,
}

impl Plan {
    /// A human description, secrets masked.
    pub fn describe(&self) -> String {
        let mut out = String::new();
        for (i, step) in self.steps.iter().enumerate() {
            let text = match step {
                Step::CreateUser { name, home } => {
                    format!(
                        "create the system user \"{name}\" (home {})",
                        home.display()
                    )
                }
                Step::CreateDir { path, mode, owner } => format!(
                    "create {} (mode {mode:04o}{})",
                    path.display(),
                    owner_text(owner)
                ),
                Step::WriteFile {
                    path,
                    mode,
                    owner,
                    content,
                } => format!(
                    "write {} (mode {mode:04o}{}){}",
                    path.display(),
                    owner_text(owner),
                    match content {
                        Content::Text(_) => "",
                        Content::Secret(_) => ": a secret, never displayed",
                    }
                ),
                Step::RemoveFile { path } => format!("remove {}", path.display()),
                Step::CopyFile { from, to } => {
                    format!("copy {} to {}", from.display(), to.display())
                }
                Step::Run { argv, why, .. } => format!("run `{}` ({why})", argv.join(" ")),
            };
            out.push_str(&format!("  {}. {text}\n", i + 1));
        }
        out
    }
}

fn owner_text(owner: &Option<String>) -> String {
    owner
        .as_ref()
        .map(|o| format!(", owner {o}"))
        .unwrap_or_default()
}

/// `base` then `extra`, as one command line.
fn join<'a>(base: &[&'a str], extra: &[&'a str]) -> Vec<&'a str> {
    base.iter().chain(extra.iter()).copied().collect()
}

fn run(argv: &[&str], why: &str, optional: bool) -> Step {
    Step::Run {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        why: why.to_string(),
        optional,
    }
}

/// The steps that install the service described by `spec`.
pub fn install_plan(spec: &ServiceSpec) -> Result<Plan, String> {
    spec.validate()?;
    let layout = spec.layout();
    let system = spec.scope == Scope::System;
    let owner = system.then(|| SYSTEM_USER.to_string());
    let mut plan = Plan::default();
    let steps = &mut plan.steps;

    if spec.copies_binaries() {
        // The service's user cannot run programs from a home directory: put them where it can.
        for program in ["amana", "amanad", "amanad-service"] {
            steps.push(Step::CopyFile {
                from: spec.env.bindir.join(program),
                to: spec.service_bindir.join(program),
            });
        }
    }
    if system {
        steps.push(Step::CreateUser {
            name: SYSTEM_USER.into(),
            home: spec.data_dir.clone(),
        });
        steps.push(Step::CreateDir {
            path: spec.data_dir.clone(),
            mode: 0o700,
            owner: owner.clone(),
        });
    }
    // The configuration directory holds the passphrase file: private to its owner. In system
    // mode root owns the directory and the daemon's user may read what is in it.
    steps.push(Step::CreateDir {
        path: layout.config_dir.clone(),
        mode: if system { 0o755 } else { 0o700 },
        owner: None,
    });
    steps.push(Step::WriteFile {
        path: layout.config_file.clone(),
        mode: if system { 0o644 } else { 0o600 },
        owner: None,
        content: Content::Text(render::config_file(spec, &layout)),
    });
    if let PassphraseSetup::Write(secret) = &spec.passphrase {
        steps.push(Step::WriteFile {
            path: layout.passphrase_file.clone(),
            mode: 0o600,
            owner: owner.clone(),
            content: Content::Secret(secret.clone()),
        });
    }
    if let Some(RelayToken::Write(secret)) = &spec.options.relay_token {
        steps.push(Step::WriteFile {
            path: layout.relay_token_file.clone(),
            mode: 0o600,
            owner: owner.clone(),
            content: Content::Secret(secret.clone()),
        });
    }
    if spec.create_node {
        steps.push(init_node(spec, &layout));
    }
    if spec.env.platform == Platform::MacOs {
        if let Some(log) = &layout.log_file {
            if let Some(dir) = log.parent() {
                steps.push(Step::CreateDir {
                    path: dir.to_path_buf(),
                    mode: 0o755,
                    owner: None,
                });
            }
        }
    }
    if let Some(dir) = layout.unit.parent() {
        steps.push(Step::CreateDir {
            path: dir.to_path_buf(),
            mode: 0o755,
            owner: None,
        });
    }
    steps.push(Step::WriteFile {
        path: layout.unit.clone(),
        mode: 0o644,
        owner: None,
        content: Content::Text(match spec.env.platform {
            Platform::Linux => render::systemd_unit(spec, &layout),
            Platform::MacOs => render::launchd_plist(spec, &layout),
        }),
    });

    let can_start = spec.start && !matches!(spec.passphrase, PassphraseSetup::Later);
    match (spec.env.platform, spec.scope) {
        (Platform::Linux, scope) => {
            let ctl: Vec<&'static str> = if scope == Scope::User {
                vec!["systemctl", "--user"]
            } else {
                vec!["systemctl"]
            };
            let with = |extra: &[&'static str]| join(&ctl, extra);
            steps.push(run(
                &with(&["daemon-reload"]),
                "make systemd see the unit",
                false,
            ));
            if can_start {
                steps.push(run(
                    &with(&["enable", "--now", SERVICE_NAME]),
                    "start it now and at every boot",
                    false,
                ));
            } else {
                steps.push(run(
                    &with(&["enable", SERVICE_NAME]),
                    "start it at every boot",
                    false,
                ));
            }
            if scope == Scope::User && spec.linger {
                steps.push(run(
                    &["loginctl", "enable-linger", &spec.env.user],
                    "keep it running when you are logged out",
                    true,
                ));
            }
        }
        (Platform::MacOs, _) => {
            if can_start {
                let domain = format!("gui/{}", spec.env.uid);
                let unit = layout.unit.to_string_lossy().into_owned();
                steps.push(run(
                    &[
                        "launchctl",
                        "bootout",
                        &format!("{domain}/org.amana.amanad"),
                    ],
                    "unload a previous version, if any",
                    true,
                ));
                steps.push(run(
                    &["launchctl", "bootstrap", &domain, &unit],
                    "start it now and at every login",
                    false,
                ));
            }
        }
    }

    plan.notes = notes(spec, &layout, can_start);
    Ok(plan)
}

/// `amana init`, with the passphrase the service will use. As the service's own user for a
/// system service, so that the node's files belong to it.
fn init_node(spec: &ServiceSpec, layout: &Layout) -> Step {
    let amana = spec
        .service_bindir
        .join("amana")
        .to_string_lossy()
        .into_owned();
    let passphrase = match &spec.passphrase {
        PassphraseSetup::ExistingFile(path) => path.clone(),
        _ => layout.passphrase_file.clone(),
    };
    let init = [
        "env".to_string(),
        format!("AMANA_DATA_DIR={}", spec.data_dir.display()),
        amana,
        "init".to_string(),
        "--passphrase-file".to_string(),
        passphrase.to_string_lossy().into_owned(),
    ];
    let argv = if spec.scope == Scope::System {
        ["runuser", "-u", SYSTEM_USER, "--"]
            .iter()
            .map(|s| s.to_string())
            .chain(init)
            .collect()
    } else {
        init.to_vec()
    };
    Step::Run {
        argv,
        why: "create the node and show its recovery phrase".into(),
        optional: false,
    }
}

fn notes(spec: &ServiceSpec, layout: &Layout, started: bool) -> Vec<String> {
    let mut notes = Vec::new();
    if matches!(spec.passphrase, PassphraseSetup::Later) {
        notes.push(format!(
            "Put the node's passphrase (one line) in {}{}, then start the service.",
            layout.passphrase_file.display(),
            if spec.scope == Scope::System {
                format!(" (owner {SYSTEM_USER}, mode 0600)")
            } else {
                " (mode 0600)".to_string()
            }
        ));
    }
    if !spec.create_node && !amana_node::Node::is_initialized(&spec.data_dir) {
        notes.push(format!(
            "There is no node in {} yet: create it with `amana init` (as the service's user, \
             with AMANA_DATA_DIR set to that directory) before starting the service.",
            spec.data_dir.display()
        ));
    }
    if !started {
        notes.push(match (spec.env.platform, spec.scope) {
            (Platform::Linux, Scope::System) => {
                "Start it with: sudo systemctl start amanad".to_string()
            }
            (Platform::Linux, Scope::User) => "Start it with: systemctl --user start amanad".into(),
            (Platform::MacOs, _) => format!(
                "Start it with: launchctl bootstrap gui/{} {}",
                spec.env.uid,
                layout.unit.display()
            ),
        });
    }
    notes.push(match (spec.env.platform, spec.scope) {
        (Platform::Linux, Scope::System) => format!(
            "Use the CLI as the service's user: sudo -u {SYSTEM_USER} env AMANA_DATA_DIR={} amana status",
            spec.data_dir.display()
        ),
        _ if spec.data_dir != spec.env.default_data_dir => format!(
            "The data lives in {}: export AMANA_DATA_DIR={} (or use --data-dir) so that `amana` finds the daemon.",
            spec.data_dir.display(),
            spec.data_dir.display()
        ),
        _ => "Check it with: amana status".to_string(),
    });
    notes.push(format!(
        "Settings (relay, rendezvous, quotas...) are in {}.",
        layout.config_file.display()
    ));
    notes
}

/// The steps that remove the service (the data and the configuration stay).
pub fn uninstall_plan(platform: Platform, scope: Scope, layout: &Layout, uid: u32) -> Plan {
    let mut steps = Vec::new();
    match (platform, scope) {
        (Platform::Linux, scope) => {
            let ctl: &[&'static str] = if scope == Scope::User {
                &["systemctl", "--user"]
            } else {
                &["systemctl"]
            };
            let with = |extra: &[&'static str]| join(ctl, extra);
            steps.push(run(
                &with(&["disable", "--now", SERVICE_NAME]),
                "stop it and forget it",
                true,
            ));
            steps.push(Step::RemoveFile {
                path: layout.unit.clone(),
            });
            steps.push(run(
                &with(&["daemon-reload"]),
                "make systemd forget the unit",
                true,
            ));
        }
        (Platform::MacOs, _) => {
            steps.push(run(
                &[
                    "launchctl",
                    "bootout",
                    &format!("gui/{uid}/org.amana.amanad"),
                ],
                "stop it and forget it",
                true,
            ));
            steps.push(Step::RemoveFile {
                path: layout.unit.clone(),
            });
        }
    }
    Plan {
        steps,
        notes: vec![format!(
            "Kept: your data, and the settings and passphrase file in {}. Remove them by hand to \
             forget everything.",
            layout.config_dir.display()
        )],
    }
}

/// The command that shows the service's state.
pub fn status_command(platform: Platform, scope: Scope, uid: u32) -> Vec<String> {
    let words: Vec<String> = match (platform, scope) {
        (Platform::Linux, Scope::User) => {
            vec!["systemctl", "--user", "status", SERVICE_NAME, "--no-pager"]
                .into_iter()
                .map(String::from)
                .collect()
        }
        (Platform::Linux, Scope::System) => vec!["systemctl", "status", SERVICE_NAME, "--no-pager"]
            .into_iter()
            .map(String::from)
            .collect(),
        (Platform::MacOs, _) => vec![
            "launchctl".to_string(),
            "print".to_string(),
            format!("gui/{uid}/org.amana.amanad"),
        ],
    };
    words
}

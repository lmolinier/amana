use std::{
    io,
    path::{Path, PathBuf},
};

use super::{
    apply::{apply, Host},
    plan::{install_plan, uninstall_plan, Content, Plan, Step},
    render,
    wizard::{complete, Answers, Ui},
    DaemonOptions, Environment, Layout, PassphraseSetup, Platform, RelayToken, Scope, Secret,
    ServiceSpec,
};

fn env(platform: Platform, uid: u32, bindir: &str) -> Environment {
    Environment {
        platform,
        uid,
        user: "ann".into(),
        home: "/home/ann".into(),
        bindir: bindir.into(),
        default_data_dir: "/home/ann/.amana".into(),
    }
}

fn user_spec() -> ServiceSpec {
    ServiceSpec {
        env: env(Platform::Linux, 1000, "/home/ann/.local/bin"),
        service_bindir: "/home/ann/.local/bin".into(),
        scope: Scope::User,
        data_dir: "/home/ann/.amana".into(),
        passphrase: PassphraseSetup::Write(Secret::new("hunter2 hunter2")),
        options: DaemonOptions::default(),
        create_node: false,
        start: true,
        linger: true,
    }
}

fn system_spec() -> ServiceSpec {
    ServiceSpec {
        env: env(Platform::Linux, 0, "/usr/local/bin"),
        service_bindir: "/usr/local/bin".into(),
        scope: Scope::System,
        data_dir: "/var/lib/amana".into(),
        passphrase: PassphraseSetup::Write(Secret::new("hunter2 hunter2")),
        options: DaemonOptions::default(),
        create_node: false,
        start: true,
        linger: false,
    }
}

fn mac_spec() -> ServiceSpec {
    ServiceSpec {
        env: env(Platform::MacOs, 501, "/opt/homebrew/bin"),
        service_bindir: "/opt/homebrew/bin".into(),
        scope: Scope::User,
        data_dir: "/Users/ann/.amana".into(),
        linger: false,
        ..user_spec()
    }
}

fn runs(plan: &Plan) -> Vec<String> {
    plan.steps
        .iter()
        .filter_map(|s| match s {
            Step::Run { argv, .. } => Some(argv.join(" ")),
            _ => None,
        })
        .collect()
}

fn written(plan: &Plan) -> Vec<(&Path, u32, Option<&str>)> {
    plan.steps
        .iter()
        .filter_map(|s| match s {
            Step::WriteFile {
                path, mode, owner, ..
            } => Some((path.as_path(), *mode, owner.as_deref())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_user_service_is_planned_in_the_persons_own_directories() {
    let plan = install_plan(&user_spec()).unwrap();
    let files = written(&plan);
    let config = Path::new("/home/ann/.config/amana");
    assert!(files.contains(&(config.join("amanad.toml").as_path(), 0o600, None)));
    assert!(files.contains(&(config.join("passphrase").as_path(), 0o600, None)));
    assert!(files.contains(&(
        Path::new("/home/ann/.config/systemd/user/amanad.service"),
        0o644,
        None
    )));
    assert_eq!(
        runs(&plan),
        [
            "systemctl --user daemon-reload",
            "systemctl --user enable --now amanad",
            "loginctl enable-linger ann",
        ]
    );
    // No dedicated user, nothing outside the home directory.
    assert!(!plan
        .steps
        .iter()
        .any(|s| matches!(s, Step::CreateUser { .. })));
    for (path, _, _) in files {
        assert!(path.starts_with("/home/ann"), "{}", path.display());
    }
}

#[test]
fn a_system_service_gets_a_dedicated_user_and_private_files() {
    let mut spec = system_spec();
    spec.create_node = true;
    let plan = install_plan(&spec).unwrap();
    assert!(matches!(plan.steps[0], Step::CreateUser { ref name, .. } if name == "amana"));
    let files = written(&plan);
    assert!(files.contains(&(Path::new("/etc/amana/passphrase"), 0o600, Some("amana"))));
    assert!(files.contains(&(Path::new("/etc/amana/amanad.toml"), 0o644, None)));
    assert!(files.contains(&(Path::new("/etc/systemd/system/amanad.service"), 0o644, None)));
    let commands = runs(&plan);
    assert_eq!(commands[1], "systemctl daemon-reload");
    assert_eq!(commands[2], "systemctl enable --now amanad");
    assert_eq!(
        commands[0],
        "runuser -u amana -- env AMANA_DATA_DIR=/var/lib/amana /usr/local/bin/amana init \
         --passphrase-file /etc/amana/passphrase",
        "the node is created by the service's own user, before the unit is started"
    );
    // The node is created after the passphrase file exists, and before the service starts.
    let position = |wanted: &dyn Fn(&Step) -> bool| plan.steps.iter().position(wanted).unwrap();
    let passphrase =
        position(&|s| matches!(s, Step::WriteFile { path, .. } if path.ends_with("passphrase")));
    let init =
        position(&|s| matches!(s, Step::Run { argv, .. } if argv.contains(&"init".to_string())));
    let enable =
        position(&|s| matches!(s, Step::Run { argv, .. } if argv.contains(&"enable".to_string())));
    assert!(passphrase < init && init < enable);
}

#[test]
fn secrets_never_show_in_the_plan_or_in_debug_output() {
    let mut spec = user_spec();
    spec.options = DaemonOptions {
        relay: Some("https://relay.example.org:8443".into()),
        relay_token: Some(RelayToken::Write(Secret::new("tok-3n-s3cret"))),
        ..DaemonOptions::default()
    };
    let plan = install_plan(&spec).unwrap();
    for text in [plan.describe(), format!("{plan:?}"), format!("{spec:?}")] {
        assert!(!text.contains("hunter2"), "{text}");
        assert!(!text.contains("tok-3n-s3cret"), "{text}");
    }
    // No text file contains them either: they only go to their own private files.
    for step in &plan.steps {
        if let Step::WriteFile {
            content: Content::Text(text),
            ..
        } = step
        {
            assert!(!text.contains("hunter2") && !text.contains("tok-3n-s3cret"));
        }
    }
    let token_file = written(&plan)
        .into_iter()
        .find(|(p, _, _)| p.ends_with("relay-token"))
        .unwrap();
    assert_eq!(token_file.1, 0o600);
}

#[test]
fn the_environment_file_carries_the_choices_quoted() {
    let mut spec = user_spec();
    spec.options = DaemonOptions {
        rendezvous: Some("https://rdv.example.org".into()),
        relay: Some("https://relay.example.org:8443".into()),
        relay_quic_port: Some(7842),
        relay_token: Some(RelayToken::File("/home/ann/relay.tok".into())),
        hosting_quota_gib: Some(120),
        memory_mb: Some(400),
    };
    let layout = spec.layout();
    let text = render::config_file(&spec, &layout);
    for expected in [
        "passphrase_file = \"/home/ann/.config/amana/passphrase\"",
        "rendezvous = \"https://rdv.example.org\"",
        "relay = \"https://relay.example.org:8443\"",
        "relay_quic_port = 7842",
        "relay_token_file = \"/home/ann/relay.tok\"",
        "hosting_quota_gib = 120",
        "memory_mb = 400",
    ] {
        assert!(text.contains(expected), "missing {expected} in:\n{text}");
    }
    // The file is valid TOML, and a quote inside a value cannot break out of it.
    spec.options.rendezvous = Some("https://x.example/\"it\\s".into());
    let text = render::config_file(&spec, &layout);
    let parsed: toml::Table = text.parse().unwrap_or_else(|e| panic!("{e}:\n{text}"));
    assert_eq!(
        parsed["rendezvous"].as_str(),
        Some("https://x.example/\"it\\s")
    );
    // A passphrase file elsewhere is what the service is told to read.
    spec.passphrase = PassphraseSetup::ExistingFile("/srv/amana.pass".into());
    assert!(render::config_file(&spec, &layout).contains("passphrase_file = \"/srv/amana.pass\""));
}

#[test]
fn the_units_say_who_runs_what_and_where() {
    let user = user_spec();
    let text = render::systemd_unit(&user, &user.layout());
    assert!(text.contains("ExecStart=/home/ann/.local/bin/amanad-service"));
    assert!(text.contains("Environment=AMANAD_CONFIG=/home/ann/.config/amana/amanad.toml"));
    assert!(text.contains("WantedBy=default.target"));
    assert!(!text.contains("User="), "a user service runs as the person");
    assert!(text.contains("RestartPreventExitStatus=78"));

    let system = system_spec();
    let text = render::systemd_unit(&system, &system.layout());
    assert!(text.contains("User=amana\nGroup=amana"));
    assert!(text.contains("ExecStart=/usr/local/bin/amanad-service"));
    assert!(
        text.contains("ProtectSystem=strict") && text.contains("ReadWritePaths=/var/lib/amana")
    );
    assert!(text.contains("WantedBy=multi-user.target"));

    let mac = mac_spec();
    let text = render::launchd_plist(&mac, &mac.layout());
    assert!(text.contains("<string>/opt/homebrew/bin/amanad-service</string>"));
    assert!(text.contains("<key>AMANAD_CONFIG</key>"));
    assert!(text.contains("/home/ann/Library/Logs/amanad.log"));
    let comment = text
        .split("<!--")
        .nth(1)
        .unwrap()
        .split("-->")
        .next()
        .unwrap();
    assert!(
        !comment.contains("--"),
        "an XML comment may not contain two hyphens: {comment}"
    );
}

#[test]
fn a_macos_service_is_started_with_launchctl() {
    let plan = install_plan(&mac_spec()).unwrap();
    assert_eq!(
        runs(&plan),
        [
            "launchctl bootout gui/501/org.amana.amanad",
            "launchctl bootstrap gui/501 /home/ann/Library/LaunchAgents/org.amana.amanad.plist",
        ]
    );
}

#[test]
fn nothing_is_started_without_a_passphrase_or_when_declined() {
    let mut later = user_spec();
    later.passphrase = PassphraseSetup::Later;
    let plan = install_plan(&later).unwrap();
    assert_eq!(
        runs(&plan)[1],
        "systemctl --user enable amanad",
        "enabled, not started"
    );
    assert!(!written(&plan)
        .iter()
        .any(|(p, _, _)| p.ends_with("passphrase")));
    assert!(plan
        .notes
        .iter()
        .any(|n| n.contains("passphrase") && n.contains("then start")));

    let mut declined = user_spec();
    declined.start = false;
    let plan = install_plan(&declined).unwrap();
    assert!(runs(&plan).contains(&"systemctl --user enable amanad".to_string()));
    assert!(plan
        .notes
        .iter()
        .any(|n| n.contains("systemctl --user start amanad")));
}

#[test]
fn what_cannot_work_is_refused_with_what_to_do() {
    let mut spec = system_spec();
    spec.env.platform = Platform::MacOs;
    assert!(spec
        .validate()
        .unwrap_err()
        .contains("only available on Linux"));

    let mut spec = system_spec();
    spec.env.uid = 1000;
    assert!(spec.validate().unwrap_err().contains("installed as root"));

    let mut spec = user_spec();
    spec.env.uid = 0;
    assert!(spec.validate().unwrap_err().contains("not to root"));

    // The service's user cannot run programs from a home directory, whatever copies exist.
    let mut spec = system_spec();
    spec.env.bindir = "/home/ann/.local/bin".into();
    spec.service_bindir = "/home/ann/.local/bin".into();
    assert!(spec.validate().unwrap_err().contains("cannot run programs"));

    // A user service runs the programs where they are.
    let mut spec = user_spec();
    spec.service_bindir = "/usr/local/bin".into();
    assert!(spec.validate().unwrap_err().contains("where they are"));

    let mut spec = user_spec();
    spec.data_dir = "relative/dir".into();
    assert!(spec.validate().unwrap_err().contains("absolute"));

    let mut spec = user_spec();
    spec.data_dir = "/home/ann/my data".into();
    assert!(spec.validate().unwrap_err().contains("special character"));

    let mut spec = user_spec();
    spec.options.relay_token = Some(RelayToken::File("/x".into()));
    assert!(spec.validate().unwrap_err().contains("needs a relay URL"));

    let mut spec = user_spec();
    spec.options.relay = Some("ftp://relay".into());
    assert!(spec.validate().unwrap_err().contains("http(s)"));

    let mut spec = user_spec();
    spec.create_node = true;
    spec.passphrase = PassphraseSetup::Later;
    assert!(spec
        .validate()
        .unwrap_err()
        .contains("needs its passphrase"));

    let mut spec = user_spec();
    spec.passphrase = PassphraseSetup::Write(Secret::new(""));
    assert!(spec.validate().unwrap_err().contains("empty"));

    let mut spec = user_spec();
    spec.options.hosting_quota_gib = Some(0);
    assert!(spec.validate().is_err());
}

#[test]
fn uninstalling_keeps_the_data_and_the_settings() {
    let spec = user_spec();
    let layout = Layout::of(spec.env.platform, spec.scope, &spec.env);
    let plan = uninstall_plan(Platform::Linux, Scope::User, &layout, 1000);
    assert_eq!(
        runs(&plan),
        [
            "systemctl --user disable --now amanad",
            "systemctl --user daemon-reload"
        ]
    );
    assert!(plan.steps.contains(&Step::RemoveFile {
        path: layout.unit.clone()
    }));
    assert_eq!(
        plan.steps
            .iter()
            .filter(|s| matches!(s, Step::RemoveFile { .. }))
            .count(),
        1,
        "only the unit is removed"
    );
    assert!(plan.notes[0].contains("Kept"));
}

/// A host that records what it is asked to do.
#[derive(Default)]
struct Recorder {
    calls: Vec<String>,
    users: Vec<String>,
    fail_commands_with: Option<i32>,
}

impl Host for Recorder {
    fn user_exists(&mut self, name: &str) -> bool {
        self.users.iter().any(|u| u == name)
    }
    fn create_user(&mut self, name: &str, _: &Path) -> io::Result<()> {
        self.calls.push(format!("user {name}"));
        Ok(())
    }
    fn create_dir(&mut self, path: &Path, mode: u32) -> io::Result<()> {
        self.calls.push(format!("dir {} {mode:o}", path.display()));
        Ok(())
    }
    fn write_file(&mut self, path: &Path, mode: u32, content: &[u8]) -> io::Result<()> {
        self.calls.push(format!(
            "write {} {mode:o} {}b",
            path.display(),
            content.len()
        ));
        Ok(())
    }
    fn remove_file(&mut self, path: &Path) -> io::Result<()> {
        self.calls.push(format!("rm {}", path.display()));
        Err(io::ErrorKind::NotFound.into())
    }
    fn copy_executable(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        self.calls
            .push(format!("copy {} {}", from.display(), to.display()));
        Ok(())
    }
    fn chown(&mut self, path: &Path, owner: &str) -> io::Result<()> {
        self.calls.push(format!("chown {owner} {}", path.display()));
        Ok(())
    }
    fn run(&mut self, argv: &[String]) -> io::Result<i32> {
        self.calls.push(format!("run {}", argv.join(" ")));
        Ok(self.fail_commands_with.unwrap_or(0))
    }
}

#[test]
fn applying_a_plan_does_each_step_in_order_and_gives_secrets_to_their_owner() {
    let plan = install_plan(&system_spec()).unwrap();
    let mut host = Recorder::default();
    let mut report = Vec::new();
    apply(&plan, &mut host, false, &mut report).unwrap();
    assert_eq!(host.calls[0], "user amana");
    let passphrase = host
        .calls
        .iter()
        .position(|c| c.starts_with("write /etc/amana/passphrase 600"))
        .unwrap();
    assert_eq!(
        host.calls[passphrase + 1],
        "chown amana /etc/amana/passphrase"
    );
    assert_eq!(
        host.calls.last().unwrap(),
        "run systemctl enable --now amanad"
    );
    assert!(!String::from_utf8(report).unwrap().contains("hunter2"));

    // An existing user is not created again.
    let mut host = Recorder {
        users: vec!["amana".into()],
        ..Recorder::default()
    };
    apply(&plan, &mut host, false, &mut Vec::new()).unwrap();
    assert!(!host.calls.iter().any(|c| c.starts_with("user ")));
}

#[test]
fn files_only_writes_the_files_and_runs_nothing() {
    let plan = install_plan(&user_spec()).unwrap();
    let mut host = Recorder::default();
    apply(&plan, &mut host, true, &mut Vec::new()).unwrap();
    assert!(host.calls.iter().any(|c| c.starts_with("write ")));
    assert!(!host.calls.iter().any(|c| c.starts_with("run ")));
}

#[test]
fn a_failing_command_stops_the_install_unless_it_is_optional() {
    let plan = install_plan(&user_spec()).unwrap();
    let mut host = Recorder {
        fail_commands_with: Some(1),
        ..Recorder::default()
    };
    let error = apply(&plan, &mut host, false, &mut Vec::new()).unwrap_err();
    assert!(error.contains("systemctl --user daemon-reload"), "{error}");
    // The optional linger step alone only warns.
    let only_optional = Plan {
        steps: plan
            .steps
            .iter()
            .filter(|s| matches!(s, Step::Run { optional: true, .. }))
            .cloned()
            .collect(),
        notes: vec![],
    };
    let mut report = Vec::new();
    apply(&only_optional, &mut host, false, &mut report).unwrap();
    assert!(String::from_utf8(report).unwrap().contains("could not"));
    // Removing a file that is already gone is not an error.
    let gone = Plan {
        steps: vec![Step::RemoveFile {
            path: PathBuf::from("/x"),
        }],
        notes: vec![],
    };
    apply(&gone, &mut host, false, &mut Vec::new()).unwrap();
}

/// A person who answers from a script, and fails the test if asked something unexpected.
struct Script {
    answers: Vec<String>,
    asked: Vec<String>,
}

impl Script {
    fn new(answers: &[&str]) -> Self {
        Self {
            answers: answers.iter().rev().map(|s| s.to_string()).collect(),
            asked: Vec::new(),
        }
    }
    fn next(&mut self, question: &str) -> Result<String, String> {
        self.asked.push(question.to_string());
        self.answers
            .pop()
            .ok_or_else(|| format!("unexpected question: {question}"))
    }
}

impl Ui for Script {
    fn choose(&mut self, q: &str, options: &[&str], _: usize) -> Result<usize, String> {
        let a = self.next(q)?;
        let index: usize = a.parse().unwrap();
        assert!(index < options.len());
        Ok(index)
    }
    fn confirm(&mut self, q: &str, _: bool) -> Result<bool, String> {
        Ok(self.next(q)? == "y")
    }
    fn text(&mut self, q: &str, default: Option<&str>) -> Result<String, String> {
        let a = self.next(q)?;
        Ok(if a == "<default>" {
            default.unwrap_or("").to_string()
        } else {
            a
        })
    }
    fn secret(&mut self, q: &str, _: bool) -> Result<String, String> {
        self.next(q)
    }
}

fn fresh_env(platform: Platform, uid: u32, dir: &Path) -> Environment {
    Environment {
        default_data_dir: dir.join("node"),
        home: dir.to_path_buf(),
        ..env(platform, uid, "/usr/local/bin")
    }
}

#[test]
fn the_wizard_asks_what_was_not_given_and_builds_a_working_spec() {
    let dir = tempfile::tempdir().unwrap();
    let environment = fresh_env(Platform::Linux, 1000, dir.path());
    let mut ui = Script::new(&[
        "0",                       // user service
        "<default>",               // data directory
        "y",                       // create the node
        "correct horse battery",   // its passphrase
        "y",                       // use rendezvous and relay
        "https://rdv.example.org", // rendezvous
        "https://relay.example.org:8443",
        "7842",
        "1", // type the relay token
        "relay-token",
        "120", // hosting quota
        "y",   // start
        "n",   // linger
    ]);
    let spec = complete(&environment, Answers::default(), Some(&mut ui)).unwrap();
    assert_eq!(spec.scope, Scope::User);
    assert_eq!(spec.data_dir, dir.path().join("node"));
    assert!(spec.create_node && spec.start && !spec.linger);
    assert_eq!(
        spec.passphrase,
        PassphraseSetup::Write(Secret::new("correct horse battery"))
    );
    assert_eq!(
        spec.options.rendezvous.as_deref(),
        Some("https://rdv.example.org")
    );
    assert_eq!(spec.options.relay_quic_port, Some(7842));
    assert_eq!(spec.options.hosting_quota_gib, Some(120));
    assert!(ui.answers.is_empty(), "every scripted answer was used");
    install_plan(&spec).unwrap();
}

#[test]
fn the_wizard_does_not_ask_what_the_flags_already_said() {
    let dir = tempfile::tempdir().unwrap();
    let environment = fresh_env(Platform::Linux, 1000, dir.path());
    let answers = Answers {
        scope: Some(Scope::User),
        data_dir: Some(dir.path().join("data")),
        passphrase: Some(PassphraseSetup::ExistingFile("/home/ann/pass".into())),
        create_node: Some(false),
        rendezvous: Some("https://rdv.example.org".into()),
        hosting_quota_gib: Some(10),
        start: Some(false),
        linger: Some(true),
        ..Answers::default()
    };
    let mut ui = Script::new(&[]);
    let spec = complete(&environment, answers, Some(&mut ui)).unwrap();
    assert!(ui.asked.is_empty(), "asked: {:?}", ui.asked);
    assert!(!spec.start && spec.linger);
}

#[test]
fn without_a_terminal_every_missing_answer_takes_its_default() {
    let dir = tempfile::tempdir().unwrap();
    let spec = complete(
        &fresh_env(Platform::Linux, 1000, dir.path()),
        Answers::default(),
        None,
    )
    .unwrap();
    assert_eq!(spec.scope, Scope::User);
    assert_eq!(spec.passphrase, PassphraseSetup::Later, "never invented");
    assert!(!spec.start && !spec.linger && !spec.create_node);

    // As root the default is a system service, in the system's own directory.
    let spec = complete(
        &fresh_env(Platform::Linux, 0, Path::new("/root")),
        Answers::default(),
        None,
    )
    .unwrap();
    assert_eq!(spec.scope, Scope::System);
    assert_eq!(spec.data_dir, Path::new("/var/lib/amana"));
}

#[test]
fn macos_only_offers_a_user_service() {
    let dir = tempfile::tempdir().unwrap();
    let environment = fresh_env(Platform::MacOs, 501, dir.path());
    let mut ui = Script::new(&["<default>", "n", "2", "n", "<default>"]);
    let spec = complete(&environment, Answers::default(), Some(&mut ui)).unwrap();
    assert_eq!(spec.scope, Scope::User);
    assert!(!ui
        .asked
        .iter()
        .any(|q| q.contains("How should the daemon run")));
    assert!(!spec.linger, "lingering is a Linux notion");
}

#[test]
fn a_homebrew_keg_path_becomes_its_stable_link() {
    use super::stable_bindir;
    assert_eq!(
        stable_bindir(Path::new("/opt/homebrew/Cellar/amana/0.4.0/bin")),
        Path::new("/opt/homebrew/opt/amana/bin")
    );
    assert_eq!(
        stable_bindir(Path::new(
            "/home/linuxbrew/.linuxbrew/Cellar/amana/0.4.0/bin"
        )),
        Path::new("/home/linuxbrew/.linuxbrew/opt/amana/bin")
    );
    assert_eq!(
        stable_bindir(Path::new("/home/ann/.local/bin")),
        Path::new("/home/ann/.local/bin")
    );
}

#[test]
fn the_elevated_command_repeats_the_arguments_and_never_asks_twice() {
    use super::elevate::{command, find_elevator, manual_hint, with_system_flag, Elevator};
    let args: Vec<String> = ["service", "install", "--yes"].map(String::from).to_vec();
    let exe = Path::new("/home/ann/.local/bin/amana");

    assert_eq!(
        with_system_flag(&args),
        ["service", "install", "--yes", "--system"]
    );
    let again = with_system_flag(&with_system_flag(&args));
    assert_eq!(again.iter().filter(|a| *a == "--system").count(), 1);

    assert_eq!(
        command(Elevator::Sudo, exe, &with_system_flag(&args), &[]),
        [
            "sudo",
            "--",
            "/home/ann/.local/bin/amana",
            "service",
            "install",
            "--yes",
            "--system"
        ]
    );
    assert_eq!(
        command(Elevator::Sudo, exe, &args, &["AMANA_BINDIR".to_string()])[1],
        "--preserve-env=AMANA_BINDIR"
    );
    assert_eq!(
        command(Elevator::Doas, exe, &args, &[]),
        [
            "doas",
            "/home/ann/.local/bin/amana",
            "service",
            "install",
            "--yes"
        ]
    );

    // sudo first, then doas, else nothing.
    assert_eq!(
        find_elevator(|p| p == "sudo" || p == "doas"),
        Some(Elevator::Sudo)
    );
    assert_eq!(find_elevator(|p| p == "doas"), Some(Elevator::Doas));
    assert_eq!(find_elevator(|_| false), None);
    let hint = manual_hint(exe, &args);
    assert!(
        hint.contains("log in as root") && hint.contains("--system"),
        "{hint}"
    );
}

#[test]
fn a_system_service_installed_from_a_home_directory_copies_the_programs_first() {
    let mut spec = system_spec();
    spec.env.bindir = "/home/ann/.local/bin".into();
    spec.service_bindir = "/usr/local/bin".into();
    assert!(spec.copies_binaries());
    spec.validate().unwrap();
    let plan = install_plan(&spec).unwrap();
    let copies: Vec<_> = plan
        .steps
        .iter()
        .filter_map(|s| match s {
            Step::CopyFile { from, to } => {
                Some((from.display().to_string(), to.display().to_string()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        copies,
        [
            (
                "/home/ann/.local/bin/amana".to_string(),
                "/usr/local/bin/amana".to_string()
            ),
            (
                "/home/ann/.local/bin/amanad".to_string(),
                "/usr/local/bin/amanad".to_string()
            ),
            (
                "/home/ann/.local/bin/amanad-service".to_string(),
                "/usr/local/bin/amanad-service".to_string()
            ),
        ]
    );
    assert!(
        matches!(plan.steps[0], Step::CopyFile { .. }),
        "before anything runs them"
    );
    // The unit and the node creation use the copies, not the home directory.
    let unit = written(&plan)
        .into_iter()
        .find(|(p, _, _)| p.ends_with("amanad.service"))
        .unwrap();
    assert_eq!(unit.0, Path::new("/etc/systemd/system/amanad.service"));
    let text = render::systemd_unit(&spec, &spec.layout());
    assert!(
        text.contains("ExecStart=/usr/local/bin/amanad-service"),
        "{text}"
    );
    assert!(!text.contains("/home/ann"), "{text}");
    spec.create_node = true;
    let plan = install_plan(&spec).unwrap();
    assert!(
        runs(&plan)[0].contains("/usr/local/bin/amana init"),
        "{:?}",
        runs(&plan)
    );
    assert!(plan
        .describe()
        .contains("copy /home/ann/.local/bin/amana to /usr/local/bin/amana"));

    let mut host = Recorder::default();
    apply(&plan, &mut host, true, &mut Vec::new()).unwrap();
    assert_eq!(
        host.calls[0],
        "copy /home/ann/.local/bin/amana /usr/local/bin/amana"
    );

    // Nothing to copy when the programs already are in a system location.
    assert!(!install_plan(&system_spec())
        .unwrap()
        .steps
        .iter()
        .any(|s| matches!(s, Step::CopyFile { .. })));
}

#[test]
fn the_wizard_offers_to_copy_the_programs_for_a_system_service() {
    let dir = tempfile::tempdir().unwrap();
    let environment = Environment {
        bindir: "/home/ann/.local/bin".into(),
        ..fresh_env(Platform::Linux, 0, dir.path())
    };
    let answers = || Answers {
        scope: Some(Scope::System),
        data_dir: Some(dir.path().join("data")),
        create_node: Some(false),
        passphrase: Some(PassphraseSetup::Later),
        rendezvous: Some("https://rdv.example.org".into()),
        hosting_quota_gib: Some(10),
        start: Some(false),
        ..Answers::default()
    };

    let mut ui = Script::new(&["y"]);
    let spec = complete(&environment, answers(), Some(&mut ui)).unwrap();
    assert_eq!(ui.asked.len(), 1);
    assert!(ui.asked[0].contains("Copy amana, amanad and amanad-service to /usr/local/bin"));
    assert_eq!(spec.service_bindir, Path::new("/usr/local/bin"));
    assert!(spec.copies_binaries());

    let mut ui = Script::new(&["n"]);
    let error = complete(&environment, answers(), Some(&mut ui)).unwrap_err();
    assert!(
        error.contains("install.sh --prefix /usr/local/bin"),
        "{error}"
    );

    // Without a terminal the copy is part of the plan, which is shown before it is applied.
    let spec = complete(&environment, answers(), None).unwrap();
    assert_eq!(spec.service_bindir, Path::new("/usr/local/bin"));

    // Nothing is asked when the programs are already in a system location.
    let environment = fresh_env(Platform::Linux, 0, dir.path());
    let mut ui = Script::new(&[]);
    complete(&environment, answers(), Some(&mut ui)).unwrap();
    assert!(ui.asked.is_empty());
}

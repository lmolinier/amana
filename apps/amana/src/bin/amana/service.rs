//! Installing the daemon as a service, and the check for updates.

use super::*;

/// `amana service ...`: the questions and the confirmation are here, the rest is in
/// `amana_app::service`.
pub(crate) fn service_command(cli: &Cli, command: &ServiceCommand) -> Result<(), Failure> {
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
                memory_mb: args.memory_mb,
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
pub(crate) fn update(as_json: bool) -> Result<(), Failure> {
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

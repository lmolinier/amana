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

#[path = "amana/cli.rs"]
mod cli;
#[path = "amana/daemon.rs"]
mod daemon;
#[path = "amana/remote.rs"]
mod remote;
#[path = "amana/service.rs"]
mod service;

use cli::*;
use daemon::*;
use remote::*;
use service::*;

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

//! The thin client (`--remote`): commands that go to a node over the network.

use super::*;

// ----- Thin client (--remote) ---------------------------------------------------------

pub(crate) fn client_key_path(cli: &Cli) -> PathBuf {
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

pub(crate) fn remote_init(cli: &Cli) -> Result<(), Failure> {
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
pub(crate) fn client_options(cli: &Cli) -> Result<amana_client::ClientOptions, Failure> {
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
pub(crate) fn remote_enroll(
    cli: &Cli,
    token: &str,
    passphrase_file: Option<&Path>,
) -> Result<(), Failure> {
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
pub(crate) fn remote_unlock(cli: &Cli, passphrase_file: Option<&Path>) -> Result<(), Failure> {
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
pub(crate) fn account_quota(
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
pub(crate) fn account_quota_update(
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

pub(crate) fn remote_command(cli: &Cli, command: &Command) -> Result<(), Failure> {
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
pub(crate) fn remote_get(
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

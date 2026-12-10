//! Commands answered by the local daemon, over its socket.

use super::*;

// ----- Commands via the daemon --------------------------------------------------------

pub(crate) fn via_daemon(socket: &Path, command: &Command, as_json: bool) -> Result<(), Failure> {
    let reply = call_ok(socket, &to_request(command))?;
    output(&reply, as_json)
}

/// Send a request to the daemon; an error response becomes a failure.
pub(crate) fn call_ok(socket: &Path, request: &Request) -> Result<Reply, Failure> {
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

pub(crate) fn output(reply: &Reply, as_json: bool) -> Result<(), Failure> {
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
pub(crate) fn token_arg(raw: &str) -> String {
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
pub(crate) fn retention(
    socket: &Path,
    command: &RetentionCommand,
    as_json: bool,
) -> Result<(), Failure> {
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
pub(crate) fn quota(socket: &Path, command: &QuotaCommand, as_json: bool) -> Result<(), Failure> {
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
pub(crate) fn limits(socket: &Path, command: &LimitsCommand, as_json: bool) -> Result<(), Failure> {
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
pub(crate) fn admit(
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

pub(crate) fn to_request(command: &Command) -> Request {
    match command {
        Command::Remote(RemoteCommand::Authorize { key, label }) => Request::RemoteAuthorize {
            device: key.clone(),
            label: label.clone(),
        },
        Command::Remote(RemoteCommand::Pair { minutes }) => Request::RemotePair {
            ttl_secs: Some(minutes.saturating_mul(60)),
        },
        Command::Remote(RemoteCommand::Revoke {
            key,
            unlock_key: true,
        }) => Request::RemoteUnlockKeyRevoke {
            device: key.clone(),
        },
        Command::Remote(RemoteCommand::Revoke { key, .. }) => Request::RemoteRevoke {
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
        Command::Rescan => Request::Rescan,
        Command::Memory => Request::Memory,
        Command::Jobs(JobsCommand::Status) => Request::Jobs,
        Command::Jobs(JobsCommand::Pause { kind }) => Request::JobsPause { kind: kind.clone() },
        Command::Jobs(JobsCommand::Resume { kind }) => Request::JobsResume { kind: kind.clone() },
        Command::Jobs(JobsCommand::Run) => Request::Rescan,
        Command::Jobs(JobsCommand::Index) => Request::IndexStatus,
        Command::Jobs(JobsCommand::Rebuild { kind }) => Request::JobsRebuild { kind: kind.clone() },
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
        Command::Community(CommunityCommand::Leave { community }) => Request::CommunityLeave {
            community: community.clone(),
        },
        Command::Space(SpaceCommand::Delete { space, confirm }) => Request::SpaceDelete {
            space: space.clone(),
            confirm: confirm.clone().unwrap_or_default(),
        },
        Command::Space(SpaceCommand::Forget { space }) => Request::SpaceForget {
            space: space.clone(),
        },
        Command::Community(CommunityCommand::Promote { community, member }) => {
            Request::CommunityPromote {
                community: community.clone(),
                member: member.clone(),
            }
        }
        Command::Community(CommunityCommand::Demote { community, member }) => {
            Request::CommunityDemote {
                community: community.clone(),
                member: member.clone(),
            }
        }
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
pub(crate) fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn print_rendered(reply: &Reply) {
    let r = amana_app::render::render_reply(reply);
    print!("{}", r.out);
    eprint!("{}", r.err);
}

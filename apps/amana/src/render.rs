//! Human-readable rendering of the daemon's replies (`--json` mode does not need it).
//!
//! Kept apart from the binary so it can be tested without a daemon: each reply has its own
//! formatting, and a test pins the important phrases.

use std::fmt::Write as _;

use amana_node::control::Reply;

use crate::{format_utc, human_size};

/// What the command writes: the normal output, and the accompanying messages (stderr).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub out: String,
    pub err: String,
}

macro_rules! o {
    ($w:expr) => {{
        let _ = writeln!($w);
    }};
    ($w:expr, $($arg:tt)*) => {{
        let _ = writeln!($w, $($arg)*);
    }};
}

/// Formats a reply for a human.
pub fn render_reply(reply: &Reply) -> Rendered {
    let mut out = String::new();
    let mut err = String::new();
    match reply {
        Reply::Status(s) => {
            o!(out, "Member:        {}", s.member_id);
            o!(out, "Fingerprint:   {}", s.fingerprint);
            o!(out, "Spaces:        {}", s.spaces);
            o!(out, "Communities:   {}", s.communities);
        }
        Reply::Space(s) => o!(out, "Space \"{}\" created ({}).", s.name, &s.id[..8]),
        Reply::Spaces { spaces } => {
            if spaces.is_empty() {
                o!(out, "No spaces. Create one with: amana space create <name>");
            }
            for s in spaces {
                o!(
                    out,
                    "{:<24} {}  epoch {}  {}",
                    s.name,
                    &s.id[..8],
                    s.epoch,
                    if s.owned { "owner" } else { "read-only" }
                );
            }
        }
        Reply::File(f) => o!(
            out,
            "{}, {} chunk(s), fingerprint {}",
            human_size(f.size),
            f.chunks,
            &f.content_hash[..16]
        ),
        Reply::Entries { entries } => {
            for e in entries {
                match e.kind.as_str() {
                    "dir" => o!(out, "{:>10}  {:<20}  {}/", "-", "", e.name),
                    _ => o!(
                        out,
                        "{:>10}  {:<20}  {}",
                        human_size(e.size.unwrap_or(0)),
                        e.modified.map(format_utc).unwrap_or_default(),
                        e.name
                    ),
                }
            }
        }
        Reply::History { versions } => {
            for v in versions {
                o!(
                    out,
                    "#{:<4} {}  {}  by {}",
                    v.seq,
                    format_utc(v.timestamp),
                    &v.version[..12],
                    v.author
                );
            }
        }
        Reply::RemoteClient(c) => o!(
            out,
            "Client \"{}\" authorized ({}).",
            c.label,
            &c.device[..16]
        ),
        Reply::RemoteClients { clients } => {
            if clients.is_empty() {
                o!(
                    out,
                    "No remote clients. Authorize one with: amana remote authorize <key>"
                );
            }
            for c in clients {
                let unlock = match c.unlock_key {
                    Some(since) => format!("unlock key since {}", format_utc(since)),
                    None => "no unlock key".to_string(),
                };
                o!(
                    out,
                    "{:<24} {}  added {}  {}",
                    c.label,
                    c.device,
                    format_utc(c.added),
                    unlock
                );
            }
        }
        Reply::Community(c) => o!(out, "Community \"{}\" created ({}).", c.name, &c.id[..8]),
        Reply::Communities { communities } => {
            if communities.is_empty() {
                o!(
                    out,
                    "No communities. Create one with: amana community create <name>"
                );
            }
            for c in communities {
                o!(
                    out,
                    "{:<24} {}  {} member(s)  you are {}",
                    c.name,
                    &c.id[..8],
                    c.members,
                    c.my_role
                );
            }
        }
        Reply::Identity(i) => {
            o!(out, "Member:      {}", i.member_id);
            o!(out, "Fingerprint: {}", i.fingerprint);
            o!(
                out,
                "\nToken to hand out to receive a share (compare the fingerprint aloud):"
            );
            o!(out, "{}", i.member_token);
        }
        // Tokens go alone on standard output (`amana … > file` or `$(…)`); the instructions go to
        // standard error.
        Reply::Token(t) => {
            o!(err, "{}", t.note);
            o!(out, "{}", t.token);
        }
        Reply::JoinStarted(j) => {
            o!(
                err,
                "Invitation recorded for \"{}\". Send the request below to the administrator\n\
                 and tell them your fingerprint through another channel:\n\n  {}\n",
                j.community,
                j.fingerprint
            );
            o!(out, "{}", j.token);
        }
        Reply::JoinInfo(i) => {
            o!(out, "Applicant fingerprint: {}", i.fingerprint);
            if let Some(c) = &i.community {
                o!(out, "Target community: {c}");
            }
        }
        Reply::Members { members } => {
            for m in members {
                o!(
                    out,
                    "{}  {:<7} {}",
                    &m.member_id[..16],
                    m.role,
                    if m.is_me { "(you)" } else { "" }
                );
            }
        }
        Reply::Imported(r) => o!(
            out,
            "{} update(s) applied, {} rejected.",
            r.applied,
            r.rejected
        ),
        Reply::Share(s) => {
            o!(
                err,
                "Share created. Check that the recipient announces this fingerprint:\n\n  {}\n",
                s.recipient_fingerprint
            );
            o!(out, "{}", s.token);
        }
        Reply::Readers { readers } => {
            if readers.is_empty() {
                o!(out, "No readers.");
            }
            for r in readers {
                o!(out, "{}  {}", &r.member_id[..16], r.fingerprint);
            }
        }
        Reply::Regrants { regrants } => {
            if regrants.is_empty() {
                o!(
                    err,
                    "Reader removed. There are no other readers left to notify."
                );
            }
            for r in regrants {
                o!(
                    err,
                    "New share for {} ({}), to hand to them:",
                    &r.member_id[..16],
                    r.fingerprint
                );
                o!(out, "{}", r.token);
            }
        }
        Reply::Net(n) => {
            o!(out, "Device:    {}", n.device);
            if n.addresses.is_empty() {
                o!(out, "Addresses: (none detected)");
            } else {
                o!(out, "Addresses: {}", n.addresses.join(", "));
            }
            if n.public_addresses.is_empty() {
                o!(out, "Public:    none (no port mapping obtained)");
            } else {
                o!(out, "Public:    {}", n.public_addresses.join(", "));
            }
            match &n.relay {
                Some(r) => o!(out, "Relay:     {r}"),
                None => o!(out, "Relay:     none (direct links only)"),
            }
            for r in &n.relays {
                let state = match (r.connected, r.denied.as_deref(), r.error.as_deref()) {
                    (true, _, _) => "connected".to_string(),
                    (false, Some(why), _) => format!("REFUSED by the relay ({why})"),
                    (false, None, Some(e)) => format!("NOT connected ({e})"),
                    (false, None, None) => "not connected yet".to_string(),
                };
                o!(out, "Relay link: {} — {state}", r.url);
            }
            match &n.rendezvous {
                Some(r) => {
                    let state = match (&r.last_error, r.last_published) {
                        (Some(e), _) => format!("last publication FAILED ({e})"),
                        (None, Some(t)) => format!("route published at {}", format_utc(t)),
                        (None, None) => "not published yet".to_string(),
                    };
                    o!(out, "Rendezvous: {} — {state}", r.url);
                }
                None => o!(
                    out,
                    "Rendezvous: none (tickets to exchange by hand, or --rendezvous)"
                ),
            }
            if let Some(d) = &n.directory {
                let published = match d.last_published {
                    Some(t) => format!("route held by {} node(s) at {}", d.copies, format_utc(t)),
                    None => "route not published yet".to_string(),
                };
                o!(
                    out,
                    "Directory: {} node(s) known{} — {published}",
                    d.nodes,
                    if d.serving { ", serving it" } else { "" }
                );
            }
            if n.peers.is_empty() {
                o!(
                    out,
                    "Peers:     none (add some with `amana net add <ticket>`)"
                );
            }
            for p in &n.peers {
                o!(
                    out,
                    "Peer:      {}  {}  {}{}",
                    &p.device[..16],
                    p.label,
                    match (p.connected, p.path.as_deref()) {
                        (false, _) => "offline".to_string(),
                        (true, Some(path)) => format!("connected ({path})"),
                        (true, None) => "connected".to_string(),
                    },
                    if p.can_host { ", hosts" } else { "" }
                );
            }
            for c in n.clients.iter().take(10) {
                let when = match c.ended {
                    None => format!("connected since {}", format_utc(c.since)),
                    Some(t) => format!("seen {}, closed {}", format_utc(c.since), format_utc(t)),
                };
                let paths = c
                    .paths
                    .iter()
                    .map(|p| {
                        format!(
                            "{} {} {} ms{}",
                            p.kind,
                            p.addr,
                            p.rtt_ms,
                            if p.selected { " *" } else { "" }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                o!(
                    out,
                    "Client:    {}  {}, {} request(s){}{}",
                    &c.device[..16],
                    when,
                    c.requests,
                    if c.authorized {
                        ""
                    } else {
                        ", REFUSED (key not authorized)"
                    },
                    if paths.is_empty() {
                        String::new()
                    } else {
                        format!(" — {paths}")
                    }
                );
            }
            o!(
                out,
                "\nTicket to hand out so others can connect to this node:"
            );
            o!(out, "{}", n.ticket);
        }
        Reply::Peer(p) => o!(
            out,
            "Peer added: {} ({}){}",
            p.label,
            &p.device[..16],
            if p.can_host {
                ", it can host your backups"
            } else {
                ""
            }
        ),
        Reply::Sync(r) => {
            o!(
                out,
                "{} peer(s) reached, {} roster(s) updated, {} version(s) fetched.",
                r.peers_reached,
                r.rosters_applied,
                r.heads_fetched
            );
            for u in &r.unreachable {
                o!(out, "  unreachable: {u}");
            }
            for h in &r.replications {
                match (&h.error, h.skipped) {
                    (Some(e), _) => {
                        o!(out, "  host {}, space {}: FAILED ({e})", h.host, h.space)
                    }
                    (None, true) => o!(out, "  host {}, space {}: up to date", h.host, h.space),
                    (None, false) => o!(
                        out,
                        "  host {}, space {}: {} object(s), {}, {} version(s)",
                        h.host,
                        h.space,
                        h.chunks_sent,
                        human_size(h.bytes_sent),
                        h.heads_sent
                    ),
                }
            }
        }
        Reply::Pulled(r) => o!(
            out,
            "{} object(s) downloaded, {} already present, {} version(s) fetched.",
            r.chunks_fetched,
            r.already_local,
            r.heads_fetched
        ),
        Reply::Pack(p) => {
            if !p.stats_only {
                o!(out,
                    "{} chunk(s) grouped into {} pack(s) ({}), {} pack(s) compacted ({} returned to disk){}",
                    p.done.chunks_packed,
                    p.done.packs_written,
                    human_size(p.done.bytes_packed),
                    p.done.packs_compacted,
                    human_size(p.done.reclaimed_bytes),
                    if p.done.skipped_corrupt > 0 {
                        format!(", {} corrupt chunk(s) left to the integrity check", p.done.skipped_corrupt)
                    } else {
                        String::new()
                    }
                        + &if p.done.skipped_unreadable > 0 {
                            format!(", {} pack(s) left alone: a chunk could not be read", p.done.skipped_unreadable)
                        } else {
                            String::new()
                        }
                );
            }
            for (label, s) in [("Local storage", &p.local), ("Hosted storage", &p.hosted)] {
                o!(
                    out,
                    "{label}: {} loose chunk(s) ({}), {} in {} pack(s) ({}), {} dead to compact",
                    s.loose_chunks,
                    human_size(s.loose_bytes),
                    s.packed_chunks,
                    s.pack_files,
                    human_size(s.packed_bytes),
                    human_size(s.dead_bytes)
                );
            }
        }
        Reply::Retention(r) => {
            let p = &r.policy;
            o!(
                out,
                "Versions kept:     {}",
                match (p.keep_versions, p.keep_days) {
                    (None, None) => "all (no retention)".to_string(),
                    (Some(v), None) => format!("the last {v}"),
                    (None, Some(d)) => format!("those newer than {d} days"),
                    (Some(v), Some(d)) => format!("the last {v}, or those newer than {d} days"),
                }
            );
            o!(
                out,
                "Read cache:        {}",
                p.cache_max_bytes
                    .map(human_size)
                    .unwrap_or_else(|| "no cap".into())
            );
            for s in &r.spaces {
                o!(
                    out,
                    "  {:<24} {} version(s), data kept for {}",
                    s.space,
                    s.versions,
                    s.retained
                );
            }
            if p.is_active() {
                o!(
                    out,
                    "Old data is released by `amana gc` and after each integrity check."
                );
            }
        }
        Reply::Jobs(view) => {
            use amana_node::jobs::JobState;
            if view.paused_all {
                o!(out, "All background work is paused.");
            } else if !view.paused.is_empty() {
                o!(out, "Paused: {}.", view.paused.join(", "));
            }
            if view.jobs.is_empty() {
                o!(out, "No background work has run since the daemon started.");
            }
            for j in &view.jobs {
                let state = match j.state {
                    JobState::Running => format!("running {}/{}", j.done, j.total),
                    JobState::Paused => format!("paused {}/{}", j.done, j.total),
                    JobState::Idle if j.total > 0 => format!("up to date (last pass: {})", j.done),
                    JobState::Idle => "up to date".to_string(),
                    JobState::Failed => {
                        format!("failed: {}", j.error.as_deref().unwrap_or("unknown error"))
                    }
                };
                let failed = if j.failed > 0 {
                    // The reasons, when the job says them (what a failed state prints already).
                    match j.error.as_deref().filter(|_| j.state != JobState::Failed) {
                        Some(why) => format!(", {} left for later: {why}", j.failed),
                        None => format!(", {} left for later", j.failed),
                    }
                } else {
                    String::new()
                };
                let when = if j.finished > 0 {
                    format!(", {}", format_utc(j.finished))
                } else {
                    String::new()
                };
                o!(
                    out,
                    "{:<11} {:<14} [{}] {state}{failed}{when}",
                    j.kind,
                    j.space,
                    j.account
                );
            }
        }
        Reply::Memory { report } => {
            match report.resident {
                Some(bytes) => o!(out, "Process (anonymous memory): {}", human_size(bytes)),
                None => o!(out, "Process memory: not available on this system."),
            }
            let mut total = 0;
            for item in &report.items {
                // The objective, what is held and what is reserved are not caches: they are not
                // part of what the caches account for.
                if !["memory objective", "held now", "reserved by"]
                    .iter()
                    .any(|p| item.what.starts_with(p))
                {
                    total += item.bytes;
                }
                o!(
                    out,
                    "{:<44} {:>10} entries  {:>10}",
                    item.what,
                    item.count,
                    human_size(item.bytes)
                );
            }
            o!(out, "Accounted for by the caches: {}", human_size(total));
        }
        Reply::IndexStatus { stats } => {
            if stats.is_empty() {
                o!(out, "No space has an index to show.");
            }
            for s in stats {
                if !s.enabled {
                    o!(out, "{:<8} {:<14} [{}] off", s.kind, s.space, s.account);
                    continue;
                }
                o!(
                    out,
                    "{:<8} {:<14} [{}] {}/{} pictures done, {} with something to say",
                    s.kind,
                    s.space,
                    s.account,
                    s.done,
                    s.pictures,
                    s.with_data
                );
            }
        }
        Reply::Maintenance(m) => {
            use amana_node::schedule::describe_rate;
            let s = &m.scrub;
            o!(
                out,
                "Integrity check: {}",
                if s.in_progress { "in progress" } else { "idle" }
            );
            match s.last_completed {
                Some(t) => o!(out, "Last full pass: {}", format_utc(t)),
                None => o!(out, "Last full pass: never"),
            }
            o!(out,
                "Current/last pass: {} chunk(s) re-read ({}), {} corrupt, {} recovered from a peer, {} missing locally, {} hosted chunk(s) dropped",
                s.checked, human_size(s.bytes), s.corrupt, s.repaired, s.missing_reachable, s.hosted_dropped
            );
            o!(
                out,
                "Disk budget: {} ({} read since startup)",
                describe_rate(&m.disk_rate),
                human_size(m.disk_bytes)
            );
            if let Some(e) = &s.presence_error {
                o!(out, "⚠ Walking your spaces: {e}");
            }
            if !s.unrepaired.is_empty() {
                o!(
                    out,
                    "⚠ {} lost chunk(s) that nobody could restore (no healthy copy reachable):",
                    s.unrepaired.len()
                );
                for id in s.unrepaired.iter().take(10) {
                    o!(out, "    {}", &id[..16]);
                }
            }
            if let Some(g) = &m.last_gc {
                o!(
                    out,
                    "Last garbage collection: {} orphan(s), {}{}",
                    g.local_orphans,
                    human_size(g.local_bytes),
                    if g.dry_run { " (dry run)" } else { "" }
                );
            }
        }
        Reply::SpaceDeleted(d) => {
            o!(
                out,
                "Space {} deleted: {} chunk(s) removed here.",
                d.space,
                d.local_chunks
            );
            for h in &d.hosts {
                match &h.error {
                    Some(e) => o!(
                        out,
                        "  host {}: could not be fully cleaned ({e}); `amana gc --hosted` will finish later",
                        h.host
                    ),
                    None => o!(out, "  host {}: {} chunk(s) removed", h.host, h.dropped),
                }
            }
        }
        Reply::Gc(g) => {
            o!(
                out,
                "{} chunk(s) referenced by your spaces; {} local orphan(s), {}{}",
                g.referenced,
                g.local_orphans,
                human_size(g.local_bytes),
                if g.dry_run {
                    " — dry run, nothing was deleted"
                } else {
                    " deleted"
                }
            );
            if g.cache_evicted > 0 || g.cache_bytes > 0 {
                o!(
                    out,
                    "Read cache: {} before, {} chunk(s) evicted ({}){}",
                    human_size(g.cache_bytes),
                    g.cache_evicted,
                    human_size(g.cache_evicted_bytes),
                    if g.dry_run { " — dry run" } else { "" }
                );
            }
            if g.skipped_recent > 0 {
                o!(
                    out,
                    "{} orphan(s) too recent, kept (grace period)",
                    g.skipped_recent
                );
            }
            for h in &g.hosts {
                match &h.error {
                    Some(e) => o!(out, "Host {}: FAILED ({e})", h.host),
                    None => o!(
                        out,
                        "Host {}: {} chunk(s) listed, {} orphan(s), {} dropped",
                        h.host,
                        h.listed,
                        h.orphans,
                        h.dropped
                    ),
                }
            }
        }
        Reply::Audit(a) => {
            if a.hosts.is_empty() {
                o!(
                    out,
                    "No host to audit: add peers (amana net add) and create a space."
                );
            }
            for h in &a.hosts {
                let verdict = match (&h.error, h.healthy()) {
                    (Some(e), _) => format!("UNREACHABLE OR FAILED ({e})"),
                    (None, true) if h.repaired > 0 => {
                        format!("repaired ({} chunk(s) resent)", h.repaired)
                    }
                    (None, true) => "healthy".to_string(),
                    (None, false) => "FAILING".to_string(),
                };
                o!(out,
                    "Host {}  space {}: {} challenge(s), {} ok, {} missing, {} wrong, {} unverifiable — {}",
                    h.host, h.space, h.challenged, h.ok, h.missing, h.corrupt, h.unverifiable, verdict
                );
            }
            for s in &a.spaces {
                o!(
                    out,
                    "Space {}: {} healthy copy/copies out of {} wanted{}",
                    s.space,
                    s.copies,
                    s.wanted,
                    if s.copies < s.wanted {
                        "  ⚠ under-replicated"
                    } else {
                        ""
                    }
                );
            }
            for d in &a.demoted {
                o!(out, "Host {d} demoted: repeated failures");
            }
        }
        Reply::Limits(info) => {
            use amana_node::schedule::{describe_limits, describe_rate};
            o!(
                out,
                "In effect:    {}{}",
                describe_limits(&info.effective),
                info.active_rule
                    .as_ref()
                    .map(|r| format!("  (window \"{r}\")"))
                    .unwrap_or_default()
            );
            o!(
                out,
                "Disk:         {} (background tasks)",
                describe_rate(&info.disk)
            );
            match &info.policy.default {
                Some(d) => o!(out, "Default:      {}", describe_limits(d)),
                None => o!(out, "Default:      unlimited"),
            }
            if info.policy.rules.is_empty() {
                o!(out, "Windows:      none (amana limits add …)");
            }
            for (i, r) in info.policy.rules.iter().enumerate() {
                o!(out, "Window {}:    {}  {}", i + 1, r.name, r.describe());
            }
            o!(
                out,
                "Transferred:  {} sent, {} received since startup",
                human_size(info.sent_bytes),
                human_size(info.received_bytes)
            );
        }
        Reply::Hosting(h) => {
            o!(out, "Quota per member: {}", human_size(h.quota));
            if h.owners.is_empty() {
                o!(out, "You are not hosting anything for others yet.");
            }
            for o in &h.owners {
                o!(out, "  member {}  {}", &o.member[..16], human_size(o.used));
            }
        }
        Reply::Usage(u) => {
            match &u.disk {
                Some(d) => o!(
                    out,
                    "Disk:         {} free of {}",
                    human_size(d.free),
                    human_size(d.total)
                ),
                None => o!(out, "Disk:         unknown"),
            }
            o!(
                out,
                "Stored:       {}{} in {} chunk(s), {} space(s)",
                human_size(u.storage.used),
                quota_note(u.storage.used, u.storage.quota),
                u.storage.chunks,
                u.spaces
            );
            if u.storage.dead_bytes > 0 {
                o!(
                    out,
                    "              {} reclaimable by `amana pack`",
                    human_size(u.storage.dead_bytes)
                );
            }
            if u.storage.refused > 0 {
                o!(
                    out,
                    "              {} write(s) refused: quota reached",
                    u.storage.refused
                );
            }
            let h = &u.hosting;
            o!(
                out,
                "Hosted:       {} for others{}",
                human_size(h.used),
                h.total_cap
                    .map(|cap| quota_note(h.used, Some(cap)))
                    .unwrap_or_default()
            );
            if h.pool_cap.is_some() || h.pool_used != h.used {
                o!(
                    out,
                    "Pool:         {} hosted by all accounts{}",
                    human_size(h.pool_used),
                    quota_note(h.pool_used, h.pool_cap)
                );
            }
            if let Some(reserve) = h.min_free {
                o!(
                    out,
                    "Free space:   at least {} is left free",
                    human_size(reserve)
                );
            }
            if h.refused > 0 {
                o!(
                    out,
                    "              {} upload(s) refused: limit reached",
                    h.refused
                );
            }
            if h.owners.is_empty() {
                o!(out, "              nobody is hosted here yet");
            }
            for owner in &h.owners {
                o!(
                    out,
                    "  member {}  {}{}",
                    &owner.member[..16],
                    human_size(owner.used),
                    quota_note(owner.used, Some(owner.quota))
                );
            }
            o!(
                out,
                "Transferred:  {} sent, {} received since startup",
                human_size(u.sent_bytes),
                human_size(u.received_bytes)
            );
        }
        Reply::Quota(q) => {
            let limit =
                |v: Option<u64>, none: &str| v.map(human_size).unwrap_or_else(|| none.to_string());
            o!(out, "Own storage:        {}", limit(q.storage, "no limit"));
            o!(
                out,
                "Per member hosted:  {}",
                match (q.hosting_member, q.hosting_member_effective) {
                    (Some(set), _) => human_size(set),
                    (None, Some(default)) => format!("{} (default)", human_size(default)),
                    (None, None) => "default".to_string(),
                }
            );
            o!(
                out,
                "Hosting, all:       {}",
                limit(q.hosting_total, "no limit")
            );
            o!(
                out,
                "Pool, all accounts: {}",
                limit(q.pool_total, "no limit")
            );
            o!(
                out,
                "Free space kept:    {}",
                limit(q.min_free, "no reserve")
            );
            for (member, bytes) in &q.hosting_members {
                o!(out, "  member {}  {}", &member[..16], human_size(*bytes));
            }
        }
        Reply::Shared(r) => {
            if !r.shared.is_empty() {
                o!(out, "Shared with: {}", r.shared.join(", "));
            }
            if !r.skipped.is_empty() {
                o!(
                    out,
                    "Left out (locked: they must unlock first, then share again): {}",
                    r.skipped.join(", ")
                );
            }
            for grant in &r.manual {
                o!(
                    out,
                    "Hand this grant to {} yourself (not an account of this daemon):",
                    &grant.member_id[..16]
                );
                o!(out, "  {}", grant.token);
            }
            if r.shared.is_empty() && r.skipped.is_empty() && r.manual.is_empty() {
                o!(out, "Nothing to deliver.");
            }
        }
        Reply::AccountReaders { readers } => {
            if readers.is_empty() {
                o!(out, "Nobody else can read this space.");
            }
            for r in readers {
                o!(
                    out,
                    "  {}  {}  {}",
                    &r.member_id[..16],
                    r.fingerprint,
                    r.account
                        .as_deref()
                        .map(|a| format!("account {a}"))
                        .unwrap_or_else(|| "not an account of this daemon".into())
                );
            }
        }
        Reply::Enrollment(e) => {
            o!(
                out,
                "Account \"{}\" reserved (it will join the community \"{}\").",
                e.name,
                e.community
            );
            o!(
                out,
                "Give this token to the person through a trusted channel. It works once, until {}:",
                crate::format_utc(e.expires)
            );
            o!(out, "");
            o!(out, "  {}", e.token);
            o!(out, "");
            o!(out, "They enroll with:  amana remote enroll <token>");
            o!(
                out,
                "They choose their passphrase and are the only ones shown their recovery phrase."
            );
        }
        Reply::Pairing(p) => {
            o!(
                out,
                "Pairing code for \"{}\". Paste it in the app on the device to connect; it works \
                 once, until {}:",
                p.account,
                crate::format_utc(p.expires)
            );
            o!(out, "");
            o!(out, "  {}", p.token);
            o!(out, "");
            o!(
                out,
                "Anyone holding it before then can connect a device: hand it over through a \
                 trusted channel."
            );
        }
        Reply::Accounts(info) => {
            match &info.community {
                Some(c) => o!(out, "Accounts of the community \"{c}\":"),
                None => o!(out, "Accounts:"),
            }
            o!(
                out,
                "  {:<14} {:<8} {:<26} {:<26} {}",
                "NAME",
                "STATE",
                "STORED",
                "HOSTED FOR OTHERS",
                "CLIENTS"
            );
            for a in &info.accounts {
                let stored = format!(
                    "{}{}",
                    human_size(a.stored),
                    quota_note(a.stored, a.storage_quota)
                );
                let hosted = format!(
                    "{}{}",
                    human_size(a.hosted),
                    quota_note(a.hosted, a.hosting_cap)
                );
                o!(
                    out,
                    "  {:<14} {:<8} {:<26} {:<26} {}",
                    a.name,
                    a.state,
                    stored,
                    hosted,
                    a.clients
                );
                if !a.managed.is_empty() {
                    o!(
                        out,
                        "  {:<14} under administrator management: {}",
                        "",
                        a.managed.join(", ")
                    );
                }
                if a.refused > 0 {
                    o!(
                        out,
                        "  {:<14} {} request(s) refused: limit reached",
                        "",
                        a.refused
                    );
                }
            }
            let p = &info.pool;
            o!(
                out,
                "Pool: {} hosted by all accounts{}",
                human_size(p.used),
                quota_note(p.used, p.cap)
            );
            if let Some(reserve) = p.min_free {
                o!(out, "      at least {} is kept free", human_size(reserve));
            }
            if let Some(d) = &p.disk {
                o!(
                    out,
                    "Disk: {} free of {}",
                    human_size(d.free),
                    human_size(d.total)
                );
            }
            if info.history.len() > 1 {
                o!(out, "Trend (one sample a day):");
                for h in info.history.iter().rev().take(7) {
                    let stored: u64 = h.accounts.iter().map(|a| a.stored).sum();
                    o!(
                        out,
                        "  {}  stored {}, hosted {}, disk free {}",
                        crate::format_utc(h.at).split(' ').next().unwrap_or(""),
                        human_size(stored),
                        human_size(h.pool_used),
                        h.disk_free.map(human_size).unwrap_or_else(|| "?".into())
                    );
                }
            }
            if !info.events.is_empty() {
                o!(out, "Recent events:");
                for e in info.events.iter().rev().take(10) {
                    o!(
                        out,
                        "  {}  {:<12} {}",
                        crate::format_utc(e.at),
                        e.account,
                        e.text
                    );
                }
            }
        }
        Reply::Done => o!(out, "Done."),
        Reply::Stopping => o!(out, "Daemon stop requested."),
    }
    Rendered { out, err }
}

/// ` (12.0 GiB of 50.0 GiB, 24%)`-style note, empty without a limit.
fn quota_note(used: u64, limit: Option<u64>) -> String {
    match limit {
        Some(limit) if limit > 0 => format!(
            " (limit {}, {}%)",
            human_size(limit),
            (used as u128 * 100 / limit as u128).min(999)
        ),
        _ => String::new(),
    }
}

//! Rendu lisible des réponses du daemon (le mode `--json` n'en a pas besoin).
//!
//! Séparé du binaire pour être testé sans daemon: chaque réponse a sa mise en forme, et un test
//! en fige les phrases importantes.

use std::fmt::Write as _;

use amana_node::control::Reply;

use crate::{format_utc, human_size};

/// Ce que la commande écrit: la sortie normale, et les messages d'accompagnement (stderr).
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

/// Met en forme une réponse pour un humain.
pub fn render_reply(reply: &Reply) -> Rendered {
    let mut out = String::new();
    let mut err = String::new();
    match reply {
        Reply::Status(s) => {
            o!(out, "Membre:        {}", s.member_id);
            o!(out, "Empreinte:     {}", s.fingerprint);
            o!(out, "Espaces:       {}", s.spaces);
            o!(out, "Communautés:   {}", s.communities);
        }
        Reply::Space(s) => o!(out, "Espace « {} » créé ({}).", s.name, &s.id[..8]),
        Reply::Spaces { spaces } => {
            if spaces.is_empty() {
                o!(
                    out,
                    "Aucun espace. Créez-en un avec: amana space create <nom>"
                );
            }
            for s in spaces {
                o!(
                    out,
                    "{:<24} {}  époque {}  {}",
                    s.name,
                    &s.id[..8],
                    s.epoch,
                    if s.owned {
                        "propriétaire"
                    } else {
                        "lecture seule"
                    }
                );
            }
        }
        Reply::File(f) => o!(
            out,
            "{}, {} bloc(s), empreinte {}",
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
                    "#{:<4} {}  {}  par {}",
                    v.seq,
                    format_utc(v.timestamp),
                    &v.version[..12],
                    v.author
                );
            }
        }
        Reply::Community(c) => o!(out, "Communauté « {} » créée ({}).", c.name, &c.id[..8]),
        Reply::Communities { communities } => {
            if communities.is_empty() {
                o!(
                    out,
                    "Aucune communauté. Créez-en une avec: amana community create <nom>"
                );
            }
            for c in communities {
                o!(
                    out,
                    "{:<24} {}  {} membre(s)  vous êtes {}",
                    c.name,
                    &c.id[..8],
                    c.members,
                    c.my_role
                );
            }
        }
        Reply::Identity(i) => {
            o!(out, "Membre:     {}", i.member_id);
            o!(out, "Empreinte:  {}", i.fingerprint);
            o!(
                out,
                "\nJeton à donner pour recevoir un partage (comparez l'empreinte à voix haute):"
            );
            o!(out, "{}", i.member_token);
        }
        // Les jetons sortent seuls sur la sortie standard (`amana … > fichier` ou `$(…)`);
        // les consignes vont sur la sortie d'erreur.
        Reply::Token(t) => {
            o!(err, "{}", t.note);
            o!(out, "{}", t.token);
        }
        Reply::JoinStarted(j) => {
            o!(err,
                "Invitation enregistrée pour « {} ». Envoyez la demande ci-dessous à l'administrateur\n\
                 et annoncez-lui, par un autre canal, votre empreinte:\n\n  {}\n",
                j.community, j.fingerprint
            );
            o!(out, "{}", j.token);
        }
        Reply::JoinInfo(i) => {
            o!(out, "Empreinte du demandeur: {}", i.fingerprint);
            if let Some(c) = &i.community {
                o!(out, "Communauté visée: {c}");
            }
        }
        Reply::Members { members } => {
            for m in members {
                o!(
                    out,
                    "{}  {:<7} {}",
                    &m.member_id[..16],
                    m.role,
                    if m.is_me { "(vous)" } else { "" }
                );
            }
        }
        Reply::Imported(r) => o!(
            out,
            "{} mise(s) à jour appliquée(s), {} refusée(s).",
            r.applied,
            r.rejected
        ),
        Reply::Share(s) => {
            o!(
                err,
                "Partage créé. Vérifiez que le destinataire annonce bien l'empreinte:\n\n  {}\n",
                s.recipient_fingerprint
            );
            o!(out, "{}", s.token);
        }
        Reply::Readers { readers } => {
            if readers.is_empty() {
                o!(out, "Aucun lecteur.");
            }
            for r in readers {
                o!(out, "{}  {}", &r.member_id[..16], r.fingerprint);
            }
        }
        Reply::Regrants { regrants } => {
            if regrants.is_empty() {
                o!(
                    err,
                    "Lecteur retiré. Il ne reste aucun autre lecteur à prévenir."
                );
            }
            for r in regrants {
                o!(
                    err,
                    "Nouveau partage pour {} ({}), à lui remettre:",
                    &r.member_id[..16],
                    r.fingerprint
                );
                o!(out, "{}", r.token);
            }
        }
        Reply::Net(n) => {
            o!(out, "Appareil:  {}", n.device);
            if n.addresses.is_empty() {
                o!(out, "Adresses:  (aucune détectée)");
            } else {
                o!(out, "Adresses:  {}", n.addresses.join(", "));
            }
            if n.public_addresses.is_empty() {
                o!(
                    out,
                    "Publique:  aucune (pas de redirection de port obtenue)"
                );
            } else {
                o!(out, "Publique:  {}", n.public_addresses.join(", "));
            }
            match &n.relay {
                Some(r) => o!(out, "Relais:    {r}"),
                None => o!(out, "Relais:    aucun (liaisons directes seulement)"),
            }
            match &n.rendezvous {
                Some(r) => {
                    let state = match (&r.last_error, r.last_published) {
                        (Some(e), _) => format!("ÉCHEC de la dernière publication ({e})"),
                        (None, Some(t)) => format!("route publiée le {}", format_utc(t)),
                        (None, None) => "pas encore publiée".to_string(),
                    };
                    o!(out, "Rendez-vous: {} — {state}", r.url);
                }
                None => o!(
                    out,
                    "Rendez-vous: aucun (billets à échanger à la main, ou --rendezvous)"
                ),
            }
            if n.peers.is_empty() {
                o!(
                    out,
                    "Pairs:     aucun (ajoutez-en avec `amana net add <billet>`)"
                );
            }
            for p in &n.peers {
                o!(
                    out,
                    "Pair:      {}  {}  {}{}",
                    &p.device[..16],
                    p.label,
                    match (p.connected, p.path.as_deref()) {
                        (false, _) => "hors ligne".to_string(),
                        (true, Some(path)) => format!("connecté ({path})"),
                        (true, None) => "connecté".to_string(),
                    },
                    if p.can_host { ", héberge" } else { "" }
                );
            }
            o!(out, "\nBillet à donner pour qu'on se connecte à ce nœud:");
            o!(out, "{}", n.ticket);
        }
        Reply::Peer(p) => o!(
            out,
            "Pair ajouté: {} ({}){}",
            p.label,
            &p.device[..16],
            if p.can_host {
                ", il peut héberger vos sauvegardes"
            } else {
                ""
            }
        ),
        Reply::Sync(r) => {
            o!(
                out,
                "{} pair(s) joint(s), {} annuaire(s) mis à jour, {} version(s) récupérée(s).",
                r.peers_reached,
                r.rosters_applied,
                r.heads_fetched
            );
            for u in &r.unreachable {
                o!(out, "  injoignable: {u}");
            }
            for h in &r.replications {
                match (&h.error, h.skipped) {
                    (Some(e), _) => {
                        o!(
                            out,
                            "  hébergeur {}, espace {}: ÉCHEC ({e})",
                            h.host,
                            h.space
                        )
                    }
                    (None, true) => o!(out, "  hébergeur {}, espace {}: à jour", h.host, h.space),
                    (None, false) => o!(
                        out,
                        "  hébergeur {}, espace {}: {} objet(s), {}, {} version(s)",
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
            "{} objet(s) téléchargé(s), {} déjà présent(s), {} version(s) récupérée(s).",
            r.chunks_fetched,
            r.already_local,
            r.heads_fetched
        ),
        Reply::Pack(p) => {
            if !p.stats_only {
                o!(out,
                    "{} chunk(s) regroupé(s) dans {} pack(s) ({}), {} pack(s) compacté(s) ({} rendus au disque){}",
                    p.done.chunks_packed,
                    p.done.packs_written,
                    human_size(p.done.bytes_packed),
                    p.done.packs_compacted,
                    human_size(p.done.reclaimed_bytes),
                    if p.done.skipped_corrupt > 0 {
                        format!(", {} chunk(s) altéré(s) laissé(s) à la vérification", p.done.skipped_corrupt)
                    } else {
                        String::new()
                    }
                );
            }
            for (label, s) in [
                ("Stockage local", &p.local),
                ("Stockage hébergé", &p.hosted),
            ] {
                o!(out,
                    "{label}: {} chunk(s) isolé(s) ({}), {} en {} pack(s) ({}), {} morts à compacter",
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
                "Versions gardées:  {}",
                match (p.keep_versions, p.keep_days) {
                    (None, None) => "toutes (aucune rétention)".to_string(),
                    (Some(v), None) => format!("les {v} dernières"),
                    (None, Some(d)) => format!("celles de moins de {d} jours"),
                    (Some(v), Some(d)) =>
                        format!("les {v} dernières, ou celles de moins de {d} jours"),
                }
            );
            o!(
                out,
                "Cache de lecture:  {}",
                p.cache_max_bytes
                    .map(human_size)
                    .unwrap_or_else(|| "sans plafond".into())
            );
            for s in &r.spaces {
                o!(
                    out,
                    "  {:<24} {} version(s), données gardées pour {}",
                    s.space,
                    s.versions,
                    s.retained
                );
            }
            if p.is_active() {
                o!(out, "Les anciennes données sont libérées par `amana gc` et après chaque vérification.");
            }
        }
        Reply::Maintenance(m) => {
            use amana_node::schedule::describe_rate;
            let s = &m.scrub;
            o!(
                out,
                "Vérification: {}",
                if s.in_progress {
                    "en cours"
                } else {
                    "au repos"
                }
            );
            match s.last_completed {
                Some(t) => o!(out, "Dernière passe complète: {}", format_utc(t)),
                None => o!(out, "Dernière passe complète: jamais"),
            }
            o!(out,
                "Passe courante/dernière: {} chunk(s) relus ({}), {} altéré(s), {} récupéré(s) chez un pair, {} absent(s) en local, {} chunk(s) hébergé(s) supprimé(s)",
                s.checked, human_size(s.bytes), s.corrupt, s.repaired, s.missing_reachable, s.hosted_dropped
            );
            o!(
                out,
                "Budget disque: {} ({} lus depuis le démarrage)",
                describe_rate(&m.disk_rate),
                human_size(m.disk_bytes)
            );
            if let Some(e) = &s.presence_error {
                o!(out, "⚠ Parcours de vos espaces: {e}");
            }
            if !s.unrepaired.is_empty() {
                o!(out,
                    "⚠ {} chunk(s) perdu(s) que personne n'a pu rendre (aucune copie saine joignable):",
                    s.unrepaired.len()
                );
                for id in s.unrepaired.iter().take(10) {
                    o!(out, "    {}", &id[..16]);
                }
            }
            if let Some(g) = &m.last_gc {
                o!(
                    out,
                    "Dernier nettoyage: {} orphelin(s), {}{}",
                    g.local_orphans,
                    human_size(g.local_bytes),
                    if g.dry_run { " (simulation)" } else { "" }
                );
            }
        }
        Reply::Gc(g) => {
            o!(
                out,
                "{} chunk(s) référencé(s) par vos espaces; {} orphelin(s) local/locaux, {}{}",
                g.referenced,
                g.local_orphans,
                human_size(g.local_bytes),
                if g.dry_run {
                    " — simulation, rien n'a été supprimé"
                } else {
                    " supprimé(s)"
                }
            );
            if g.cache_evicted > 0 || g.cache_bytes > 0 {
                o!(
                    out,
                    "Cache de lecture: {} avant, {} chunk(s) évincé(s) ({}){}",
                    human_size(g.cache_bytes),
                    g.cache_evicted,
                    human_size(g.cache_evicted_bytes),
                    if g.dry_run { " — simulation" } else { "" }
                );
            }
            if g.skipped_recent > 0 {
                o!(
                    out,
                    "{} orphelin(s) trop récent(s) conservé(s) (délai de grâce)",
                    g.skipped_recent
                );
            }
            for h in &g.hosts {
                match &h.error {
                    Some(e) => o!(out, "Hébergeur {}: ÉCHEC ({e})", h.host),
                    None => o!(
                        out,
                        "Hébergeur {}: {} chunk(s) listé(s), {} orphelin(s), {} supprimé(s)",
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
                o!(out,
                    "Aucun hébergeur à auditer: ajoutez des pairs (amana net add) et créez un espace."
                );
            }
            for h in &a.hosts {
                let verdict = match (&h.error, h.healthy()) {
                    (Some(e), _) => format!("INJOIGNABLE OU ÉCHEC ({e})"),
                    (None, true) if h.repaired > 0 => {
                        format!("réparé ({} chunk(s) renvoyé(s))", h.repaired)
                    }
                    (None, true) => "sain".to_string(),
                    (None, false) => "DÉFAILLANT".to_string(),
                };
                o!(out,
                    "Hébergeur {}  espace {}: {} défi(s), {} ok, {} absent(s), {} faux, {} non vérifiable(s) — {}",
                    h.host, h.space, h.challenged, h.ok, h.missing, h.corrupt, h.unverifiable, verdict
                );
            }
            for s in &a.spaces {
                o!(
                    out,
                    "Espace {}: {} copie(s) saine(s) sur {} voulue(s){}",
                    s.space,
                    s.copies,
                    s.wanted,
                    if s.copies < s.wanted {
                        "  ⚠ sous-répliqué"
                    } else {
                        ""
                    }
                );
            }
            for d in &a.demoted {
                o!(out, "Hébergeur {d} rétrogradé: défaillances répétées");
            }
        }
        Reply::Limits(info) => {
            use amana_node::schedule::{describe_limits, describe_rate};
            o!(
                out,
                "En vigueur:  {}{}",
                describe_limits(&info.effective),
                info.active_rule
                    .as_ref()
                    .map(|r| format!("  (plage « {r} »)"))
                    .unwrap_or_default()
            );
            o!(
                out,
                "Disque:      {} (tâches de fond)",
                describe_rate(&info.disk)
            );
            match &info.policy.default {
                Some(d) => o!(out, "Par défaut:  {}", describe_limits(d)),
                None => o!(out, "Par défaut:  illimité"),
            }
            if info.policy.rules.is_empty() {
                o!(out, "Plages:      aucune (amana limits add …)");
            }
            for (i, r) in info.policy.rules.iter().enumerate() {
                o!(out, "Plage {}:     {}  {}", i + 1, r.name, r.describe());
            }
            o!(
                out,
                "Transféré:   {} envoyés, {} reçus depuis le démarrage",
                human_size(info.sent_bytes),
                human_size(info.received_bytes)
            );
        }
        Reply::Hosting(h) => {
            o!(out, "Quota par membre: {}", human_size(h.quota));
            if h.owners.is_empty() {
                o!(out, "Vous n'hébergez encore rien pour les autres.");
            }
            for o in &h.owners {
                o!(out, "  membre {}  {}", &o.member[..16], human_size(o.used));
            }
        }
        Reply::Done => o!(out, "Fait."),
        Reply::Stopping => o!(out, "Arrêt du daemon demandé."),
    }
    Rendered { out, err }
}

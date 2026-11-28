//! `amana`: la ligne de commande du nœud.
//!
//! Codes de sortie: 0 succès, 1 erreur (message sur la sortie d'erreur), 2 usage incorrect,
//! 3 daemon injoignable.

use std::{
    io::{self, IsTerminal, Read},
    path::{Path, PathBuf},
    process::ExitCode,
};

use amana_app::{
    default_data_dir, read_passphrase, read_secret_file, socket_path, PassphraseSource,
};
use amana_node::{
    control::{self, Reply, Request, Response},
    KdfParams, Node,
};
use clap::{Args, Parser, Subcommand};
use serde_json::json;

#[derive(Parser)]
#[command(name = "amana", version, about = "Ligne de commande du nœud Amana")]
struct Cli {
    /// Répertoire de données (défaut: $AMANA_DATA_DIR ou ~/.amana).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    /// Socket du daemon (défaut: <données>/run/amanad.sock).
    #[arg(long, global = true)]
    socket: Option<PathBuf>,

    /// Sortie JSON, pour les scripts.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct PassphraseArgs {
    /// Lit la phrase secrète dans ce fichier (première ligne).
    #[arg(long)]
    passphrase_file: Option<PathBuf>,
    /// Lit la phrase secrète sur l'entrée standard.
    #[arg(long)]
    passphrase_stdin: bool,
    /// Paramètres de dérivation très faibles. **Tests uniquement.**
    #[arg(long, hide = true)]
    insecure_fast_kdf: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Crée un nœud et affiche la phrase de récupération (une seule fois).
    Init(PassphraseArgs),
    /// Recrée un nœud depuis la phrase de récupération de 24 mots.
    Recover {
        /// Lit la phrase de récupération dans ce fichier (sinon saisie masquée).
        #[arg(long)]
        mnemonic_file: Option<PathBuf>,
        #[command(flatten)]
        passphrase: PassphraseArgs,
    },
    /// État du nœud.
    Status,
    /// Votre identité publique, et le jeton à donner pour recevoir un partage.
    Whoami,
    /// Arrête le daemon.
    Stop,
    /// Gestion des espaces.
    #[command(subcommand)]
    Space(SpaceCommand),
    /// Gestion des fichiers.
    #[command(subcommand)]
    Files(FilesCommand),
    /// Gestion des communautés.
    #[command(subcommand)]
    Community(CommunityCommand),
    /// Réseau: pairs, synchronisation.
    #[command(subcommand)]
    Net(NetCommand),
    /// Ce que ce nœud héberge pour les autres membres.
    Hosting,
    /// Limites de débit et plages horaires.
    #[command(subcommand)]
    Limits(LimitsCommand),
    /// Regroupe les petits chunks en fichiers pack (moins d'inodes, moins de place perdue) et
    /// compacte les packs trop vides. Le daemon le fait seul après chaque vérification.
    Pack {
        /// Ne fait que mesurer l'occupation (chunks isolés, chunks en packs, octets morts).
        #[arg(long)]
        stats: bool,
    },
    /// Rétention: combien de versions garder, et taille maximale du cache de lecture.
    #[command(subcommand)]
    Retention(RetentionCommand),
    /// Intégrité du stockage: état de la vérification en tâche de fond (`--now`: la lance et
    /// attend la fin; elle relit tous les chunks, au rythme du budget disque).
    Verify {
        #[arg(long)]
        now: bool,
    },
    /// Supprime les chunks orphelins (plus référencés par aucune version de vos espaces).
    Gc {
        /// Compte ce qui serait supprimé, sans rien supprimer.
        #[arg(long)]
        dry_run: bool,
        /// Demande aussi aux hébergeurs d'oublier vos chunks orphelins. Risqué si un autre de vos
        /// appareils crée des espaces que ce nœud ne connaît pas encore.
        #[arg(long)]
        hosted: bool,
        /// Ne supprime pas ce qui est arrivé depuis moins de N heures.
        #[arg(long, default_value_t = 1)]
        grace_hours: u64,
    },
    /// Vérifie que les hébergeurs de vos espaces détiennent vraiment vos données (défis de
    /// présence sur un échantillon de chunks), et renvoie ce qui manque.
    Audit {
        /// Chunks défiés par hébergeur et par espace.
        #[arg(long, default_value_t = amana_node::DEFAULT_AUDIT_SAMPLE)]
        sample: usize,
    },
}

#[derive(Subcommand)]
enum RetentionCommand {
    /// Affiche la politique et, par espace, les versions dont les données sont gardées.
    Show,
    /// Règle la politique (`all` retire une limite). Une version est gardée si elle est la
    /// dernière, parmi les N dernières, OU plus récente que D jours. L'historique (dates et
    /// signatures) est toujours conservé: seules les données des anciennes versions sont
    /// libérées par `amana gc` (ou le nettoyage automatique après chaque vérification).
    Set {
        /// Garder au moins les N dernières versions (`all`: pas de limite).
        #[arg(long)]
        versions: Option<String>,
        /// Garder les versions de moins de D jours (`all`: pas de limite).
        #[arg(long)]
        days: Option<String>,
        /// Taille maximale du cache de lecture, ex. `20G` (`all`: pas de limite).
        #[arg(long)]
        cache_max: Option<String>,
    },
    /// Garde tout, sans plafond de cache (comportement par défaut).
    Clear,
}

#[derive(Subcommand)]
enum LimitsCommand {
    /// Affiche les limites en vigueur, les plages et le volume transféré.
    Show,
    /// Fixe les limites par défaut (hors plages). Débits: `500K`, `2M`, `unlimited`, `pause`
    /// (K, M, G en puissances de 1024, par seconde).
    Set {
        /// Débit disque des tâches de fond (vérification d'intégrité, nettoyage). Défaut: 20M.
        #[arg(long)]
        disk: Option<String>,
        /// Débit d'envoi (ce que ce nœud sert et dépose chez les autres).
        #[arg(long)]
        up: Option<String>,
        /// Débit de réception.
        #[arg(long)]
        down: Option<String>,
    },
    /// Ajoute une plage horaire (heure locale du nœud). La première plage qui correspond gagne.
    Add {
        /// Nom de la plage.
        name: String,
        /// Jours où elle commence: `lun-ven`, `sam,dim`, `tous`.
        #[arg(long, default_value = "tous")]
        days: String,
        /// Début (HH:MM).
        #[arg(long)]
        from: String,
        /// Fin exclue (HH:MM, jusqu'à 24:00). Avant le début: la plage passe minuit.
        #[arg(long)]
        to: String,
        #[arg(long)]
        up: Option<String>,
        #[arg(long)]
        down: Option<String>,
        /// Suspend tous les transferts de données pendant la plage.
        #[arg(long, conflicts_with_all = ["up", "down"])]
        pause: bool,
    },
    /// Supprime une plage par son nom.
    Remove { name: String },
    /// Supprime toutes les limites et plages.
    Clear,
}

#[derive(Subcommand)]
enum NetCommand {
    /// Identité réseau de ce nœud et billet à donner pour qu'on s'y connecte.
    Info,
    /// Ajoute un pair à partir de son billet (`amana-peer:…`, ou `-` pour l'entrée standard), ou
    /// en le cherchant par son identité dans le service de rendez-vous (`--member`).
    Add {
        #[arg(required_unless_present = "member", conflicts_with = "member")]
        ticket: Option<String>,
        /// Identité du membre (clé publique hexadécimale ou jeton `amana-member:…`): son nœud est
        /// cherché dans le service de rendez-vous (le daemon doit avoir été lancé avec
        /// `--rendezvous`). Pas de billet à échanger.
        #[arg(long)]
        member: Option<String>,
        /// Se connecter à cette adresse (ip:port) plutôt qu'à celles du billet, répétable. Utile
        /// derrière une redirection de port.
        #[arg(long = "via")]
        via: Vec<std::net::SocketAddr>,
    },
    /// Retire un pair (début de son identifiant d'appareil, 8 caractères au moins).
    Remove { peer: String },
    /// Synchronise maintenant: annuaires, versions des espaces partagés, réplication.
    Sync,
}

#[derive(Subcommand)]
enum SpaceCommand {
    /// Crée un espace.
    Create { name: String },
    /// Liste les espaces.
    List,
    /// Partage un espace en lecture avec un membre (jeton `amana-member:…`).
    Share {
        space: String,
        /// Jeton d'identité du destinataire (`-` pour le lire sur l'entrée standard).
        member: String,
        /// Donne aussi accès aux versions chiffrées avec d'anciennes clés.
        #[arg(long)]
        history: bool,
    },
    /// Accepte un partage reçu (jeton `amana-grant:…`, ou `-` pour l'entrée standard).
    Accept {
        grant: String,
        /// Nom local de l'espace (défaut: déduit du partage).
        #[arg(long)]
        name: Option<String>,
    },
    /// Télécharge une copie locale complète d'un espace partagé (et la resert aux autres).
    Pull { space: String },
    /// Liste les lecteurs d'un espace.
    Readers { space: String },
    /// Retire un lecteur et change la clé de l'espace (début de son identifiant: 8 caractères
    /// au moins). Affiche les nouveaux partages à remettre aux lecteurs restants.
    Revoke { space: String, member: String },
}

#[derive(Subcommand)]
enum FilesCommand {
    /// Ajoute (ou remplace) un fichier local dans un espace.
    Add {
        space: String,
        /// Fichier local à envoyer.
        source: PathBuf,
        /// Chemin dans l'espace (défaut: nom du fichier).
        #[arg(long = "as")]
        path: Option<String>,
    },
    /// Récupère un fichier de l'espace vers un fichier local.
    Get {
        space: String,
        path: String,
        dest: PathBuf,
        /// Remplace la destination si elle existe.
        #[arg(long)]
        force: bool,
    },
    /// Liste un dossier de l'espace.
    Ls {
        space: String,
        #[arg(default_value = "")]
        path: String,
    },
    /// Supprime un fichier ou un dossier (l'historique le conserve).
    Rm { space: String, path: String },
    /// Historique des versions d'un espace.
    History { space: String },
}

#[derive(Subcommand)]
enum CommunityCommand {
    /// Fonde une communauté dont vous êtes l'administrateur.
    Create { name: String },
    /// Liste les communautés.
    List,
    /// Crée une invitation à usage unique (administrateurs).
    Invite {
        community: String,
        /// Durée de validité, en minutes.
        #[arg(long, default_value_t = 60)]
        minutes: u64,
    },
    /// Répond à une invitation reçue (jeton `amana-invite:…`, ou `-` pour l'entrée standard).
    Join { invitation: String },
    /// Admet un demandeur (jeton `amana-join:…`) après avoir vérifié son empreinte.
    Admit {
        community: String,
        request: String,
        /// Empreinte annoncée par le demandeur. Sans cette option, elle vous est demandée.
        #[arg(long)]
        fingerprint: Option<String>,
    },
    /// Finalise votre adhésion avec le certificat reçu (jeton `amana-welcome:…`).
    Accept { welcome: String },
    /// Liste les membres d'une communauté.
    Members { community: String },
    /// Retire un membre (début de son identifiant: 8 caractères au moins).
    Remove { community: String, member: String },
    /// Exporte l'annuaire pour synchroniser un autre membre.
    Export { community: String },
    /// Importe l'annuaire reçu d'un autre membre (jeton `amana-roster:…`).
    Import { community: String, roster: String },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let data_dir = cli.data_dir.clone().unwrap_or_else(default_data_dir);
    let result = match &cli.command {
        Command::Init(args) => init(&data_dir, args, cli.json),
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
        Command::Retention(command) => {
            let socket = cli.socket.clone().unwrap_or_else(|| socket_path(&data_dir));
            retention(&socket, command, cli.json)
        }
        Command::Limits(command) => {
            let socket = cli.socket.clone().unwrap_or_else(|| socket_path(&data_dir));
            limits(&socket, command, cli.json)
        }
        other => {
            let socket = cli.socket.clone().unwrap_or_else(|| socket_path(&data_dir));
            remote(&socket, other, cli.json)
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Message(message)) => {
            eprintln!("erreur: {message}");
            ExitCode::FAILURE
        }
        Err(Failure::DaemonUnreachable(socket)) => {
            eprintln!(
                "erreur: le daemon ne répond pas ({}).\n\
                 Démarrez-le avec: amanad run",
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

// ----- Commandes locales (sans daemon) ------------------------------------------------

fn kdf(args: &PassphraseArgs) -> KdfParams {
    if args.insecure_fast_kdf {
        eprintln!("attention: dérivation de clé affaiblie (--insecure-fast-kdf), tests uniquement");
        KdfParams::INSECURE_FAST
    } else {
        KdfParams::STRONG
    }
}

fn init(data_dir: &Path, args: &PassphraseArgs, as_json: bool) -> Result<(), Failure> {
    let source = PassphraseSource::from_flags(args.passphrase_file.clone(), args.passphrase_stdin);
    let passphrase = read_passphrase(&source, "Choisissez une phrase secrète: ", true)?;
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
        println!("Nœud créé dans {}", data_dir.display());
        println!("Identité: {}", status.fingerprint);
        println!();
        println!("PHRASE DE RÉCUPÉRATION (24 mots). Notez-la sur papier et gardez-la hors ligne.");
        println!("Elle ne sera plus jamais affichée. Qui la détient peut prendre votre identité.");
        println!();
        println!("  {mnemonic}");
        println!();
        println!("Démarrez ensuite le daemon avec: amanad run");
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
        None => rpassword::prompt_password("Phrase de récupération (24 mots): ")
            .map_err(|e| format!("saisie impossible ({e}); utilisez --mnemonic-file"))?,
    };
    let source = PassphraseSource::from_flags(args.passphrase_file.clone(), args.passphrase_stdin);
    let passphrase = read_passphrase(&source, "Nouvelle phrase secrète: ", true)?;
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
        println!("Identité retrouvée: {}", status.fingerprint);
        println!(
            "{} espace(s) retrouvé(s) à partir des données locales.",
            spaces.len()
        );
        println!("Démarrez le daemon avec: amanad run");
    }
    Ok(())
}

// ----- Commandes via le daemon --------------------------------------------------------

fn remote(socket: &Path, command: &Command, as_json: bool) -> Result<(), Failure> {
    let reply = call_ok(socket, &to_request(command))?;
    output(&reply, as_json)
}

/// Envoie une requête au daemon; une réponse d'erreur devient un échec.
fn call_ok(socket: &Path, request: &Request) -> Result<Reply, Failure> {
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
                "communication avec le daemon: {e}"
            )))
        }
    };
    match response {
        Response::Error { message, .. } => Err(Failure::Message(message)),
        Response::Ok { reply } => Ok(reply),
    }
}

fn output(reply: &Reply, as_json: bool) -> Result<(), Failure> {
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

/// Un jeton peut être passé en argument, ou lu sur l'entrée standard avec `-`.
fn token_arg(raw: &str) -> String {
    if raw != "-" {
        return raw.to_string();
    }
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("erreur: lecture de l'entrée standard: {e}");
        std::process::exit(1);
    }
    input.trim().to_string()
}

/// Rétention: chaque sous-commande est un cas d'usage du daemon; la CLI ne fait que lire les
/// arguments.
fn retention(socket: &Path, command: &RetentionCommand, as_json: bool) -> Result<(), Failure> {
    use amana_node::{schedule::parse_size, Change};
    let bad = |e: amana_node::NodeError| Failure::Message(e.to_string());
    let is_all = |t: &str| matches!(t.trim().to_lowercase().as_str(), "all" | "tout" | "none");
    let count = |text: &Option<String>| -> Result<Change<u32>, Failure> {
        match text {
            None => Ok(Change::Keep),
            Some(t) if is_all(t) => Ok(Change::Clear),
            Some(t) => t
                .trim()
                .parse::<u32>()
                .map(Change::Set)
                .map_err(|_| Failure::Message(format!("nombre illisible: « {t} » (ou `all`)"))),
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

/// Limites: chaque sous-commande est un cas d'usage du daemon (qui modifie la politique de façon
/// atomique); la CLI ne fait que lire les arguments.
fn limits(socket: &Path, command: &LimitsCommand, as_json: bool) -> Result<(), Failure> {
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

/// Admission d'un membre: l'administrateur confirme l'empreinte annoncée par le demandeur.
fn admit(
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
                return Err(Failure::Message("réponse inattendue du daemon".into()));
            };
            if from_stdin || !io::stdin().is_terminal() {
                return Err(Failure::Message(format!(
                    "confirmation requise: demandez au demandeur son empreinte par un autre canal, \
                     puis relancez avec --fingerprint (empreinte de la demande: {})",
                    info.fingerprint
                )));
            }
            eprintln!("Le demandeur doit vous annoncer, par un autre canal (voix, message),");
            eprintln!("exactement cette empreinte:\n\n  {}\n", info.fingerprint);
            eprint!("Admettre ce membre dans « {community} » ? [o/N] ");
            let mut answer = String::new();
            io::stdin()
                .read_line(&mut answer)
                .map_err(|e| format!("lecture de la réponse: {e}"))?;
            if !matches!(
                answer.trim().to_lowercase().as_str(),
                "o" | "oui" | "y" | "yes"
            ) {
                return Err(Failure::Message("admission annulée".into()));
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

fn to_request(command: &Command) -> Request {
    match command {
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
        Command::Files(FilesCommand::History { space }) => Request::FilesHistory {
            space: space.clone(),
        },
        Command::Community(CommunityCommand::Create { name }) => {
            Request::CommunityCreate { name: name.clone() }
        }
        Command::Community(CommunityCommand::List) => Request::CommunityList,
        Command::Whoami => Request::Whoami,
        Command::Hosting => Request::HostingInfo,
        Command::Pack { stats } => Request::Pack { stats_only: *stats },
        Command::Verify { now } => Request::Verify { now: *now },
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
        Command::Net(NetCommand::Add { .. }) => unreachable!("clap exige un billet ou --member"),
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
            unreachable!("l'admission passe par `admit`")
        }
        Command::Retention(_) => unreachable!("la rétention passe par `retention`"),
        Command::Limits(_) => unreachable!("les limites passent par `limits`"),
        Command::Init(_) | Command::Recover { .. } => {
            unreachable!("commandes locales traitées avant")
        }
    }
}

/// Le daemon a son propre répertoire courant: on lui donne toujours des chemins absolus.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn print_rendered(reply: &Reply) {
    let r = amana_app::render::render_reply(reply);
    print!("{}", r.out);
    eprint!("{}", r.err);
}

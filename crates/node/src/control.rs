//! Protocole de contrôle local: la CLI (et plus tard l'interface web) pilotent le nœud.
//!
//! Une requête JSON par ligne, une réponse JSON par ligne, sur un socket Unix situé dans
//! un répertoire privé (`0700`): seul l'utilisateur du nœud peut s'y connecter.
//!
//! Les fichiers ne transitent **pas** par le socket: le client donne un chemin, le nœud
//! lit ou écrit lui-même avec les droits de son utilisateur. Cela suppose que client et
//! nœud partagent le même système de fichiers, ce qui est le cas sur le NAS (SSH).

use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use amana_crypto::random_bytes;
use amana_store_fs::private::create_private_dir;
use serde::{Deserialize, Serialize};

use crate::{
    dto::{
        CommunitySummary, EntryDto, FileSummary, HostingInfo, IdentityInfo, ImportReport, JoinInfo,
        JoinStarted, MemberDto, NetInfo, PeerInfo, PullReport, ReaderDto, RegrantDto, ShareInfo,
        SpaceSummary, StatusInfo, SyncReport, TokenInfo, VersionDto,
    },
    Node, NodeError,
};

const MAX_LINE_BYTES: u64 = 1 << 20;
const CONNECTION_IDLE: Duration = Duration::from_secs(300);

/// Ce qu'un client peut demander au nœud.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// Identité publique de ce nœud (jeton à donner pour recevoir un partage).
    Whoami,
    SpaceCreate {
        name: String,
    },
    SpaceList,
    FilesAdd {
        space: String,
        path: String,
        source: PathBuf,
    },
    FilesGet {
        space: String,
        path: String,
        dest: PathBuf,
        #[serde(default)]
        overwrite: bool,
    },
    FilesLs {
        space: String,
        #[serde(default)]
        path: String,
    },
    FilesRm {
        space: String,
        path: String,
    },
    FilesHistory {
        space: String,
    },
    CommunityCreate {
        name: String,
    },
    CommunityList,
    CommunityInvite {
        community: String,
        ttl_secs: u64,
    },
    CommunityJoin {
        invitation: String,
    },
    CommunityInspectJoin {
        request: String,
    },
    CommunityAdmit {
        community: String,
        request: String,
        fingerprint: String,
    },
    CommunityAccept {
        welcome: String,
    },
    CommunityMembers {
        community: String,
    },
    CommunityRemove {
        community: String,
        member: String,
    },
    CommunityExport {
        community: String,
    },
    CommunityImport {
        community: String,
        roster: String,
    },
    SpaceShare {
        space: String,
        member: String,
        #[serde(default)]
        history: bool,
    },
    SpaceAccept {
        grant: String,
        #[serde(default)]
        name: Option<String>,
    },
    SpaceReaders {
        space: String,
    },
    SpaceRevoke {
        space: String,
        member: String,
    },
    /// Télécharge une copie locale complète d'un espace partagé.
    SpacePull {
        space: String,
    },
    NetInfo,
    PeerAdd {
        ticket: String,
        /// Adresses à utiliser à la place de celles du billet (redirection de port).
        #[serde(default)]
        via: Vec<std::net::SocketAddr>,
    },
    /// Cherche un membre dans le service de rendez-vous et s'y connecte.
    PeerAddMember {
        member: String,
    },
    PeerRemove {
        peer: String,
    },
    /// Synchronise maintenant: annuaires, versions des espaces partagés, réplication.
    NetSync,
    HostingInfo,
    /// Audite les hébergeurs de nos espaces (défis de présence) et répare ce qui manque.
    Audit {
        #[serde(default)]
        sample: Option<usize>,
    },
    /// État de la vérification d'intégrité; avec `now`, la lance d'abord et attend sa fin.
    Verify {
        #[serde(default)]
        now: bool,
    },
    /// Supprime les chunks orphelins (locaux, et chez les hébergeurs si `hosted`).
    Gc {
        #[serde(default)]
        dry_run: bool,
        #[serde(default)]
        hosted: bool,
        /// Délai de grâce en heures (défaut: 1).
        #[serde(default)]
        grace_hours: Option<u64>,
    },
    /// Regroupe les petits chunks en packs (avec `stats_only`: seulement mesurer).
    Pack {
        #[serde(default)]
        stats_only: bool,
    },
    /// Politique de rétention des versions et du cache.
    RetentionGet,
    RetentionSet {
        policy: crate::retention::RetentionPolicy,
    },
    /// Modifie certains réglages de rétention en laissant les autres.
    RetentionUpdate {
        versions: crate::retention::Change<u32>,
        days: crate::retention::Change<u32>,
        cache_max_bytes: crate::retention::Change<u64>,
    },
    /// Limites de débit et plages horaires en vigueur.
    LimitsGet,
    /// Remplace la politique de débit.
    /// Change certaines limites par défaut en laissant les autres.
    LimitsSetDefaults {
        #[serde(default)]
        up: Option<crate::schedule::RateSpec>,
        #[serde(default)]
        down: Option<crate::schedule::RateSpec>,
        #[serde(default)]
        disk: Option<crate::schedule::RateSpec>,
    },
    LimitsAddRule {
        rule: crate::schedule::Rule,
    },
    LimitsRemoveRule {
        name: String,
    },
    LimitsClear,
    LimitsSet {
        policy: crate::schedule::BandwidthPolicy,
    },
    /// Arrête proprement le daemon.
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Pack(crate::maintenance::PackInfo),
    Retention(crate::retention::RetentionInfo),
    Maintenance(crate::maintenance::MaintenanceStatus),
    Gc(crate::maintenance::GcReport),
    Audit(crate::audit::AuditReport),
    Limits(crate::limits::LimitsInfo),
    Status(StatusInfo),
    Space(SpaceSummary),
    Spaces {
        spaces: Vec<SpaceSummary>,
    },
    File(FileSummary),
    Entries {
        entries: Vec<EntryDto>,
    },
    History {
        versions: Vec<VersionDto>,
    },
    Community(CommunitySummary),
    Communities {
        communities: Vec<CommunitySummary>,
    },
    Identity(IdentityInfo),
    /// Un jeton à transmettre (invitation, certificat, mise à jour d'annuaire…).
    Token(TokenInfo),
    JoinStarted(JoinStarted),
    JoinInfo(JoinInfo),
    Members {
        members: Vec<MemberDto>,
    },
    Imported(ImportReport),
    Share(ShareInfo),
    Readers {
        readers: Vec<ReaderDto>,
    },
    Regrants {
        regrants: Vec<RegrantDto>,
    },
    Net(NetInfo),
    Peer(PeerInfo),
    Sync(SyncReport),
    Pulled(PullReport),
    Hosting(HostingInfo),
    Done,
    Stopping,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Response {
    Ok { reply: Reply },
    Error { code: String, message: String },
}

impl Response {
    fn error(code: &str, message: impl Into<String>) -> Self {
        Response::Error {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

impl From<NodeError> for Response {
    fn from(e: NodeError) -> Self {
        Response::error(e.code(), e.to_string())
    }
}

/// Exécute une requête sur le nœud.
pub fn handle(node: &Node, request: Request) -> Response {
    match execute(node, request) {
        Ok(reply) => Response::Ok { reply },
        Err(e) => e.into(),
    }
}

fn execute(node: &Node, request: Request) -> Result<Reply, NodeError> {
    Ok(match request {
        Request::Status => Reply::Status(node.status()),
        Request::SpaceCreate { name } => Reply::Space(node.create_space(&name)?),
        Request::SpaceList => Reply::Spaces {
            spaces: node.spaces(),
        },
        Request::FilesAdd {
            space,
            path,
            source,
        } => {
            let file = fs::File::open(&source)
                .map_err(|e| NodeError::Invalid(format!("{}: {e}", source.display())))?;
            if !file.metadata()?.is_file() {
                return Err(NodeError::Invalid(format!(
                    "{} n'est pas un fichier",
                    source.display()
                )));
            }
            Reply::File(node.add_file(&space, &path, BufReader::new(file))?)
        }
        Request::FilesGet {
            space,
            path,
            dest,
            overwrite,
        } => Reply::File(write_to_path(&dest, overwrite, |out| {
            node.read_file(&space, &path, out)
        })?),
        Request::FilesLs { space, path } => Reply::Entries {
            entries: node.list(&space, &path)?,
        },
        Request::FilesRm { space, path } => {
            node.remove(&space, &path)?;
            Reply::Done
        }
        Request::FilesHistory { space } => Reply::History {
            versions: node.history(&space)?,
        },
        Request::CommunityCreate { name } => Reply::Community(node.found_community(&name)?),
        Request::CommunityList => Reply::Communities {
            communities: node.communities(),
        },
        Request::Whoami => Reply::Identity(node.identity_info()?),
        Request::CommunityInvite {
            community,
            ttl_secs,
        } => Reply::Token(node.community_invite(&community, ttl_secs)?),
        Request::CommunityJoin { invitation } => {
            Reply::JoinStarted(node.community_join(&invitation)?)
        }
        Request::CommunityInspectJoin { request } => {
            Reply::JoinInfo(node.community_inspect_join(&request)?)
        }
        Request::CommunityAdmit {
            community,
            request,
            fingerprint,
        } => Reply::Token(node.community_admit(&community, &request, &fingerprint)?),
        Request::CommunityAccept { welcome } => Reply::Community(node.community_accept(&welcome)?),
        Request::CommunityMembers { community } => Reply::Members {
            members: node.community_members(&community)?,
        },
        Request::CommunityRemove { community, member } => {
            Reply::Token(node.community_remove(&community, &member)?)
        }
        Request::CommunityExport { community } => Reply::Token(node.community_export(&community)?),
        Request::CommunityImport { community, roster } => {
            Reply::Imported(node.community_import(&community, &roster)?)
        }
        Request::SpaceShare {
            space,
            member,
            history,
        } => Reply::Share(node.share_space(&space, &member, history)?),
        Request::SpaceAccept { grant, name } => {
            Reply::Space(node.accept_grant(&grant, name.as_deref())?)
        }
        Request::SpaceReaders { space } => Reply::Readers {
            readers: node.space_readers(&space)?,
        },
        Request::SpaceRevoke { space, member } => Reply::Regrants {
            regrants: node.revoke_reader(&space, &member)?,
        },
        Request::SpacePull { space } => Reply::Pulled(node.pull_space(&space)?),
        Request::NetInfo => Reply::Net(node.net_info()?),
        Request::PeerAdd { ticket, via } => Reply::Peer(node.peer_add_via(&ticket, &via)?),
        Request::PeerAddMember { member } => Reply::Peer(node.peer_add_member(&member)?),
        Request::PeerRemove { peer } => {
            node.peer_remove(&peer)?;
            Reply::Done
        }
        Request::NetSync => Reply::Sync(node.sync_now()?),
        Request::HostingInfo => Reply::Hosting(node.hosting_info()),
        Request::Audit { sample } => {
            Reply::Audit(node.audit_now(sample.unwrap_or(crate::audit::DEFAULT_AUDIT_SAMPLE))?)
        }
        Request::Verify { now } => {
            if now {
                node.scrub_now()?;
            }
            Reply::Maintenance(node.maintenance_status())
        }
        Request::Gc {
            dry_run,
            hosted,
            grace_hours,
        } => Reply::Gc(
            node.gc_now(crate::GcOptions {
                dry_run,
                hosted,
                grace: grace_hours
                    .map(|h| std::time::Duration::from_secs(h * 3600))
                    .unwrap_or(crate::DEFAULT_GC_GRACE),
            })?,
        ),
        Request::Pack { stats_only } => Reply::Pack(node.pack_now(stats_only)?),
        Request::RetentionGet => Reply::Retention(node.retention_info()?),
        Request::RetentionUpdate {
            versions,
            days,
            cache_max_bytes,
        } => Reply::Retention(node.retention_update(versions, days, cache_max_bytes)?),
        Request::RetentionSet { policy } => Reply::Retention(node.retention_set(policy)?),
        Request::LimitsGet => Reply::Limits(node.limits_info()),
        Request::LimitsSetDefaults { up, down, disk } => {
            Reply::Limits(node.limits_set_defaults(up, down, disk)?)
        }
        Request::LimitsAddRule { rule } => Reply::Limits(node.limits_add_rule(rule)?),
        Request::LimitsRemoveRule { name } => Reply::Limits(node.limits_remove_rule(&name)?),
        Request::LimitsClear => Reply::Limits(node.limits_clear()?),
        Request::LimitsSet { policy } => Reply::Limits(node.limits_set(policy)?),
        Request::Stop => Reply::Stopping,
    })
}

/// Écrit dans un fichier temporaire voisin, puis le publie: jamais de fichier à moitié écrit.
/// Sans `overwrite`, ne remplace pas un fichier existant (publication exclusive).
fn write_to_path<T>(
    dest: &Path,
    overwrite: bool,
    produce: impl FnOnce(&mut dyn Write) -> Result<T, NodeError>,
) -> Result<T, NodeError> {
    let name = dest
        .file_name()
        .ok_or_else(|| NodeError::Invalid("destination invalide".into()))?
        .to_string_lossy()
        .into_owned();
    if !overwrite && dest.exists() {
        return Err(NodeError::Invalid(format!(
            "{} existe déjà (utilisez --force pour le remplacer)",
            dest.display()
        )));
    }
    let tmp = dest.with_file_name(format!(
        ".{name}.amana-{}",
        hex::encode(random_bytes::<6>())
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| NodeError::Invalid(format!("{}: {e}", dest.display())))?;

    let result = (|| {
        let value = produce(&mut file)?;
        file.sync_all()?;
        if overwrite {
            fs::rename(&tmp, dest)?;
        } else {
            match fs::hard_link(&tmp, dest) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(NodeError::Invalid(format!(
                        "{} existe déjà",
                        dest.display()
                    )))
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(value)
    })();
    let _ = fs::remove_file(&tmp);
    result
}

// ----- Serveur ------------------------------------------------------------------------

/// Prépare le socket du daemon: répertoire privé, nettoyage d'un socket abandonné.
///
/// Refuse si un daemon répond déjà sur ce socket.
pub fn bind_socket(path: &Path) -> io::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "un daemon répond déjà sur ce socket",
            ));
        }
        fs::remove_file(path)?;
    }
    UnixListener::bind(path)
}

/// Sert les requêtes jusqu'à ce que `shutdown` passe à `true` (ou qu'un client envoie `Stop`).
pub fn serve(node: Arc<Node>, listener: UnixListener, shutdown: Arc<AtomicBool>) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(CONNECTION_IDLE))?;
                let (node, shutdown) = (node.clone(), shutdown.clone());
                thread::spawn(move || {
                    let _ = serve_connection(&node, stream, &shutdown);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn serve_connection(node: &Node, stream: UnixStream, shutdown: &AtomicBool) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    loop {
        let mut line = Vec::new();
        let read = reader
            .by_ref()
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(());
        }
        let too_big = line.len() as u64 > MAX_LINE_BYTES;
        let response = if too_big {
            Response::error("invalid", "requête trop volumineuse")
        } else {
            match serde_json::from_slice::<Request>(&line) {
                Ok(Request::Stop) => {
                    shutdown.store(true, Ordering::SeqCst);
                    Response::Ok {
                        reply: Reply::Stopping,
                    }
                }
                Ok(request) => handle(node, request),
                Err(e) => Response::error("invalid", format!("requête illisible: {e}")),
            }
        };
        let mut out = serde_json::to_vec(&response).map_err(io::Error::other)?;
        out.push(b'\n');
        writer.write_all(&out)?;
        writer.flush()?;
        if too_big {
            return Ok(());
        }
    }
}

// ----- Client -------------------------------------------------------------------------

/// Envoie une requête au daemon et attend sa réponse.
pub fn call(socket: &Path, request: &Request) -> io::Result<Response> {
    let mut stream = UnixStream::connect(socket)?;
    let mut out = serde_json::to_vec(request).map_err(io::Error::other)?;
    out.push(b'\n');
    stream.write_all(&out)?;
    stream.flush()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if line.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "le daemon a fermé la connexion sans répondre",
        ));
    }
    serde_json::from_str(&line).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KdfParams;

    struct Daemon {
        socket: PathBuf,
        shutdown: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
        _dir: tempfile::TempDir,
    }

    impl Daemon {
        fn start() -> Self {
            // /tmp: les chemins de sockets Unix sont limités à environ 100 octets.
            let dir = tempfile::Builder::new()
                .prefix("amana-t")
                .tempdir_in("/tmp")
                .unwrap();
            let (node, _) = Node::init(
                dir.path(),
                "correct horse battery",
                KdfParams::INSECURE_FAST,
            )
            .unwrap();
            let socket = dir.path().join("run/amanad.sock");
            let listener = bind_socket(&socket).unwrap();
            let shutdown = Arc::new(AtomicBool::new(false));
            let handle = {
                let (node, shutdown) = (Arc::new(node), shutdown.clone());
                thread::spawn(move || serve(node, listener, shutdown).unwrap())
            };
            Self {
                socket,
                shutdown,
                handle: Some(handle),
                _dir: dir,
            }
        }

        fn ask(&self, request: Request) -> Response {
            call(&self.socket, &request).unwrap()
        }

        fn ok(&self, request: Request) -> Reply {
            match self.ask(request) {
                Response::Ok { reply } => reply,
                Response::Error { code, message } => panic!("{code}: {message}"),
            }
        }

        fn err(&self, request: Request) -> String {
            match self.ask(request) {
                Response::Error { code, .. } => code,
                Response::Ok { reply } => panic!("succès inattendu: {reply:?}"),
            }
        }
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::SeqCst);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    #[test]
    fn full_session_over_the_socket() {
        let d = Daemon::start();
        let work = tempfile::tempdir().unwrap();

        assert!(matches!(d.ok(Request::Status), Reply::Status(s) if s.spaces == 0));
        let Reply::Space(space) = d.ok(Request::SpaceCreate {
            name: "docs".into(),
        }) else {
            panic!()
        };
        assert!(space.owned);
        assert!(matches!(d.ok(Request::SpaceList), Reply::Spaces { spaces } if spaces.len() == 1));

        let local = work.path().join("note.txt");
        fs::write(&local, "bonjour le monde").unwrap();
        let Reply::File(added) = d.ok(Request::FilesAdd {
            space: "docs".into(),
            path: "notes/note.txt".into(),
            source: local.clone(),
        }) else {
            panic!()
        };
        assert_eq!(added.size, 16);

        let Reply::Entries { entries } = d.ok(Request::FilesLs {
            space: "docs".into(),
            path: "notes".into(),
        }) else {
            panic!()
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "note.txt");

        let out = work.path().join("copie.txt");
        let get = |overwrite| Request::FilesGet {
            space: "docs".into(),
            path: "notes/note.txt".into(),
            dest: out.clone(),
            overwrite,
        };
        d.ok(get(false));
        assert_eq!(fs::read_to_string(&out).unwrap(), "bonjour le monde");
        assert_eq!(d.err(get(false)), "invalid"); // ne remplace pas sans --force
        d.ok(get(true));

        let Reply::History { versions } = d.ok(Request::FilesHistory {
            space: "docs".into(),
        }) else {
            panic!()
        };
        assert_eq!(versions.len(), 1);

        d.ok(Request::FilesRm {
            space: "docs".into(),
            path: "notes/note.txt".into(),
        });
        assert_eq!(
            d.err(Request::FilesGet {
                space: "docs".into(),
                path: "notes/note.txt".into(),
                dest: work.path().join("autre.txt"),
                overwrite: false,
            }),
            "not_found"
        );
        // Pas de fichier temporaire laissé derrière une lecture échouée.
        let leftovers: Vec<_> = fs::read_dir(work.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn errors_are_reported_with_stable_codes() {
        let d = Daemon::start();
        assert_eq!(
            d.err(Request::FilesLs {
                space: "absent".into(),
                path: String::new()
            }),
            "not_found"
        );
        d.ok(Request::SpaceCreate { name: "a".into() });
        assert_eq!(d.err(Request::SpaceCreate { name: "a".into() }), "exists");
        assert_eq!(d.err(Request::SpaceCreate { name: "  ".into() }), "invalid");
        assert_eq!(
            d.err(Request::FilesAdd {
                space: "a".into(),
                path: "x".into(),
                source: PathBuf::from("/nexiste/pas"),
            }),
            "invalid"
        );
        assert_eq!(
            d.err(Request::FilesAdd {
                space: "a".into(),
                path: "x".into(),
                source: PathBuf::from("/tmp"),
            }),
            "invalid"
        );
        assert_eq!(
            d.err(Request::FilesAdd {
                space: "a".into(),
                path: "../evasion".into(),
                source: PathBuf::from("/etc/hostname"),
            }),
            "invalid"
        );
    }

    #[test]
    fn communities_can_be_created_and_listed() {
        let d = Daemon::start();
        let Reply::Community(c) = d.ok(Request::CommunityCreate {
            name: "Famille".into(),
        }) else {
            panic!()
        };
        assert_eq!((c.members, c.my_role.as_str()), (1, "admin"));
        assert_eq!(
            d.err(Request::CommunityCreate {
                name: "Famille".into()
            }),
            "exists"
        );
        assert!(matches!(
            d.ok(Request::CommunityList),
            Reply::Communities { communities } if communities.len() == 1
        ));
    }

    #[test]
    fn garbage_input_gets_an_error_not_a_crash() {
        let d = Daemon::start();
        let mut stream = UnixStream::connect(&d.socket).unwrap();
        stream.write_all(b"ceci n'est pas du json\n").unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.contains("\"status\":\"error\""), "{line}");
        // Le daemon répond toujours ensuite.
        assert!(matches!(d.ok(Request::Status), Reply::Status(_)));
    }

    #[test]
    fn oversized_requests_are_refused() {
        let d = Daemon::start();
        let mut stream = UnixStream::connect(&d.socket).unwrap();
        let big = vec![b'a'; (MAX_LINE_BYTES as usize) + 10];
        let _ = stream.write_all(&big);
        let mut line = String::new();
        let _ = BufReader::new(stream).read_line(&mut line);
        assert!(line.contains("trop volumineuse"), "{line}");
        assert!(matches!(d.ok(Request::Status), Reply::Status(_)));
    }

    #[test]
    fn stop_shuts_the_server_down_and_stale_sockets_are_cleaned() {
        let mut d = Daemon::start();
        assert!(matches!(d.ok(Request::Stop), Reply::Stopping));
        d.handle.take().unwrap().join().unwrap();
        // Le fichier de socket reste, mais plus personne n'écoute: il est remplaçable.
        assert!(d.socket.exists());
        assert!(call(&d.socket, &Request::Status).is_err());
        assert!(bind_socket(&d.socket).is_ok());
    }

    #[test]
    fn a_second_daemon_cannot_take_over_a_live_socket() {
        let d = Daemon::start();
        let err = bind_socket(&d.socket).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
    }

    #[test]
    fn new_requests_have_stable_names_and_sensible_defaults() {
        let share: Request =
            serde_json::from_str(r#"{"cmd":"space_share","space":"s","member":"m"}"#).unwrap();
        assert_eq!(
            share,
            Request::SpaceShare {
                space: "s".into(),
                member: "m".into(),
                history: false
            }
        );
        let accept: Request =
            serde_json::from_str(r#"{"cmd":"space_accept","grant":"g"}"#).unwrap();
        assert_eq!(
            accept,
            Request::SpaceAccept {
                grant: "g".into(),
                name: None
            }
        );
        for (request, name) in [
            (Request::Whoami, "whoami"),
            (
                Request::CommunityJoin {
                    invitation: "i".into(),
                },
                "community_join",
            ),
            (
                Request::CommunityAccept {
                    welcome: "w".into(),
                },
                "community_accept",
            ),
            (
                Request::SpaceRevoke {
                    space: "s".into(),
                    member: "m".into(),
                },
                "space_revoke",
            ),
        ] {
            let json = serde_json::to_value(&request).unwrap();
            assert_eq!(json["cmd"], name);
            assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);
        }
    }

    #[test]
    fn requests_have_a_stable_wire_format() {
        let json = serde_json::to_string(&Request::SpaceCreate { name: "x".into() }).unwrap();
        assert_eq!(json, r#"{"cmd":"space_create","name":"x"}"#);
        let parsed: Request = serde_json::from_str(r#"{"cmd":"files_ls","space":"s"}"#).unwrap();
        assert_eq!(
            parsed,
            Request::FilesLs {
                space: "s".into(),
                path: String::new()
            }
        );
    }
}

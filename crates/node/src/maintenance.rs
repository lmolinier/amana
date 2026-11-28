//! Entretien du stockage: vérification d'intégrité en tâche de fond (scrub) et nettoyage des chunks
//! orphelins (GC).
//!
//! Principes:
//!
//! - **Les ressources sont bornées.** Toute lecture de fichier « paie » sa taille au budget disque
//!   (`DiskBudget`, 20 Mio/s par défaut, réglable ou en pause); un seul thread travaille; il
//!   s'efface devant le trafic réseau en cours. Le hash coûte autant que la lecture: borner les
//!   octets lus borne aussi le CPU.
//! - **Reprenable.** Le curseur est enregistré (`state/maintenance.json`): un redémarrage reprend
//!   la passe où elle en était au lieu de tout relire.
//! - **Réparer, pas seulement signaler.** Un chunk local altéré est supprimé puis récupéré chez
//!   un pair; un chunk hébergé altéré est supprimé, son propriétaire le renverra (audit).
//! - **Le nettoyage n'efface jamais dans le doute.** Si un seul de nos espaces ne peut pas être
//!   parcouru en local, on abandonne sans rien supprimer.

use std::{
    collections::HashSet,
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Weak,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use amana_library::{ChunkingConfig, Library};
use amana_storage::{ChunkId, ChunkStore};
use amana_store_fs::private::write_atomic_private;
use amana_store_fs::{ChunkInfo, FsChunkStore, Integrity, PackOptions, PackReport, StoreStats};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;

use crate::{
    budget::{Halt, DEFAULT_DISK_RATE},
    hosting::Hosted,
    schedule::RateSpec,
    Node, NodeError,
};

pub(crate) const MAINTENANCE_FILE: &str = "maintenance.json";
/// Chunks vérifiés entre deux enregistrements du curseur.
const STEP_CHUNKS: usize = 200;
/// Octets de trafic réseau, entre deux pas, au-delà desquels la vérification cède la place.
const FOREGROUND_BYTES: u64 = 256 * 1024;
const FOREGROUND_YIELD: Duration = Duration::from_secs(1);
const MAX_UNREPAIRED: usize = 1000;
/// Grâce par défaut avant de supprimer un chunk orphelin.
pub const DEFAULT_GC_GRACE: Duration = Duration::from_secs(3600);

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Où en est la vérification d'intégrité.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrubStatus {
    pub in_progress: bool,
    /// Début de la passe en cours ou de la dernière passe (secondes Unix).
    pub cycle_started: Option<u64>,
    /// Fin de la dernière passe complète.
    pub last_completed: Option<u64>,
    /// Chunks relus et octets lus pendant cette passe.
    pub checked: u64,
    pub bytes: u64,
    /// Chunks dont le hash ne correspondait plus à leur nom.
    pub corrupt: u64,
    /// Chunks locaux abîmés ou absents puis récupérés chez un pair.
    pub repaired: u64,
    /// Chunks hébergés pour les autres, abîmés et supprimés (leur propriétaire les renverra).
    pub hosted_dropped: u64,
    /// Chunks de nos espaces qui manquaient en local (fichier disparu).
    pub missing_reachable: u64,
    /// Chunks locaux perdus que personne n'a pu nous rendre: **à traiter**.
    pub unrepaired: Vec<String>,
    /// Erreur rencontrée en parcourant nos espaces (dossier introuvable nulle part).
    pub presence_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Cursor {
    store: String,
    id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct MaintenanceFile {
    scrub: ScrubStatus,
    cursor: Option<Cursor>,
    last_gc: Option<GcReport>,
}

/// État affiché par `amana verify`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceStatus {
    pub scrub: ScrubStatus,
    /// Débit disque des tâches de fond.
    pub disk_rate: RateSpec,
    /// Octets lus par les tâches de fond depuis le démarrage.
    pub disk_bytes: u64,
    pub last_gc: Option<GcReport>,
}

/// Réglages de l'entretien automatique.
#[derive(Clone, Debug)]
pub struct MaintenanceOptions {
    /// Délai entre deux passes complètes de vérification (`ZERO`: pas de vérification
    /// automatique).
    pub scrub_interval: Duration,
}

impl Default for MaintenanceOptions {
    fn default() -> Self {
        Self {
            scrub_interval: Duration::from_secs(7 * 24 * 3600),
        }
    }
}

#[derive(Clone, Debug)]
pub struct GcOptions {
    /// Compter sans rien supprimer.
    pub dry_run: bool,
    /// Ne pas supprimer ce qui est arrivé depuis moins longtemps que cela.
    pub grace: Duration,
    /// Demander aussi aux hébergeurs d'oublier ce qui n'est plus référencé par nos espaces.
    pub hosted: bool,
}

impl Default for GcOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            grace: DEFAULT_GC_GRACE,
            hosted: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostGc {
    pub host: String,
    pub listed: usize,
    pub orphans: usize,
    pub dropped: usize,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub dry_run: bool,
    pub at: u64,
    /// Chunks locaux référencés par au moins une version d'un de nos espaces.
    pub referenced: usize,
    pub local_orphans: usize,
    pub local_bytes: u64,
    /// Orphelins trop récents pour être supprimés (délai de grâce).
    pub skipped_recent: usize,
    /// Cache de lecture (chunks d'espaces d'autres membres) avant éviction, en octets.
    #[serde(default)]
    pub cache_bytes: u64,
    /// Chunks de cache évincés pour respecter la taille maximale, et leur taille.
    #[serde(default)]
    pub cache_evicted: usize,
    #[serde(default)]
    pub cache_evicted_bytes: u64,
    pub hosts: Vec<HostGc>,
}

/// Ce qu'une passe de regroupement en packs a fait (stockage local et hébergé confondus).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackSummary {
    pub chunks_packed: usize,
    pub packs_written: usize,
    pub bytes_packed: u64,
    pub skipped_corrupt: usize,
    pub packs_compacted: usize,
    pub reclaimed_bytes: u64,
}

impl PackSummary {
    fn add(&mut self, r: &PackReport) {
        self.chunks_packed += r.chunks_packed;
        self.packs_written += r.packs_written;
        self.bytes_packed += r.bytes_packed;
        self.skipped_corrupt += r.skipped_corrupt;
        self.packs_compacted += r.packs_compacted;
        self.reclaimed_bytes += r.reclaimed_bytes;
    }
}

/// Occupation d'un stockage: chunks isolés et chunks en packs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageSummary {
    pub loose_chunks: usize,
    pub loose_bytes: u64,
    pub packed_chunks: usize,
    pub packed_bytes: u64,
    pub pack_files: usize,
    /// Octets morts dans les packs, rendus au disque par le prochain compactage.
    pub dead_bytes: u64,
}

impl StorageSummary {
    fn add(&mut self, s: &StoreStats) {
        self.loose_chunks += s.loose_chunks;
        self.loose_bytes += s.loose_bytes;
        self.packed_chunks += s.packed_chunks;
        self.packed_bytes += s.packed_bytes;
        self.pack_files += s.pack_files;
        self.dead_bytes += s.dead_bytes;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackInfo {
    /// Ce que cette passe a fait (rien si `stats_only`).
    pub done: PackSummary,
    pub stats_only: bool,
    pub local: StorageSummary,
    pub hosted: StorageSummary,
}

enum Target {
    Local,
    Hosted(Arc<Hosted>),
}

/// Une passe de vérification en cours: les stockages à parcourir et la position dans le courant.
struct ScrubPlan {
    targets: Vec<(String, Target)>,
    next_target: usize,
    current: Option<CurrentStore>,
    /// Curseur enregistré d'une passe interrompue (pour reprendre après un redémarrage).
    resume: Option<Cursor>,
}

struct CurrentStore {
    index: usize,
    infos: Vec<ChunkInfo>,
    position: usize,
}

enum Step {
    More,
    Finished,
    Paused,
    Stopped,
}

impl Node {
    // ----- Persistance ----------------------------------------------------------------

    pub(crate) fn load_maintenance(dir: &Path) -> MaintenanceFile {
        fs::read(dir.join("state").join(MAINTENANCE_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_maintenance(&self, file: &MaintenanceFile) {
        if let Ok(json) = serde_json::to_vec_pretty(file) {
            let _ = write_atomic_private(&self.dir().join("state").join(MAINTENANCE_FILE), &json);
        }
    }

    /// Précision de la date de dernière utilisation des chunks (5 min par défaut). Les tests la
    /// ramènent à zéro.
    #[doc(hidden)]
    pub fn set_use_granularity(&self, granularity: Duration) {
        self.local_chunks.set_touch_granularity(granularity);
    }

    pub fn maintenance_status(&self) -> MaintenanceStatus {
        let file = self.maint.lock().expect("verrou de l'entretien");
        MaintenanceStatus {
            scrub: file.scrub.clone(),
            disk_rate: self.budget.rate(),
            disk_bytes: self.budget.total(),
            last_gc: file.last_gc.clone(),
        }
    }

    /// Débit disque issu de la politique (défaut: 20 Mio/s).
    pub(crate) fn disk_rate_from(policy: &crate::schedule::BandwidthPolicy) -> RateSpec {
        policy.disk.unwrap_or(RateSpec::Limited {
            bytes_per_sec: DEFAULT_DISK_RATE,
        })
    }

    // ----- Vérification d'intégrité ---------------------------------------------------

    fn targets(&self) -> Vec<(String, Target)> {
        let mut out = vec![("local".to_string(), Target::Local)];
        let mut hosted = self.hosting.all();
        hosted.sort_by(|a, b| a.0.cmp(&b.0));
        out.extend(
            hosted
                .into_iter()
                .map(|(owner, h)| (format!("hosted/{owner}"), Target::Hosted(h))),
        );
        out
    }

    fn scrub_begin(&self) {
        {
            let mut file = self.maint.lock().expect("verrou de l'entretien");
            let (last_completed, unrepaired) = (
                file.scrub.last_completed,
                std::mem::take(&mut file.scrub.unrepaired),
            );
            file.scrub = ScrubStatus {
                in_progress: true,
                cycle_started: Some(now_secs()),
                last_completed,
                unrepaired,
                ..ScrubStatus::default()
            };
            file.cursor = None;
            self.save_maintenance(&file);
        }
        self.retry_unrepaired();
        self.presence_check();
    }

    fn scrub_finish(&self) {
        let mut file = self.maint.lock().expect("verrou de l'entretien");
        file.scrub.in_progress = false;
        file.scrub.last_completed = Some(now_secs());
        file.cursor = None;
        self.save_maintenance(&file);
    }

    /// Tente de nouveau de récupérer les chunks que l'on n'avait pas pu rendre.
    fn retry_unrepaired(&self) {
        let pending: Vec<String> = self
            .maint
            .lock()
            .expect("verrou de l'entretien")
            .scrub
            .unrepaired
            .clone();
        for hex in pending {
            let Ok(id) = hex.parse::<ChunkId>() else {
                continue;
            };
            let was_present = self.local_chunks.has(&id).unwrap_or(false);
            if was_present || self.repair_local(&id) {
                let mut file = self.maint.lock().expect("verrou de l'entretien");
                file.scrub.unrepaired.retain(|h| *h != hex);
                if !was_present {
                    file.scrub.repaired += 1;
                }
            }
        }
    }

    /// Récupère un chunk local chez un pair et le range.
    fn repair_local(&self, id: &ChunkId) -> bool {
        self.fetch_chunk_remote_pub(id)
            .is_some_and(|bytes| self.local_chunks.put(*id, &bytes).is_ok())
    }

    /// Les chunks de nos espaces sont-ils tous là ? (Sans relire leur contenu.) Ce qui manque est
    /// récupéré chez un hébergeur.
    fn presence_check(&self) {
        let me = self.identity.id();
        let owned: Vec<_> = self
            .state()
            .spaces
            .values()
            .filter(|s| s.is_owned_by(&me))
            .cloned()
            .collect();
        let (mut missing, mut repaired) = (0u64, 0u64);
        let fetched_before = self.net_store.fetched();
        let mut unrepaired = Vec::new();
        let mut error = None;
        for space in &owned {
            match self.retained_chunks(&self.library, space, false) {
                Ok(ids) => {
                    for id in ids {
                        if self.local_chunks.has(&id).unwrap_or(true) {
                            continue;
                        }
                        missing += 1;
                        if self.repair_local(&id) {
                            repaired += 1;
                        } else {
                            unrepaired.push(id.to_string());
                        }
                    }
                }
                Err(e) => {
                    error = Some(format!(
                        "espace {}: {e}",
                        space.id().to_string()[..8].to_owned()
                    ))
                }
            }
        }
        // Les dossiers manquants sont récupérés au fil du parcours (le stockage va les chercher
        // chez les pairs): on les compte aussi.
        let dirs = self.net_store.fetched() - fetched_before;
        missing += dirs;
        repaired += dirs;
        let mut file = self.maint.lock().expect("verrou de l'entretien");
        file.scrub.missing_reachable += missing;
        file.scrub.repaired += repaired;
        for hex in unrepaired {
            if file.scrub.unrepaired.len() < MAX_UNREPAIRED && !file.scrub.unrepaired.contains(&hex)
            {
                file.scrub.unrepaired.push(hex);
            }
        }
        if error.is_some() {
            file.scrub.presence_error = error;
        }
        self.save_maintenance(&file);
    }

    /// Le réseau est-il en train de servir un transfert ? Alors la vérification cède la place.
    fn foreground_busy(&self, last_seen: &mut u64) -> bool {
        let Some(net) = self.net() else { return false };
        let b = net.network.bandwidth();
        let total = b.up.total() + b.down.total();
        let busy = total.saturating_sub(*last_seen) > FOREGROUND_BYTES;
        *last_seen = total;
        busy
    }

    /// Prépare une passe: la liste des stockages, et où reprendre (curseur enregistré).
    fn scrub_plan(&self) -> ScrubPlan {
        ScrubPlan {
            targets: self.targets(),
            next_target: 0,
            current: None,
            resume: self
                .maint
                .lock()
                .expect("verrou de l'entretien")
                .cursor
                .clone(),
        }
    }

    /// Vérifie au plus `max_chunks` chunks, là où la passe en est.
    ///
    /// La liste des chunks d'un stockage n'est lue qu'**une fois** (quand la passe y entre) et
    /// gardée dans `plan` entre deux pas: relire le répertoire à chaque pas rendrait la passe
    /// quadratique. La mémoire gardée est celle du plus gros stockage (~56 octets par chunk).
    fn scrub_step(&self, plan: &mut ScrubPlan, max_chunks: usize, stop: &AtomicBool) -> Step {
        let mut remaining = max_chunks;
        let mut traffic = 0u64;
        let mut delta = ScrubStatus::default();
        let mut result = Step::Finished;
        let mut resume: Option<Cursor> = None;
        'work: loop {
            if plan.current.is_none() {
                let Some((key, target)) = plan.targets.get(plan.next_target) else {
                    break;
                };
                plan.next_target += 1;
                let resume_here = match &plan.resume {
                    Some(c) if *key < c.store => continue,
                    Some(c) if c.store == *key => c.id.parse::<ChunkId>().ok(),
                    _ => None,
                };
                let infos: Vec<ChunkInfo> = match target {
                    Target::Local => self.local_chunks.scan(),
                    Target::Hosted(h) => h.chunks.scan(),
                }
                .unwrap_or_default();
                let start = resume_here
                    .map(|c| infos.partition_point(|i| i.id <= c))
                    .unwrap_or(0);
                plan.current = Some(CurrentStore {
                    index: plan.next_target - 1,
                    infos,
                    position: start,
                });
            }
            let current = plan.current.as_mut().expect("magasin courant");
            let (key, target) = &plan.targets[current.index];
            while let Some(info) = current.infos.get(current.position).copied() {
                if remaining == 0 {
                    result = Step::More;
                    break 'work;
                }
                if stop.load(Ordering::SeqCst) {
                    result = Step::Stopped;
                    break 'work;
                }
                match self.budget.acquire(info.size, stop) {
                    Ok(()) => {}
                    Err(Halt::Paused) => {
                        result = Step::Paused;
                        break 'work;
                    }
                    Err(Halt::Stopped) => {
                        result = Step::Stopped;
                        break 'work;
                    }
                }
                let verdict = match target {
                    Target::Local => self.local_chunks.verify(&info.id),
                    Target::Hosted(h) => h.chunks.verify(&info.id),
                };
                delta.checked += 1;
                delta.bytes += info.size;
                if let Ok(Integrity::Corrupted) = verdict {
                    delta.corrupt += 1;
                    match target {
                        Target::Local => {
                            let _ = self.local_chunks.delete(&info.id);
                            if self.repair_local(&info.id) {
                                delta.repaired += 1;
                            } else {
                                delta.unrepaired.push(info.id.to_string());
                            }
                        }
                        Target::Hosted(h) => {
                            let _ = h.drop_corrupt(&info.id);
                            delta.hosted_dropped += 1;
                        }
                    }
                }
                resume = Some(Cursor {
                    store: key.clone(),
                    id: info.id.to_string(),
                });
                current.position += 1;
                remaining -= 1;
                if delta.checked % 32 == 0 && self.foreground_busy(&mut traffic) {
                    std::thread::sleep(FOREGROUND_YIELD);
                }
            }
            // Ce stockage est terminé: on passe au suivant.
            plan.current = None;
            plan.resume = None;
        }
        self.local_chunks.flush();
        for (_, target) in &plan.targets {
            if let Target::Hosted(h) = target {
                h.chunks.flush();
            }
        }
        let mut file = self.maint.lock().expect("verrou de l'entretien");
        let s = &mut file.scrub;
        s.checked += delta.checked;
        s.bytes += delta.bytes;
        s.corrupt += delta.corrupt;
        s.repaired += delta.repaired;
        s.hosted_dropped += delta.hosted_dropped;
        for hex in delta.unrepaired {
            if s.unrepaired.len() < MAX_UNREPAIRED {
                s.unrepaired.push(hex);
            }
        }
        if resume.is_some() {
            file.cursor = resume;
        }
        self.save_maintenance(&file);
        result
    }

    /// Vérifie maintenant tout le stockage (local et hébergé), jusqu'au bout, au rythme du budget
    /// disque. Bloquant.
    pub fn scrub_now(&self) -> Result<ScrubStatus, NodeError> {
        if Handle::try_current().is_ok() {
            return Err(NodeError::Invalid(
                "vérification impossible depuis le runtime réseau".into(),
            ));
        }
        let stop = AtomicBool::new(false);
        self.scrub_begin();
        let mut plan = self.scrub_plan();
        loop {
            match self.scrub_step(&mut plan, STEP_CHUNKS, &stop) {
                Step::More => {}
                Step::Finished => break,
                Step::Paused => {
                    return Err(NodeError::Invalid(
                        "les tâches de fond sont en pause (amana limits set --disk …)".into(),
                    ))
                }
                Step::Stopped => break,
            }
        }
        self.scrub_finish();
        Ok(self.maintenance_status().scrub)
    }

    /// Avance la vérification d'au plus `max_chunks` chunks (la commence si besoin). `true` quand
    /// la passe est terminée. Sert aux tests de reprise.
    #[doc(hidden)]
    pub fn scrub_partial(&self, max_chunks: usize) -> Result<bool, NodeError> {
        let stop = AtomicBool::new(false);
        if !self
            .maint
            .lock()
            .expect("verrou de l'entretien")
            .scrub
            .in_progress
        {
            self.scrub_begin();
        }
        let mut plan = self.scrub_plan();
        match self.scrub_step(&mut plan, max_chunks, &stop) {
            Step::Finished => {
                self.scrub_finish();
                Ok(true)
            }
            Step::More => Ok(false),
            Step::Paused => Err(NodeError::Invalid("tâches de fond en pause".into())),
            Step::Stopped => Ok(false),
        }
    }

    fn scrub_due(&self, interval: Duration) -> bool {
        let file = self.maint.lock().expect("verrou de l'entretien");
        if file.scrub.in_progress {
            return true;
        }
        match file.scrub.cycle_started {
            None => true,
            Some(started) => now_secs().saturating_sub(started) >= interval.as_secs(),
        }
    }

    /// Lance la vérification automatique en tâche de fond (un seul thread).
    pub fn start_maintenance(self: &Arc<Self>, options: MaintenanceOptions) -> std::io::Result<()> {
        if options.scrub_interval.is_zero() {
            return Ok(());
        }
        let (tx, rx) = mpsc::channel::<()>();
        *self.maint_tx.lock().expect("verrou de l'entretien") = Some(tx);
        let stop = self.maint_stop.clone();
        stop.store(false, Ordering::SeqCst);
        let weak: Weak<Node> = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("amana-maintenance".into())
            .spawn(move || {
                let idle = Duration::from_secs(30);
                // La passe en cours (liste des chunks lue une fois, gardée entre les pas).
                let mut plan: Option<ScrubPlan> = None;
                loop {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Some(node) = weak.upgrade() else { break };
                    if !node.scrub_due(options.scrub_interval) {
                        drop(node);
                        if matches!(
                            rx.recv_timeout(idle),
                            Err(mpsc::RecvTimeoutError::Disconnected)
                        ) {
                            break;
                        }
                        continue;
                    }
                    let begun = node.maint.lock().expect("verrou").scrub.in_progress;
                    if !begun {
                        node.scrub_begin();
                        plan = None;
                    }
                    let step = node.scrub_step(
                        plan.get_or_insert_with(|| node.scrub_plan()),
                        STEP_CHUNKS,
                        &stop,
                    );
                    match step {
                        Step::More => {}
                        Step::Finished => {
                            plan = None;
                            node.scrub_finish();
                            // Regroupement des petits chunks (une fois la passe terminée).
                            if let Err(e) = node.pack_now(false) {
                                tracing::debug!("regroupement en packs: {e}");
                            }
                            // Rétention et plafond du cache: appliqués après chaque passe.
                            if node.retention_policy().is_active() {
                                if let Err(e) = node.gc_now(GcOptions::default()) {
                                    tracing::debug!("nettoyage automatique: {e}");
                                }
                            }
                        }
                        Step::Paused => {
                            drop(node);
                            if matches!(
                                rx.recv_timeout(idle),
                                Err(mpsc::RecvTimeoutError::Disconnected)
                            ) {
                                break;
                            }
                        }
                        Step::Stopped => break,
                    }
                }
            })
            .map(|_| ())
    }

    pub fn stop_maintenance(&self) {
        self.maint_stop.store(true, Ordering::SeqCst);
        self.maint_tx.lock().expect("verrou de l'entretien").take();
    }

    // ----- Regroupement en packs -------------------------------------------------------

    /// Regroupe les petits chunks en packs (stockage local et hébergé), compacte les packs trop
    /// morts, au rythme du budget disque. Avec `stats_only`, ne fait que mesurer.
    pub fn pack_now(&self, stats_only: bool) -> Result<PackInfo, NodeError> {
        let stop = AtomicBool::new(false);
        let mut info = PackInfo {
            stats_only,
            ..PackInfo::default()
        };
        let storage_err = |e: amana_storage::StorageError| {
            NodeError::Corrupted(format!("stockage de chunks: {e}"))
        };
        if !stats_only {
            let options = PackOptions::default();
            let mut stores: Vec<FsChunkStore> = vec![(*self.local_chunks).clone()];
            stores.extend(
                self.hosting
                    .all()
                    .into_iter()
                    .map(|(_, h)| h.chunks.clone()),
            );
            for store in stores {
                // Le budget disque paie chaque lecture; en pause, la passe s'arrête là.
                let report = store
                    .pack(&options, |bytes| self.budget.acquire(bytes, &stop).is_ok())
                    .map_err(storage_err)?;
                info.done.add(&report);
            }
        }
        info.local
            .add(&self.local_chunks.stats().map_err(storage_err)?);
        for (_, hosted) in self.hosting.all() {
            info.hosted
                .add(&hosted.chunks.stats().map_err(storage_err)?);
        }
        Ok(info)
    }

    // ----- Nettoyage des orphelins ----------------------------------------------------

    /// Supprime les chunks locaux que plus aucune version d'aucun de nos espaces ne référence.
    ///
    /// Garde-fous: l'**ensemble des espaces** doit pouvoir être parcouru en local (un seul échec
    /// abandonne tout, sans rien supprimer); les écritures sont suspendues pendant le calcul;
    /// un chunk récent n'est jamais supprimé (`grace`).
    pub fn gc_now(&self, options: GcOptions) -> Result<GcReport, NodeError> {
        if Handle::try_current().is_ok() {
            return Err(NodeError::Invalid(
                "nettoyage impossible depuis le runtime réseau".into(),
            ));
        }
        // Les hébergeurs sont interrogés AVANT le calcul des références: ainsi un chunk qu'ils
        // nous listent et qui n'est pas référencé *après* ne peut pas venir d'une écriture
        // arrivée entre-temps.
        let listings = if options.hosted {
            self.list_all_hosted()
        } else {
            Vec::new()
        };

        let _writers = self.write_guard();
        let me = self.identity.id();
        let spaces: Vec<_> = self.state().spaces.values().cloned().collect();
        // Lecture strictement locale: pas de repli réseau pendant le calcul.
        let local_library = Library::new(
            self.local_chunks.clone() as Arc<dyn ChunkStore>,
            self.heads.clone() as Arc<dyn amana_library::HeadStore>,
            self.clock.clone(),
            ChunkingConfig::default(),
        );
        let mut referenced: HashSet<ChunkId> = HashSet::new();
        let mut owned_referenced: HashSet<ChunkId> = HashSet::new();
        for space in &spaces {
            let owned = space.is_owned_by(&me);
            let ids = if owned {
                self.retained_chunks(&local_library, space, false)
            } else {
                // Un espace lu à la demande a un cache incomplet par nature.
                local_library.reachable_chunks_lenient(space, true)
            }
            .map_err(|e| {
                NodeError::Invalid(format!(
                    "nettoyage abandonné, rien n'a été supprimé: l'espace {} ne peut pas être \
                     parcouru en local ({e}). Lancez `amana verify --now` pour réparer.",
                    space.id().to_string()[..8].to_owned()
                ))
            })?;
            if owned {
                owned_referenced.extend(ids.iter().copied());
            }
            referenced.extend(ids);
        }

        let mut report = GcReport {
            dry_run: options.dry_run,
            at: now_secs(),
            referenced: referenced.len(),
            ..GcReport::default()
        };
        let now = SystemTime::now();
        let all_local = self
            .local_chunks
            .scan()
            .map_err(|e| NodeError::Corrupted(format!("stockage de chunks: {e}")))?;
        let old_enough = |info: &ChunkInfo| {
            info.modified
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age >= options.grace)
        };
        for info in &all_local {
            if referenced.contains(&info.id) {
                continue;
            }
            if !old_enough(info) {
                report.skipped_recent += 1;
                continue;
            }
            report.local_orphans += 1;
            report.local_bytes += info.size;
            if !options.dry_run {
                let _ = self.local_chunks.delete(&info.id);
            }
        }

        // Cache de lecture: ce qui n'est référencé que par des espaces d'autres membres. Au-delà
        // de la taille maximale, on évince les chunks utilisés le moins récemment (date de
        // modification, rafraîchie à chaque lecture ou envoi à un pair); ils se récupèrent chez le
        // propriétaire ou un hébergeur, vérifiés par leur hash.
        if let Some(cap) = self.retention_policy().cache_max_bytes {
            let mut cache: Vec<&ChunkInfo> = all_local
                .iter()
                .filter(|i| referenced.contains(&i.id) && !owned_referenced.contains(&i.id))
                .collect();
            let mut total: u64 = cache.iter().map(|i| i.size).sum();
            report.cache_bytes = total;
            cache.sort_by_key(|i| i.modified.unwrap_or(now));
            for info in cache {
                if total <= cap {
                    break;
                }
                if !old_enough(info) {
                    continue;
                }
                total -= info.size;
                report.cache_evicted += 1;
                report.cache_evicted_bytes += info.size;
                if !options.dry_run {
                    let _ = self.local_chunks.delete(&info.id);
                }
            }
        }

        for (host, ids) in listings {
            let orphans: Vec<ChunkId> = ids
                .iter()
                .filter(|id| !owned_referenced.contains(id))
                .copied()
                .collect();
            let mut entry = HostGc {
                host: host.label,
                listed: ids.len(),
                orphans: orphans.len(),
                dropped: 0,
                error: host.error,
            };
            if let (false, None, Some(peer), false) = (
                options.dry_run,
                &entry.error,
                &host.peer,
                orphans.is_empty(),
            ) {
                match self.drop_on_host(peer, &orphans) {
                    Ok(n) => entry.dropped = n,
                    Err(e) => entry.error = Some(e),
                }
            }
            report.hosts.push(entry);
        }

        self.local_chunks.flush();
        let mut file = self.maint.lock().expect("verrou de l'entretien");
        file.last_gc = Some(report.clone());
        self.save_maintenance(&file);
        Ok(report)
    }
}

/// Ce qu'un hébergeur nous a listé.
pub(crate) struct HostListing {
    pub(crate) label: String,
    pub(crate) peer: Option<amana_net::Peer>,
    pub(crate) error: Option<String>,
}

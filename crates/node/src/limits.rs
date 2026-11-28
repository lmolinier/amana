//! Limites de débit et plages horaires d'un nœud: persistance, application à chaud.

use std::{
    sync::{mpsc, Arc, Weak},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    config_file,
    schedule::{BandwidthPolicy, LimitSpec, RateSpec, Rule},
    Node, NodeError,
};

pub(crate) const LIMITS_FILE: &str = "limits.json";
/// Intervalle de réévaluation des plages horaires.
const RECHECK: Duration = Duration::from_secs(15);

/// Source du jour et de l'heure locaux: (jour, 0 = lundi; minute depuis minuit).
pub type TimeSource = Arc<dyn Fn() -> (u8, u16) + Send + Sync>;

pub(crate) fn system_local_time() -> TimeSource {
    use chrono::{Datelike, Timelike};
    Arc::new(|| {
        let now = chrono::Local::now();
        (
            now.weekday().num_days_from_monday() as u8,
            (now.hour() * 60 + now.minute()) as u16,
        )
    })
}

/// État des limites, pour l'affichage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitsInfo {
    pub policy: BandwidthPolicy,
    /// Limites en vigueur maintenant.
    pub effective: LimitSpec,
    /// Plage qui les impose (aucune: limites par défaut).
    pub active_rule: Option<String>,
    /// Octets de données envoyés / reçus depuis le démarrage du réseau.
    pub sent_bytes: u64,
    pub received_bytes: u64,
    /// Débit disque des tâches de fond (vérification, nettoyage).
    pub disk: crate::schedule::RateSpec,
}

impl Node {
    pub(crate) fn load_policy(dir: &std::path::Path) -> Result<BandwidthPolicy, NodeError> {
        let policy: BandwidthPolicy = config_file::load(dir, LIMITS_FILE)?;
        policy.validate()?;
        Ok(policy)
    }

    #[doc(hidden)]
    /// Relit la politique enregistrée sur disque (pour vérifier ce qui est réellement persisté).
    pub fn open_peek_policy(dir: &std::path::Path) -> BandwidthPolicy {
        Self::load_policy(dir).unwrap_or_default()
    }

    /// Remplace la source d'heure (les tests y mettent une horloge simulée).
    pub fn set_time_source(&self, source: TimeSource) {
        *self.time_source.lock().expect("verrou de l'heure") = source;
        self.apply_limits();
    }

    fn now_local(&self) -> (u8, u16) {
        let source = self.time_source.lock().expect("verrou de l'heure").clone();
        source()
    }

    pub fn limits_info(&self) -> LimitsInfo {
        let policy = self.policy.lock().expect("verrou de la politique").clone();
        let (weekday, minute) = self.now_local();
        let (effective, rule) = policy.effective_at(weekday, minute);
        let (sent_bytes, received_bytes) = self
            .net()
            .map(|n| {
                let b = n.network.bandwidth();
                (b.up.total(), b.down.total())
            })
            .unwrap_or((0, 0));
        LimitsInfo {
            effective,
            active_rule: rule.map(|r| r.name.clone()),
            policy,
            sent_bytes,
            received_bytes,
            disk: self.budget.rate(),
        }
    }

    /// Remplace la politique (validée, enregistrée, appliquée tout de suite).
    pub fn limits_set(&self, policy: BandwidthPolicy) -> Result<LimitsInfo, NodeError> {
        self.update_policy(|current| {
            *current = policy;
            Ok(())
        })
    }

    /// Modifie la politique **sous le verrou**: lecture, changement, validation, enregistrement et
    /// application forment un seul pas, sans qu'une autre modification puisse s'intercaler.
    fn update_policy(
        &self,
        change: impl FnOnce(&mut BandwidthPolicy) -> Result<(), NodeError>,
    ) -> Result<LimitsInfo, NodeError> {
        {
            let mut guard = self.policy.lock().expect("verrou de la politique");
            let mut next = guard.clone();
            change(&mut next)?;
            next.validate()?;
            config_file::save(self.dir(), LIMITS_FILE, &next)?;
            *guard = next;
        }
        self.apply_limits();
        Ok(self.limits_info())
    }

    /// Change les limites par défaut; ce qui n'est pas indiqué reste tel quel. Un sens remis à
    /// « illimité » n'est plus limité; si tout est illimité, il n'y a plus de limite par défaut.
    pub fn limits_set_defaults(
        &self,
        up: Option<RateSpec>,
        down: Option<RateSpec>,
        disk: Option<RateSpec>,
    ) -> Result<LimitsInfo, NodeError> {
        if up.is_none() && down.is_none() && disk.is_none() {
            return Err(NodeError::Invalid(
                "indiquez au moins un débit (envoi, réception ou disque)".into(),
            ));
        }
        self.update_policy(|policy| {
            let mut default = policy.default.unwrap_or(LimitSpec::UNLIMITED);
            if let Some(up) = up {
                default.up = up;
            }
            if let Some(down) = down {
                default.down = down;
            }
            policy.default = (default != LimitSpec::UNLIMITED).then_some(default);
            if disk.is_some() {
                policy.disk = disk;
            }
            Ok(())
        })
    }

    /// Ajoute une plage horaire en dernier (la première qui correspond gagne).
    pub fn limits_add_rule(&self, rule: Rule) -> Result<LimitsInfo, NodeError> {
        self.update_policy(|policy| {
            policy.rules.push(rule);
            Ok(())
        })
    }

    /// Supprime une plage par son nom (sans tenir compte de la casse).
    pub fn limits_remove_rule(&self, name: &str) -> Result<LimitsInfo, NodeError> {
        self.update_policy(|policy| {
            let before = policy.rules.len();
            policy.rules.retain(|r| !r.name.eq_ignore_ascii_case(name));
            if policy.rules.len() == before {
                return Err(NodeError::Invalid(format!(
                    "aucune plage nommée « {name} »"
                )));
            }
            Ok(())
        })
    }

    /// Supprime toutes les limites et plages.
    pub fn limits_clear(&self) -> Result<LimitsInfo, NodeError> {
        self.update_policy(|policy| {
            *policy = BandwidthPolicy::default();
            Ok(())
        })
    }

    /// Applique maintenant les limites enregistrées (au démarrage du daemon).
    pub fn apply_limits_now(&self) {
        self.apply_limits();
    }

    /// Calcule les limites en vigueur à l'heure locale et les applique au réseau.
    pub(crate) fn apply_limits(&self) {
        let disk = Node::disk_rate_from(&self.policy.lock().expect("verrou de la politique"));
        self.budget.set(disk);
        // Réveille l'entretien: une pause levée reprend tout de suite, pas à la prochaine échéance.
        if let Some(tx) = self
            .maint_tx
            .lock()
            .expect("verrou de l'entretien")
            .as_ref()
        {
            let _ = tx.send(());
        }
        let Some(net) = self.net() else { return };
        let (weekday, minute) = self.now_local();
        let effective = self
            .policy
            .lock()
            .expect("verrou de la politique")
            .effective_at(weekday, minute)
            .0;
        net.network.bandwidth().set(effective.into());
    }

    /// Les deux sens sont suspendus: inutile de tenter une synchronisation.
    pub(crate) fn transfers_closed(&self) -> bool {
        self.net().is_some_and(|n| {
            let b = n.network.bandwidth();
            b.up.is_paused() && b.down.is_paused()
        })
    }

    /// Réévalue les plages périodiquement, jusqu'à l'arrêt du réseau (émetteur détruit).
    pub(crate) fn spawn_limits_clock(
        weak: Weak<Node>,
        wake: mpsc::Receiver<()>,
    ) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("amana-limits".into())
            .spawn(move || {
                while !matches!(
                    wake.recv_timeout(RECHECK),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                ) {
                    let Some(node) = weak.upgrade() else { break };
                    node.apply_limits();
                }
            })
            .map(|_| ())
    }
}

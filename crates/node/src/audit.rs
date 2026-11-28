//! Audit des hébergeurs: vérifier qu'ils détiennent vraiment nos données, et réparer sinon.
//!
//! Un hébergeur qui répond « oui » à `HaveChunks` ne prouve rien: il peut avoir perdu le
//! fichier depuis. L'audit tire au hasard des chunks de nos espaces et défie l'hébergeur de
//! prouver qu'il détient une fenêtre de leurs octets (hash à clé d'un nonce neuf, voir
//! `amana_net::challenge_proof`). Le propriétaire a les chunks en local et peut donc recalculer
//! la bonne réponse. Ce qui manque est renvoyé tout de suite.

use std::{collections::HashSet, sync::Arc, time::Duration};

use amana_crypto::random_bytes;
use amana_identity::MemberId;
use amana_library::Space;
use amana_net::{challenge_proof, challenge_window, ErrorKind, NetError, Peer};
use amana_storage::{ChunkId, ChunkStore};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;

use crate::{
    netnode::{choose_hosts, is_transient, NetState},
    Node, NodeError,
};

/// Chunks défiés par hébergeur et par espace, par défaut.
pub const DEFAULT_AUDIT_SAMPLE: usize = 16;
/// Un hébergeur pris en défaut à autant d'audits de suite n'est plus choisi qu'en dernier recours.
const STRIKES_BEFORE_DEMOTION: u32 = 2;
/// Un défi fait lire le chunk entier à l'hébergeur: on lui laisse le temps.
const CHALLENGE_TIMEOUT: Duration = Duration::from_secs(60);

/// Résultat de l'audit d'un hébergeur pour un espace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostAudit {
    pub host: String,
    pub space: String,
    pub challenged: usize,
    pub ok: usize,
    /// L'hébergeur n'a plus le chunk (ou l'a perdu, altéré, puis supprimé).
    pub missing: usize,
    /// L'hébergeur répond, mais pas par la bonne preuve.
    pub corrupt: usize,
    /// Défaillances corrigées par un nouvel envoi, constaté par un second défi.
    pub repaired: usize,
    /// Chunks que nous n'avons plus en local: impossible de vérifier.
    pub unverifiable: usize,
    pub error: Option<String>,
}

impl HostAudit {
    fn failures(&self) -> usize {
        self.missing + self.corrupt
    }
    /// L'hébergeur a pleinement répondu (sans panne réseau) et rien ne reste défaillant.
    pub fn healthy(&self) -> bool {
        self.error.is_none() && self.failures() == self.repaired
    }
}

/// Combien d'hébergeurs fiables détiennent un espace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceCopies {
    pub space: String,
    /// Hébergeurs dont l'audit est sain.
    pub copies: usize,
    pub wanted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditReport {
    pub hosts: Vec<HostAudit>,
    pub spaces: Vec<SpaceCopies>,
    /// Hébergeurs rétrogradés pour défaillances répétées.
    pub demoted: Vec<String>,
}

fn random_index(n: usize) -> usize {
    (u64::from_le_bytes(random_bytes::<8>()) % n as u64) as usize
}

fn random_unit() -> f64 {
    (u64::from_le_bytes(random_bytes::<8>()) >> 11) as f64 / (1u64 << 53) as f64
}

/// `sample` éléments distincts tirés au hasard (tous si `sample` ≥ `ids.len()`).
fn pick_sample(mut ids: Vec<ChunkId>, sample: usize) -> Vec<ChunkId> {
    if ids.len() <= sample {
        return ids;
    }
    for i in 0..sample {
        let j = i + random_index(ids.len() - i);
        ids.swap(i, j);
    }
    ids.truncate(sample);
    ids
}

enum Verdict {
    Ok,
    Missing,
    Corrupt,
    Unverifiable,
}

impl Node {
    /// Hébergeurs rétrogradés (défaillances répétées).
    pub(crate) fn unreliable_hosts(&self) -> HashSet<MemberId> {
        self.host_strikes
            .lock()
            .expect("verrou des défaillances")
            .iter()
            .filter(|(_, strikes)| **strikes >= STRIKES_BEFORE_DEMOTION)
            .map(|(member, _)| *member)
            .collect()
    }

    /// Audite maintenant les hébergeurs de tous nos espaces, et répare ce qui manque.
    pub fn audit_now(&self, sample: usize) -> Result<AuditReport, NodeError> {
        let net = self.net().ok_or_else(|| {
            NodeError::Invalid("le réseau n'est pas démarré (lancez amanad)".into())
        })?;
        if Handle::try_current().is_ok() {
            return Err(NodeError::Invalid(
                "audit impossible depuis le runtime réseau".into(),
            ));
        }
        net.handle().block_on(self.audit_async(&net, sample.max(1)))
    }

    async fn audit_async(
        &self,
        net: &Arc<NetState>,
        sample: usize,
    ) -> Result<AuditReport, NodeError> {
        let mut report = AuditReport::default();
        let (peers, _) = self.connect_known_pub(net).await;
        let me = self.identity.id();
        let owned: Vec<Space> = self
            .state()
            .spaces
            .values()
            .filter(|s| s.is_owned_by(&me))
            .cloned()
            .collect();
        let factor = self
            .replication_factor
            .load(std::sync::atomic::Ordering::SeqCst);
        for space in &owned {
            let ids =
                tokio::task::block_in_place(|| self.retained_chunks(&self.library, space, false))?;
            let hosts: Vec<Peer> =
                choose_hosts(&space.id(), &peers, factor, &self.unreliable_hosts())
                    .into_iter()
                    .cloned()
                    .collect();
            let mut healthy = 0;
            for host in hosts {
                let member = host.access().member;
                let mut audit = self.audit_host(net, space, &host, &ids, sample).await;
                audit.host = member.short();
                self.record_audit(&member, &audit, &mut report);
                if audit.healthy() {
                    healthy += 1;
                }
                report.hosts.push(audit);
            }
            report.spaces.push(SpaceCopies {
                space: space.id().to_string()[..8].to_string(),
                copies: healthy,
                wanted: factor,
            });
        }
        Ok(report)
    }

    /// Compte les défaillances consécutives: un audit sain les efface, une panne réseau n'y
    /// change rien (ce n'est pas la faute de l'hébergeur).
    fn record_audit(&self, member: &MemberId, audit: &HostAudit, report: &mut AuditReport) {
        let mut strikes = self.host_strikes.lock().expect("verrou des défaillances");
        if audit.error.is_some() && audit.failures() == 0 {
            return;
        }
        if audit.failures() > 0 {
            let n = strikes.entry(*member).or_insert(0);
            *n += 1;
            if *n >= STRIKES_BEFORE_DEMOTION {
                report.demoted.push(member.short());
            }
        } else {
            strikes.remove(member);
        }
    }

    async fn audit_host(
        &self,
        net: &Arc<NetState>,
        space: &Space,
        host: &Peer,
        ids: &[ChunkId],
        sample: usize,
    ) -> HostAudit {
        let mut audit = HostAudit {
            space: space.id().to_string()[..8].to_string(),
            ..HostAudit::default()
        };
        let mut failed: Vec<ChunkId> = Vec::new();
        for id in pick_sample(ids.to_vec(), sample) {
            match self.challenge_one(host, id).await {
                Ok(Verdict::Ok) => {
                    audit.challenged += 1;
                    audit.ok += 1;
                }
                Ok(Verdict::Missing) => {
                    audit.challenged += 1;
                    audit.missing += 1;
                    failed.push(id);
                }
                Ok(Verdict::Corrupt) => {
                    audit.challenged += 1;
                    audit.corrupt += 1;
                    failed.push(id);
                }
                Ok(Verdict::Unverifiable) => audit.unverifiable += 1,
                Err(e) => {
                    audit.error = Some(e.to_string());
                    break;
                }
            }
        }
        if failed.is_empty() || audit.error.is_some() {
            return audit;
        }

        // Réparation: on oublie « cet hébergeur a tout » et on renvoie ce qui lui manque.
        self.replicated
            .lock()
            .expect("verrou")
            .remove(&(host.device(), space.id()));
        let known = tokio::sync::OnceCell::new_with(Some(ids.to_vec()));
        if let Err(e) = self.replicate_pub(net, space, host.clone(), &known).await {
            audit.error = Some(format!("réparation: {e}"));
            return audit;
        }
        // Constat: on défie de nouveau les chunks qui avaient échoué.
        for id in failed {
            if let Ok(Verdict::Ok) = self.challenge_one(host, id).await {
                audit.repaired += 1;
            }
        }
        audit
    }

    async fn challenge_one(&self, host: &Peer, id: ChunkId) -> Result<Verdict, NetError> {
        let Ok(local) = self.local_chunks.get(&id) else {
            return Ok(Verdict::Unverifiable);
        };
        let (offset, len) = challenge_window(local.len() as u64, random_unit());
        if len == 0 {
            return Ok(Verdict::Unverifiable);
        }
        let nonce = random_bytes::<32>();
        let expected = challenge_proof(
            &nonce,
            &id,
            offset,
            &local[offset as usize..offset as usize + len as usize],
        );
        let answer =
            tokio::time::timeout(CHALLENGE_TIMEOUT, host.challenge(id, nonce, offset, len))
                .await
                .map_err(|_| NetError::Timeout)?;
        match answer {
            Ok(Some(proof)) if proof.ct_eq(&expected) => Ok(Verdict::Ok),
            Ok(Some(_)) => Ok(Verdict::Corrupt),
            Ok(None) => Ok(Verdict::Missing),
            // « Fenêtre hors du chunk »: l'hébergeur détient autre chose que ce chunk.
            Err(NetError::Remote {
                kind: ErrorKind::Invalid,
                ..
            }) => Ok(Verdict::Corrupt),
            Err(e) if is_transient(&e) => Err(e),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_is_distinct_and_bounded() {
        let ids: Vec<ChunkId> = (0..100u32).map(|i| ChunkId::of(&i.to_le_bytes())).collect();
        let s = pick_sample(ids.clone(), 16);
        assert_eq!(s.len(), 16);
        let distinct: HashSet<_> = s.iter().collect();
        assert_eq!(distinct.len(), 16);
        assert!(s.iter().all(|id| ids.contains(id)));
        assert_eq!(pick_sample(ids.clone(), 500).len(), 100);
        assert!(pick_sample(Vec::new(), 4).is_empty());
        // Deux tirages successifs diffèrent presque sûrement (aléa réel).
        assert_ne!(pick_sample(ids.clone(), 16), pick_sample(ids, 16));
    }

    #[test]
    fn host_audit_health() {
        let mut a = HostAudit {
            challenged: 5,
            ok: 3,
            missing: 2,
            repaired: 2,
            ..HostAudit::default()
        };
        assert!(a.healthy());
        a.repaired = 1;
        assert!(!a.healthy());
        a.repaired = 2;
        a.error = Some("coupure".into());
        assert!(!a.healthy());
    }
}

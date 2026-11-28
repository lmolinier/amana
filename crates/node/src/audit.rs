//! Host audit: verify that hosts really hold our data, and repair otherwise.
//!
//! A host that answers "yes" to `HaveChunks` proves nothing: it may have lost the
//! file since. The audit randomly picks chunks of our spaces and challenges the host to
//! prove it holds a window of their bytes (hash keyed by a fresh nonce, see
//! `amana_net::challenge_proof`). The owner has the chunks locally and can therefore recompute
//! the right answer. Anything missing is sent again right away.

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

/// Chunks challenged per host and per space, by default.
pub const DEFAULT_AUDIT_SAMPLE: usize = 16;
/// A host caught failing this many audits in a row is only chosen as a last resort.
const STRIKES_BEFORE_DEMOTION: u32 = 2;
/// A challenge makes the host read the whole chunk: we give it time.
const CHALLENGE_TIMEOUT: Duration = Duration::from_secs(60);

/// Result of auditing a host for one space.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostAudit {
    pub host: String,
    pub space: String,
    pub challenged: usize,
    pub ok: usize,
    /// The host no longer has the chunk (or lost it, altered it, then deleted it).
    pub missing: usize,
    /// The host answers, but not with the right proof.
    pub corrupt: usize,
    /// Failures fixed by a new upload, confirmed by a second challenge.
    pub repaired: usize,
    /// Chunks we no longer have locally: impossible to verify.
    pub unverifiable: usize,
    pub error: Option<String>,
}

impl HostAudit {
    fn failures(&self) -> usize {
        self.missing + self.corrupt
    }
    /// The host fully answered (no network failure) and nothing remains failing.
    pub fn healthy(&self) -> bool {
        self.error.is_none() && self.failures() == self.repaired
    }
}

/// How many reliable hosts hold a space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceCopies {
    pub space: String,
    /// Hosts whose audit is healthy.
    pub copies: usize,
    pub wanted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditReport {
    pub hosts: Vec<HostAudit>,
    pub spaces: Vec<SpaceCopies>,
    /// Hosts demoted for repeated failures.
    pub demoted: Vec<String>,
}

fn random_index(n: usize) -> usize {
    (u64::from_le_bytes(random_bytes::<8>()) % n as u64) as usize
}

fn random_unit() -> f64 {
    (u64::from_le_bytes(random_bytes::<8>()) >> 11) as f64 / (1u64 << 53) as f64
}

/// `sample` distinct items drawn at random (all of them if `sample` >= `ids.len()`).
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
    /// Hosts demoted (repeated failures).
    pub(crate) fn unreliable_hosts(&self) -> HashSet<MemberId> {
        self.host_strikes
            .lock()
            .expect("failures lock")
            .iter()
            .filter(|(_, strikes)| **strikes >= STRIKES_BEFORE_DEMOTION)
            .map(|(member, _)| *member)
            .collect()
    }

    /// Audits the hosts of all our spaces now, and repairs whatever is missing.
    pub fn audit_now(&self, sample: usize) -> Result<AuditReport, NodeError> {
        let net = self
            .net()
            .ok_or_else(|| NodeError::Invalid("the network is not started (run amanad)".into()))?;
        if Handle::try_current().is_ok() {
            return Err(NodeError::Invalid(
                "audit impossible from the network runtime".into(),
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

    /// Counts consecutive failures: a healthy audit clears them, a network outage does not
    /// change them (it is not the host's fault).
    fn record_audit(&self, member: &MemberId, audit: &HostAudit, report: &mut AuditReport) {
        let mut strikes = self.host_strikes.lock().expect("failures lock");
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

        // Repair: forget "this host has everything" and resend what it is missing.
        self.replicated
            .lock()
            .expect("lock")
            .remove(&(host.device(), space.id()));
        let known = tokio::sync::OnceCell::new_with(Some(ids.to_vec()));
        if let Err(e) = self.replicate_pub(net, space, host.clone(), &known).await {
            audit.error = Some(format!("repair: {e}"));
            return audit;
        }
        // Verification: challenge again the chunks that had failed.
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
            // "Window outside the chunk": the host holds something other than this chunk.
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
        // Two successive draws almost surely differ (real randomness).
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
        a.error = Some("outage".into());
        assert!(!a.healthy());
    }
}

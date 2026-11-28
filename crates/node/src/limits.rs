//! Rate limits and time windows of a node: persistence, live application.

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
/// Re-evaluation interval of the time windows.
const RECHECK: Duration = Duration::from_secs(15);

/// Source of the local day and time: (day, 0 = Monday; minute since midnight).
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

/// State of the limits, for display.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitsInfo {
    pub policy: BandwidthPolicy,
    /// Limits in force right now.
    pub effective: LimitSpec,
    /// Window that imposes them (none: default limits).
    pub active_rule: Option<String>,
    /// Bytes of data sent / received since the network started.
    pub sent_bytes: u64,
    pub received_bytes: u64,
    /// Disk rate of background tasks (integrity check, garbage collection).
    pub disk: crate::schedule::RateSpec,
}

impl Node {
    pub(crate) fn load_policy(dir: &std::path::Path) -> Result<BandwidthPolicy, NodeError> {
        let policy: BandwidthPolicy = config_file::load(dir, LIMITS_FILE)?;
        policy.validate()?;
        Ok(policy)
    }

    #[doc(hidden)]
    /// Re-reads the policy saved on disk (to check what is actually persisted).
    pub fn open_peek_policy(dir: &std::path::Path) -> BandwidthPolicy {
        Self::load_policy(dir).unwrap_or_default()
    }

    /// Replaces the time source (tests plug in a simulated clock).
    pub fn set_time_source(&self, source: TimeSource) {
        *self.time_source.lock().expect("time lock") = source;
        self.apply_limits();
    }

    fn now_local(&self) -> (u8, u16) {
        let source = self.time_source.lock().expect("time lock").clone();
        source()
    }

    pub fn limits_info(&self) -> LimitsInfo {
        let policy = self.policy.lock().expect("policy lock").clone();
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

    /// Replaces the policy (validated, saved, applied immediately).
    pub fn limits_set(&self, policy: BandwidthPolicy) -> Result<LimitsInfo, NodeError> {
        self.update_policy(|current| {
            *current = policy;
            Ok(())
        })
    }

    /// Modifies the policy **under the lock**: reading, changing, validating, saving and
    /// applying form a single step, so no other change can slip in between.
    fn update_policy(
        &self,
        change: impl FnOnce(&mut BandwidthPolicy) -> Result<(), NodeError>,
    ) -> Result<LimitsInfo, NodeError> {
        {
            let mut guard = self.policy.lock().expect("policy lock");
            let mut next = guard.clone();
            change(&mut next)?;
            next.validate()?;
            config_file::save(self.dir(), LIMITS_FILE, &next)?;
            *guard = next;
        }
        self.apply_limits();
        Ok(self.limits_info())
    }

    /// Changes the default limits; anything not specified stays as is. A direction reset to
    /// "unlimited" is no longer limited; if everything is unlimited, there is no default limit anymore.
    pub fn limits_set_defaults(
        &self,
        up: Option<RateSpec>,
        down: Option<RateSpec>,
        disk: Option<RateSpec>,
    ) -> Result<LimitsInfo, NodeError> {
        if up.is_none() && down.is_none() && disk.is_none() {
            return Err(NodeError::Invalid(
                "specify at least one rate (upload, download or disk)".into(),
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

    /// Adds a time window last (the first one that matches wins).
    pub fn limits_add_rule(&self, rule: Rule) -> Result<LimitsInfo, NodeError> {
        self.update_policy(|policy| {
            policy.rules.push(rule);
            Ok(())
        })
    }

    /// Removes a window by name (case-insensitive).
    pub fn limits_remove_rule(&self, name: &str) -> Result<LimitsInfo, NodeError> {
        self.update_policy(|policy| {
            let before = policy.rules.len();
            policy.rules.retain(|r| !r.name.eq_ignore_ascii_case(name));
            if policy.rules.len() == before {
                return Err(NodeError::Invalid(format!("no window named \"{name}\"")));
            }
            Ok(())
        })
    }

    /// Removes all limits and windows.
    pub fn limits_clear(&self) -> Result<LimitsInfo, NodeError> {
        self.update_policy(|policy| {
            *policy = BandwidthPolicy::default();
            Ok(())
        })
    }

    /// Applies the saved limits now (at daemon startup).
    pub fn apply_limits_now(&self) {
        self.apply_limits();
    }

    /// Computes the limits in force at the local time and applies them to the network.
    pub(crate) fn apply_limits(&self) {
        let disk = Node::disk_rate_from(&self.policy.lock().expect("policy lock"));
        self.budget.set(disk);
        // Wakes up maintenance: a lifted pause resumes right away, not at the next deadline.
        if let Some(tx) = self.maint_tx.lock().expect("maintenance lock").as_ref() {
            let _ = tx.send(());
        }
        let Some(net) = self.net() else { return };
        let (weekday, minute) = self.now_local();
        let effective = self
            .policy
            .lock()
            .expect("policy lock")
            .effective_at(weekday, minute)
            .0;
        net.network.bandwidth().set(effective.into());
    }

    /// Both directions are suspended: no point attempting a synchronization.
    pub(crate) fn transfers_closed(&self) -> bool {
        self.net().is_some_and(|n| {
            let b = n.network.bandwidth();
            b.up.is_paused() && b.down.is_paused()
        })
    }

    /// Re-evaluates the windows periodically, until the network stops (sender dropped).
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

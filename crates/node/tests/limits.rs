//! Rate limits and time windows at the node level.

mod support;

use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use support::*;

use amana_node::{
    schedule::{self, BandwidthPolicy, LimitSpec, RateSpec, Rule},
    KdfParams, Node,
};
use tokio::runtime::Runtime;

/// Simulated time: (day, minute), mutable.
fn fake_clock(day: u8, minute: u16) -> (Arc<AtomicU32>, amana_node::TimeSource) {
    let cell = Arc::new(AtomicU32::new(day as u32 * 10_000 + minute as u32));
    let c = cell.clone();
    let source: amana_node::TimeSource = Arc::new(move || {
        let v = c.load(Ordering::SeqCst);
        ((v / 10_000) as u8, (v % 10_000) as u16)
    });
    (cell, source)
}

fn set_time(cell: &AtomicU32, day: u8, minute: u16) {
    cell.store(day as u32 * 10_000 + minute as u32, Ordering::SeqCst);
}

fn rule(name: &str, days: &str, from: &str, to: &str, limits: LimitSpec) -> Rule {
    Rule {
        name: name.into(),
        days: schedule::parse_days(days).unwrap(),
        from: schedule::parse_time(from).unwrap(),
        to: schedule::parse_time(to).unwrap(),
        limits,
    }
}

fn up_only(rate: RateSpec) -> LimitSpec {
    LimitSpec {
        up: rate,
        down: RateSpec::Unlimited,
    }
}

#[test]
fn policy_persists_across_restarts_and_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let policy = BandwidthPolicy {
        disk: None,
        default: Some(up_only(RateSpec::Limited {
            bytes_per_sec: 1 << 20,
        })),
        rules: vec![rule("night", "all", "23:00", "06:00", LimitSpec::PAUSED)],
    };
    {
        let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
        assert_eq!(node.limits_info().policy, BandwidthPolicy::default());
        node.limits_set(policy.clone()).unwrap();
    }
    let node = Node::open(dir.path(), PASS).unwrap();
    assert_eq!(node.limits_info().policy, policy);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join("state/limits.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "limits.json readable by others: {mode:o}");
    }

    // A hand-edited file is rejected, not ignored.
    drop(node);
    std::fs::write(dir.path().join("state/limits.json"), b"{ not json").unwrap();
    assert!(Node::open(dir.path(), PASS).is_err());
}

#[test]
fn invalid_policy_is_rejected_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let good = BandwidthPolicy {
        disk: None,
        default: Some(up_only(RateSpec::Paused)),
        rules: vec![],
    };
    node.limits_set(good.clone()).unwrap();
    let mut bad = good.clone();
    bad.rules.push(Rule {
        name: "x".into(),
        days: 1,
        from: 600,
        to: 600,
        limits: LimitSpec::PAUSED,
    });
    assert!(node.limits_set(bad).is_err());
    assert_eq!(node.limits_info().policy, good, "the old policy remains");
    assert_eq!(
        Node::open_peek_policy(dir.path()),
        good,
        "and the file did not change"
    );
}

#[test]
fn schedule_switches_effective_limits_with_the_clock() {
    let rt = Runtime::new().unwrap();
    let m = Member::new(&rt);
    let (cell, source) = fake_clock(1, 10 * 60); // Tuesday 10:00
    let slow = up_only(RateSpec::Limited {
        bytes_per_sec: 100 << 10,
    });
    m.node
        .limits_set(BandwidthPolicy {
            disk: None,
            default: None,
            rules: vec![
                rule("office", "mon-fri", "08:00", "18:00", slow),
                rule("night", "all", "22:00", "06:00", LimitSpec::PAUSED),
            ],
        })
        .unwrap();
    m.node.set_time_source(source);

    let info = m.node.limits_info();
    assert_eq!(info.active_rule.as_deref(), Some("office"));
    assert_eq!(info.effective, slow);

    set_time(&cell, 1, 20 * 60); // 20:00: no window
    m.node.set_time_source({
        let c = cell.clone();
        Arc::new(move || {
            let v = c.load(Ordering::SeqCst);
            ((v / 10_000) as u8, (v % 10_000) as u16)
        })
    });
    let info = m.node.limits_info();
    assert_eq!(info.active_rule, None);
    assert_eq!(info.effective, LimitSpec::UNLIMITED);

    set_time(&cell, 2, 2 * 60); // Wednesday 02:00: the night from Tuesday to Wednesday
    let info = m.node.limits_info();
    assert_eq!(info.active_rule.as_deref(), Some("night"));
    assert_eq!(info.effective, LimitSpec::PAUSED);
}

fn family(rt: &Runtime) -> (Member, Member) {
    let alice = Member::new(rt);
    let bob = Member::new(rt);
    alice.node.found_community("Family").unwrap();
    let invite = alice.node.community_invite("Family", 3600).unwrap();
    let started = bob.node.community_join(&invite.token).unwrap();
    let fp = bob.node.identity_info().unwrap().fingerprint;
    let welcome = alice
        .node
        .community_admit("Family", &started.token, &fp)
        .unwrap();
    bob.node.community_accept(&welcome.token).unwrap();
    alice.node.create_space("docs").unwrap();
    let grant = alice
        .node
        .share_space(
            "docs",
            &bob.node.identity_info().unwrap().member_token,
            false,
        )
        .unwrap();
    bob.node.accept_grant(&grant.token, Some("docs")).unwrap();
    bob.node
        .peer_add(&alice.node.net_info().unwrap().ticket)
        .unwrap();
    (alice, bob)
}

fn random_bytes(len: usize) -> Vec<u8> {
    let mut state = 0x9E3779B97F4A7C15u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// End to end: the "pause" window closes transfers, the end of the window reopens them
/// without a restart, and a slow window really bounds the throughput.
#[test]
fn scheduled_pause_and_slow_window_shape_real_transfers() {
    let rt = Runtime::new().unwrap();
    let (alice, bob) = family(&rt);
    let file = random_bytes(1_500_000);
    alice
        .node
        .add_file("docs", "big.bin", file.as_slice())
        .unwrap();

    let (cell, source) = fake_clock(2, 23 * 60); // Wednesday 23:00
    alice
        .node
        .limits_set(BandwidthPolicy {
            disk: None,
            default: None,
            rules: vec![
                rule("night", "all", "22:00", "06:00", LimitSpec::PAUSED),
                rule(
                    "evening",
                    "all",
                    "06:00",
                    "22:00",
                    up_only(RateSpec::Limited {
                        bytes_per_sec: 512 << 10,
                    }),
                ),
            ],
        })
        .unwrap();
    alice.node.set_time_source(source);
    assert_eq!(
        alice.node.limits_info().active_rule.as_deref(),
        Some("night")
    );

    // During the night, Alice no longer serves data.
    let mut out = Vec::new();
    assert!(
        bob.node.read_file("docs", "big.bin", &mut out).is_err(),
        "read possible during the pause"
    );

    // 06:00: the slow window starts. 1.5 MiB at 512 KiB/s: at least ~2.5 s.
    set_time(&cell, 3, 6 * 60);
    alice.node.set_time_source({
        let c = cell.clone();
        Arc::new(move || {
            let v = c.load(Ordering::SeqCst);
            ((v / 10_000) as u8, (v % 10_000) as u16)
        })
    });
    assert_eq!(
        alice.node.limits_info().active_rule.as_deref(),
        Some("evening")
    );
    let start = Instant::now();
    let mut out = Vec::new();
    bob.node.read_file("docs", "big.bin", &mut out).unwrap();
    let took = start.elapsed();
    assert_eq!(out, file);
    assert!(
        took > Duration::from_millis(2300),
        "1.5 MiB at 512 KiB/s in {took:?}: the limit is not applied"
    );
    assert!(took < Duration::from_secs(20), "{took:?}");
    let info = alice.node.limits_info();
    assert!(info.sent_bytes >= file.len() as u64, "{}", info.sent_bytes);
}

#[test]
fn partial_updates_keep_what_is_not_mentioned() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let k = |n: u64| RateSpec::Limited {
        bytes_per_sec: n << 10,
    };

    assert!(node.limits_set_defaults(None, None, None).is_err());
    node.limits_set_defaults(Some(k(500)), Some(k(5000)), None)
        .unwrap();
    // Only the upload changes: the download stays.
    let i = node.limits_set_defaults(Some(k(100)), None, None).unwrap();
    assert_eq!(i.policy.default.unwrap().up, k(100));
    assert_eq!(i.policy.default.unwrap().down, k(5000));
    // The disk is set separately.
    let i = node.limits_set_defaults(None, None, Some(k(2048))).unwrap();
    assert_eq!(i.disk, k(2048));
    assert_eq!(i.policy.default.unwrap().up, k(100));
    // Resetting everything to "unlimited" removes the default limit.
    let i = node
        .limits_set_defaults(Some(RateSpec::Unlimited), Some(RateSpec::Unlimited), None)
        .unwrap();
    assert!(i.policy.default.is_none());
    assert_eq!(i.disk, k(2048), "the disk did not move");
    // An invalid value is rejected without changing anything.
    assert!(node
        .limits_set_defaults(Some(RateSpec::Limited { bytes_per_sec: 0 }), None, None)
        .is_err());
    assert_eq!(node.limits_info().disk, k(2048));
}

#[test]
fn rules_are_added_and_removed_by_name_and_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    node.limits_add_rule(rule(
        "office",
        "mon-fri",
        "08:00",
        "18:00",
        LimitSpec::PAUSED,
    ))
    .unwrap();
    node.limits_add_rule(rule("night", "all", "23:00", "06:00", LimitSpec::PAUSED))
        .unwrap();
    // Two windows with the same name, or an invalid one: rejected, and nothing changes.
    assert!(node
        .limits_add_rule(rule("OFFICE", "sat", "09:00", "10:00", LimitSpec::PAUSED))
        .is_err());
    assert!(node
        .limits_add_rule(rule("x", "sat", "09:00", "09:00", LimitSpec::PAUSED))
        .is_err());
    assert_eq!(node.limits_info().policy.rules.len(), 2);

    assert!(node.limits_remove_rule("unknown").is_err());
    let i = node.limits_remove_rule("Office").unwrap();
    assert_eq!(i.policy.rules.len(), 1);
    assert_eq!(i.policy.rules[0].name, "night");
    let i = node.limits_clear().unwrap();
    assert!(i.policy.rules.is_empty() && i.policy.default.is_none());
    // Everything is persisted.
    drop(node);
    let node = Node::open(dir.path(), PASS).unwrap();
    assert!(node.limits_info().policy.rules.is_empty());
}

#[test]
fn concurrent_edits_never_lose_an_update() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(dir.path(), PASS, KdfParams::INSECURE_FAST).unwrap();
    let node = Arc::new(node);
    let threads: Vec<_> = (0..12)
        .map(|i| {
            let node = node.clone();
            std::thread::spawn(move || {
                node.limits_add_rule(rule(
                    &format!("window{i}"),
                    "all",
                    &format!("{:02}:00", i),
                    &format!("{:02}:30", i),
                    LimitSpec::PAUSED,
                ))
                .unwrap();
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let policy = node.limits_info().policy;
    assert_eq!(policy.rules.len(), 12, "every addition is kept");
    assert_eq!(
        Node::open_peek_policy(dir.path()).rules.len(),
        12,
        "and persisted"
    );
}

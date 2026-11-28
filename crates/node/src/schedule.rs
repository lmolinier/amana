//! Rate policy: default limits and time windows.
//!
//! Pure logic (no access to the clock or the network): given a day and a minute,
//! it answers with the limits in force. The first rule whose window contains the instant
//! wins; otherwise the default limits apply.

use serde::{Deserialize, Serialize};

use crate::NodeError;

/// Rate for one direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RateSpec {
    Unlimited,
    /// Bytes per second (non-zero).
    Limited {
        bytes_per_sec: u64,
    },
    /// No more data transfer.
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitSpec {
    pub up: RateSpec,
    pub down: RateSpec,
}

impl LimitSpec {
    pub const UNLIMITED: LimitSpec = LimitSpec {
        up: RateSpec::Unlimited,
        down: RateSpec::Unlimited,
    };
    pub const PAUSED: LimitSpec = LimitSpec {
        up: RateSpec::Paused,
        down: RateSpec::Paused,
    };
}

impl From<RateSpec> for amana_net::Rate {
    fn from(r: RateSpec) -> Self {
        match r {
            RateSpec::Unlimited => amana_net::Rate::Unlimited,
            RateSpec::Limited { bytes_per_sec } => amana_net::Rate::Limited(bytes_per_sec),
            RateSpec::Paused => amana_net::Rate::Paused,
        }
    }
}

impl From<LimitSpec> for amana_net::Limits {
    fn from(l: LimitSpec) -> Self {
        amana_net::Limits {
            up: l.up.into(),
            down: l.down.into(),
        }
    }
}

/// A weekly time window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub name: String,
    /// Days on which the window **starts**: bit 0 = Monday ... bit 6 = Sunday.
    pub days: u8,
    /// Start, in minutes since midnight (0–1439), local time.
    pub from: u16,
    /// End, exclusive, in minutes since midnight (1–1440). Smaller than `from`: the window crosses
    /// midnight and ends the next day.
    pub to: u16,
    pub limits: LimitSpec,
}

pub const ALL_DAYS: u8 = 0b0111_1111;
pub const MAX_RULES: usize = 32;
const DAY_NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

impl Rule {
    /// Does the window contain this instant (`weekday`: 0 = Monday, `minute`: 0–1439)?
    pub fn contains(&self, weekday: u8, minute: u16) -> bool {
        let on = |d: u8| self.days & (1 << (d % 7)) != 0;
        if self.from < self.to {
            on(weekday) && (self.from..self.to).contains(&minute)
        } else {
            // Crosses midnight: the window's end falls on the day after the start day.
            (on(weekday) && minute >= self.from) || (on(weekday + 6) && minute < self.to)
        }
    }

    pub fn validate(&self) -> Result<(), NodeError> {
        let bad = |m: &str| Err(NodeError::Invalid(format!("window \"{}\": {m}", self.name)));
        if self.name.trim().is_empty() || self.name.len() > 64 {
            return Err(NodeError::Invalid(
                "a window name must be 1 to 64 characters long".into(),
            ));
        }
        if self.days & ALL_DAYS == 0 || self.days & !ALL_DAYS != 0 {
            return bad("invalid days");
        }
        if self.from >= 1440 || self.to == 0 || self.to > 1440 {
            return bad("times outside 00:00–24:00");
        }
        if self.from == self.to {
            return bad("identical start and end (for the whole day: 00:00 to 24:00)");
        }
        validate_limits(&self.limits)
    }

    pub fn describe(&self) -> String {
        format!(
            "{} {}–{}: {}",
            days_to_string(self.days),
            format_time(self.from),
            format_time(self.to),
            describe_limits(&self.limits)
        )
    }
}

fn validate_limits(l: &LimitSpec) -> Result<(), NodeError> {
    for r in [l.up, l.down] {
        if matches!(r, RateSpec::Limited { bytes_per_sec: 0 }) {
            return Err(NodeError::Invalid(
                "a zero rate does not exist: use pause".into(),
            ));
        }
    }
    Ok(())
}

/// Default limits and windows.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BandwidthPolicy {
    pub default: Option<LimitSpec>,
    pub rules: Vec<Rule>,
    /// Disk I/O rate of background tasks (integrity check, garbage collection). `None`: the
    /// default (20 MiB/s).
    #[serde(default)]
    pub disk: Option<RateSpec>,
}

impl BandwidthPolicy {
    pub fn validate(&self) -> Result<(), NodeError> {
        if self.rules.len() > MAX_RULES {
            return Err(NodeError::Invalid(format!(
                "at most {MAX_RULES} time windows"
            )));
        }
        if let Some(d) = &self.default {
            validate_limits(d)?;
        }
        if matches!(self.disk, Some(RateSpec::Limited { bytes_per_sec: 0 })) {
            return Err(NodeError::Invalid(
                "a zero disk rate does not exist: use pause".into(),
            ));
        }
        let mut names = std::collections::HashSet::new();
        for rule in &self.rules {
            rule.validate()?;
            if !names.insert(rule.name.to_lowercase()) {
                return Err(NodeError::Invalid(format!(
                    "two windows have the name \"{}\"",
                    rule.name
                )));
            }
        }
        Ok(())
    }

    /// Limits in force at this instant, and the window that imposes them.
    pub fn effective_at(&self, weekday: u8, minute: u16) -> (LimitSpec, Option<&Rule>) {
        match self.rules.iter().find(|r| r.contains(weekday, minute)) {
            Some(rule) => (rule.limits, Some(rule)),
            None => (self.default.unwrap_or(LimitSpec::UNLIMITED), None),
        }
    }
}

// ----- Parsing and display -----------------------------------------------------------------

/// `500K`, `2M`, `1.5M`, `100` (bytes), `unlimited`, `pause`. K/M/G = powers of
/// 1024, per second.
pub fn parse_rate(text: &str) -> Result<RateSpec, NodeError> {
    let t = text.trim().to_lowercase();
    match t.as_str() {
        "unlimited" | "none" => return Ok(RateSpec::Unlimited),
        "pause" | "paused" | "stop" => return Ok(RateSpec::Paused),
        _ => {}
    }
    let invalid = || {
        NodeError::Invalid(format!(
            "unreadable rate: \"{text}\" (examples: 500K, 2M, pause)"
        ))
    };
    let t = t
        .trim_end_matches("/s")
        .trim_end_matches(['b', 'o'])
        .trim_end_matches('i');
    let (number, factor) = match t.chars().last() {
        Some('k') => (&t[..t.len() - 1], 1024.0),
        Some('m') => (&t[..t.len() - 1], 1024.0 * 1024.0),
        Some('g') => (&t[..t.len() - 1], 1024.0 * 1024.0 * 1024.0),
        _ => (t, 1.0),
    };
    let value: f64 = number.trim().parse().map_err(|_| invalid())?;
    let bytes = value * factor;
    if !bytes.is_finite() || bytes < 1.0 || bytes > 1e12 {
        return Err(invalid());
    }
    Ok(RateSpec::Limited {
        bytes_per_sec: bytes as u64,
    })
}

/// A size: `500M`, `20G`, `1.5G` (powers of 1024). Bytes if no suffix.
pub fn parse_size(text: &str) -> Result<u64, NodeError> {
    match parse_rate(text) {
        Ok(RateSpec::Limited { bytes_per_sec }) => Ok(bytes_per_sec),
        _ => Err(NodeError::Invalid(format!(
            "unreadable size: \"{text}\" (examples: 500M, 20G)"
        ))),
    }
}

/// `08:30` → minutes since midnight. `24:00` is allowed (end of day).
pub fn parse_time(text: &str) -> Result<u16, NodeError> {
    let invalid = || NodeError::Invalid(format!("unreadable time: \"{text}\" (format HH:MM)"));
    let (h, m) = text.trim().split_once(':').ok_or_else(invalid)?;
    let (h, m): (u16, u16) = (
        h.parse().map_err(|_| invalid())?,
        m.parse().map_err(|_| invalid())?,
    );
    if m > 59 || h > 24 || (h == 24 && m != 0) {
        return Err(invalid());
    }
    Ok(h * 60 + m)
}

/// `mon-fri`, `sat,sun`, `mon,wed-fri`, `all` (English names, 3 letters).
pub fn parse_days(text: &str) -> Result<u8, NodeError> {
    let invalid = || {
        NodeError::Invalid(format!(
            "unreadable days: \"{text}\" (examples: mon-fri, sat,sun, all)"
        ))
    };
    let index = |s: &str| -> Option<u8> {
        let s = s.trim().to_lowercase();
        let s = s.get(..3)?;
        match s {
            "mon" => Some(0),
            "tue" => Some(1),
            "wed" => Some(2),
            "thu" => Some(3),
            "fri" => Some(4),
            "sat" => Some(5),
            "sun" => Some(6),
            _ => None,
        }
    };
    let t = text.trim().to_lowercase();
    if matches!(t.as_str(), "all" | "*" | "every day") {
        return Ok(ALL_DAYS);
    }
    let mut mask = 0u8;
    for part in t.split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (index(a).ok_or_else(invalid)?, index(b).ok_or_else(invalid)?);
                let mut d = a;
                loop {
                    mask |= 1 << d;
                    if d == b {
                        break;
                    }
                    d = (d + 1) % 7;
                }
            }
            None => mask |= 1 << index(part).ok_or_else(invalid)?,
        }
    }
    Ok(mask)
}

pub fn format_time(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

pub fn days_to_string(mask: u8) -> String {
    if mask & ALL_DAYS == ALL_DAYS {
        return "every day".into();
    }
    DAY_NAMES
        .iter()
        .enumerate()
        .filter(|(i, _)| mask & (1 << i) != 0)
        .map(|(_, n)| *n)
        .collect::<Vec<_>>()
        .join(",")
}

pub fn describe_rate(rate: &RateSpec) -> String {
    match rate {
        RateSpec::Unlimited => "unlimited".into(),
        RateSpec::Paused => "paused".into(),
        RateSpec::Limited { bytes_per_sec } => {
            let b = *bytes_per_sec as f64;
            if b >= 1024.0 * 1024.0 {
                format!("{:.1} MiB/s", b / (1024.0 * 1024.0))
            } else if b >= 1024.0 {
                format!("{:.0} KiB/s", b / 1024.0)
            } else {
                format!("{b:.0} B/s")
            }
        }
    }
}

pub fn describe_limits(l: &LimitSpec) -> String {
    format!(
        "send {}, receive {}",
        describe_rate(&l.up),
        describe_rate(&l.down)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str, days: &str, from: &str, to: &str, limits: LimitSpec) -> Rule {
        Rule {
            name: name.into(),
            days: parse_days(days).unwrap(),
            from: parse_time(from).unwrap(),
            to: parse_time(to).unwrap(),
            limits,
        }
    }

    fn slow() -> LimitSpec {
        LimitSpec {
            up: RateSpec::Limited {
                bytes_per_sec: 100 << 10,
            },
            down: RateSpec::Limited {
                bytes_per_sec: 1 << 20,
            },
        }
    }

    #[test]
    fn same_day_window_is_half_open() {
        let r = rule("office", "mon-fri", "08:00", "18:00", slow());
        assert!(!r.contains(0, 7 * 60 + 59));
        assert!(r.contains(0, 8 * 60));
        assert!(r.contains(4, 17 * 60 + 59));
        assert!(!r.contains(4, 18 * 60));
        assert!(!r.contains(5, 12 * 60), "Saturday outside the window");
        assert!(!r.contains(6, 12 * 60));
    }

    #[test]
    fn window_crossing_midnight_ends_on_the_next_day() {
        // Night from Friday to Saturday: starts Friday 22:00, ends Saturday 06:00.
        let r = rule("night", "fri", "22:00", "06:00", LimitSpec::PAUSED);
        assert!(r.contains(4, 22 * 60));
        assert!(r.contains(4, 23 * 60 + 59));
        assert!(r.contains(5, 0));
        assert!(r.contains(5, 5 * 60 + 59));
        assert!(!r.contains(5, 6 * 60));
        assert!(
            !r.contains(5, 22 * 60),
            "Saturday evening: the window does not start"
        );
        assert!(
            !r.contains(4, 5 * 60),
            "Friday morning: it is Thursday night"
        );
    }

    #[test]
    fn sunday_night_wraps_to_monday() {
        let r = rule("night", "sun", "23:00", "02:00", LimitSpec::PAUSED);
        assert!(r.contains(6, 23 * 60 + 30));
        assert!(r.contains(0, 60));
        assert!(!r.contains(0, 2 * 60));
    }

    #[test]
    fn all_day_window() {
        let r = rule("all", "sat,sun", "00:00", "24:00", slow());
        r.validate().unwrap();
        for m in [0, 720, 1439] {
            assert!(r.contains(5, m) && r.contains(6, m));
            assert!(!r.contains(2, m));
        }
    }

    #[test]
    fn first_matching_rule_wins_then_default() {
        let policy = BandwidthPolicy {
            disk: None,
            default: Some(LimitSpec {
                up: RateSpec::Limited {
                    bytes_per_sec: 1 << 20,
                },
                down: RateSpec::Unlimited,
            }),
            rules: vec![
                rule("noon", "mon-fri", "12:00", "14:00", LimitSpec::PAUSED),
                rule("office", "mon-fri", "08:00", "18:00", slow()),
            ],
        };
        policy.validate().unwrap();
        let name = |d, m| policy.effective_at(d, m).1.map(|r| r.name.clone());
        assert_eq!(name(1, 13 * 60), Some("noon".into()), "the highest wins");
        assert_eq!(name(1, 9 * 60), Some("office".into()));
        assert_eq!(name(1, 20 * 60), None);
        assert_eq!(policy.effective_at(1, 20 * 60).0, policy.default.unwrap());
        assert_eq!(policy.effective_at(1, 13 * 60).0, LimitSpec::PAUSED);
        assert_eq!(
            BandwidthPolicy::default().effective_at(3, 3).0,
            LimitSpec::UNLIMITED
        );
    }

    #[test]
    fn rejects_invalid_policies() {
        let ok = rule("a", "mon", "08:00", "09:00", slow());
        let mut r = ok.clone();
        r.from = 540; // == to
        assert!(r.validate().is_err());
        let mut r = ok.clone();
        r.days = 0;
        assert!(r.validate().is_err());
        let mut r = ok.clone();
        r.days = 0b1000_0001;
        assert!(r.validate().is_err());
        let mut r = ok.clone();
        r.to = 1441;
        assert!(r.validate().is_err());
        let mut r = ok.clone();
        r.from = 1440;
        assert!(r.validate().is_err());
        let mut r = ok.clone();
        r.limits.up = RateSpec::Limited { bytes_per_sec: 0 };
        assert!(r.validate().is_err());
        let mut r = ok.clone();
        r.name = " ".into();
        assert!(r.validate().is_err());
        let dup = BandwidthPolicy {
            disk: None,
            default: None,
            rules: vec![ok.clone(), ok.clone()],
        };
        assert!(dup.validate().is_err());
        let many = BandwidthPolicy {
            disk: None,
            default: None,
            rules: (0..=MAX_RULES)
                .map(|i| rule(&format!("r{i}"), "mon", "08:00", "09:00", slow()))
                .collect(),
        };
        assert!(many.validate().is_err());
    }

    #[test]
    fn parses_human_input() {
        assert_eq!(
            parse_rate("500K").unwrap(),
            RateSpec::Limited {
                bytes_per_sec: 500 * 1024
            }
        );
        assert_eq!(
            parse_rate("2M").unwrap(),
            RateSpec::Limited {
                bytes_per_sec: 2 << 20
            }
        );
        assert_eq!(
            parse_rate("1.5m").unwrap(),
            RateSpec::Limited {
                bytes_per_sec: 1_572_864
            }
        );
        assert_eq!(
            parse_rate("2 MiB/s").unwrap(),
            RateSpec::Limited {
                bytes_per_sec: 2 << 20
            }
        );
        assert_eq!(
            parse_rate("750").unwrap(),
            RateSpec::Limited { bytes_per_sec: 750 }
        );
        assert_eq!(parse_rate("pause").unwrap(), RateSpec::Paused);
        assert_eq!(parse_rate("unlimited").unwrap(), RateSpec::Unlimited);
        for bad in ["", "abc", "0", "-5M", "1e99", "M"] {
            assert!(parse_rate(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_time("08:30").unwrap(), 510);
        assert_eq!(parse_time("24:00").unwrap(), 1440);
        for bad in ["8", "25:00", "12:60", "24:01", "ab:cd", ""] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_days("mon-fri").unwrap(), 0b001_1111);
        assert_eq!(parse_days("sat,sun").unwrap(), 0b110_0000);
        assert_eq!(
            parse_days("fri-mon").unwrap(),
            0b111_0001,
            "day range that wraps around"
        );
        assert_eq!(parse_days("Mon,Wed-Fri").unwrap(), 0b001_1101);
        assert_eq!(parse_days("all").unwrap(), ALL_DAYS);
        for bad in ["", "foo", "mon-xyz"] {
            assert!(parse_days(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn describes_a_rule() {
        let r = rule("office", "mon-fri", "08:00", "18:00", slow());
        assert_eq!(
            r.describe(),
            "mon,tue,wed,thu,fri 08:00–18:00: send 100 KiB/s, receive 1.0 MiB/s"
        );
    }
}

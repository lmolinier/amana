//! Politique de débit: limites par défaut et plages horaires.
//!
//! Logique pure (aucun accès à l'horloge ni au réseau): on lui donne un jour et une minute,
//! elle répond par les limites en vigueur. La première règle dont la plage contient l'instant
//! gagne; sinon les limites par défaut s'appliquent.

use serde::{Deserialize, Serialize};

use crate::NodeError;

/// Débit d'un sens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RateSpec {
    Unlimited,
    /// Octets par seconde (non nul).
    Limited {
        bytes_per_sec: u64,
    },
    /// Plus aucun transfert de données.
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

/// Une plage horaire hebdomadaire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub name: String,
    /// Jours où la plage **commence**: bit 0 = lundi … bit 6 = dimanche.
    pub days: u8,
    /// Début, en minutes depuis minuit (0–1439), heure locale.
    pub from: u16,
    /// Fin exclue, en minutes depuis minuit (1–1440). Plus petite que `from`: la plage passe
    /// minuit et se termine le lendemain.
    pub to: u16,
    pub limits: LimitSpec,
}

pub const ALL_DAYS: u8 = 0b0111_1111;
pub const MAX_RULES: usize = 32;
const DAY_NAMES: [&str; 7] = ["lun", "mar", "mer", "jeu", "ven", "sam", "dim"];

impl Rule {
    /// La plage contient-elle cet instant (`weekday`: 0 = lundi, `minute`: 0–1439) ?
    pub fn contains(&self, weekday: u8, minute: u16) -> bool {
        let on = |d: u8| self.days & (1 << (d % 7)) != 0;
        if self.from < self.to {
            on(weekday) && (self.from..self.to).contains(&minute)
        } else {
            // Passe minuit: la fin de plage tombe le lendemain du jour de début.
            (on(weekday) && minute >= self.from) || (on(weekday + 6) && minute < self.to)
        }
    }

    pub fn validate(&self) -> Result<(), NodeError> {
        let bad = |m: &str| Err(NodeError::Invalid(format!("plage « {} »: {m}", self.name)));
        if self.name.trim().is_empty() || self.name.len() > 64 {
            return Err(NodeError::Invalid(
                "le nom d'une plage compte de 1 à 64 caractères".into(),
            ));
        }
        if self.days & ALL_DAYS == 0 || self.days & !ALL_DAYS != 0 {
            return bad("jours invalides");
        }
        if self.from >= 1440 || self.to == 0 || self.to > 1440 {
            return bad("heures hors de 00:00–24:00");
        }
        if self.from == self.to {
            return bad("début et fin identiques (pour toute la journée: 00:00 à 24:00)");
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
                "un débit nul n'existe pas: utilisez la pause".into(),
            ));
        }
    }
    Ok(())
}

/// Limites par défaut et plages.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BandwidthPolicy {
    pub default: Option<LimitSpec>,
    pub rules: Vec<Rule>,
    /// Débit d'entrées/sorties disque des tâches de fond (vérification, nettoyage). `None`: le
    /// défaut (20 Mio/s).
    #[serde(default)]
    pub disk: Option<RateSpec>,
}

impl BandwidthPolicy {
    pub fn validate(&self) -> Result<(), NodeError> {
        if self.rules.len() > MAX_RULES {
            return Err(NodeError::Invalid(format!(
                "au plus {MAX_RULES} plages horaires"
            )));
        }
        if let Some(d) = &self.default {
            validate_limits(d)?;
        }
        if matches!(self.disk, Some(RateSpec::Limited { bytes_per_sec: 0 })) {
            return Err(NodeError::Invalid(
                "un débit disque nul n'existe pas: utilisez la pause".into(),
            ));
        }
        let mut names = std::collections::HashSet::new();
        for rule in &self.rules {
            rule.validate()?;
            if !names.insert(rule.name.to_lowercase()) {
                return Err(NodeError::Invalid(format!(
                    "deux plages portent le nom « {} »",
                    rule.name
                )));
            }
        }
        Ok(())
    }

    /// Limites en vigueur à cet instant, et la plage qui les impose.
    pub fn effective_at(&self, weekday: u8, minute: u16) -> (LimitSpec, Option<&Rule>) {
        match self.rules.iter().find(|r| r.contains(weekday, minute)) {
            Some(rule) => (rule.limits, Some(rule)),
            None => (self.default.unwrap_or(LimitSpec::UNLIMITED), None),
        }
    }
}

// ----- Lecture et affichage ----------------------------------------------------------------

/// `500K`, `2M`, `1.5M`, `100` (octets), `unlimited`/`illimité`, `pause`. K/M/G = puissances de
/// 1024, par seconde.
pub fn parse_rate(text: &str) -> Result<RateSpec, NodeError> {
    let t = text.trim().to_lowercase();
    match t.as_str() {
        "unlimited" | "illimite" | "illimité" | "none" | "aucune" => {
            return Ok(RateSpec::Unlimited)
        }
        "pause" | "paused" | "stop" => return Ok(RateSpec::Paused),
        _ => {}
    }
    let invalid = || {
        NodeError::Invalid(format!(
            "débit illisible: « {text} » (exemples: 500K, 2M, pause)"
        ))
    };
    let t = t
        .trim_end_matches("/s")
        .trim_end_matches('o')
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

/// Une taille: `500M`, `20G`, `1.5G` (puissances de 1024). Octets si sans suffixe.
pub fn parse_size(text: &str) -> Result<u64, NodeError> {
    match parse_rate(text) {
        Ok(RateSpec::Limited { bytes_per_sec }) => Ok(bytes_per_sec),
        _ => Err(NodeError::Invalid(format!(
            "taille illisible: « {text} » (exemples: 500M, 20G)"
        ))),
    }
}

/// `08:30` → minutes depuis minuit. `24:00` est permis (fin de journée).
pub fn parse_time(text: &str) -> Result<u16, NodeError> {
    let invalid = || NodeError::Invalid(format!("heure illisible: « {text} » (format HH:MM)"));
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

/// `lun-ven`, `sam,dim`, `lun,mer-ven`, `tous` (noms français ou anglais, 3 lettres).
pub fn parse_days(text: &str) -> Result<u8, NodeError> {
    let invalid = || {
        NodeError::Invalid(format!(
            "jours illisibles: « {text} » (exemples: lun-ven, sam,dim, tous)"
        ))
    };
    let index = |s: &str| -> Option<u8> {
        let s = s.trim().to_lowercase();
        let s = s.get(..3)?;
        match s {
            "lun" | "mon" => Some(0),
            "mar" | "tue" => Some(1),
            "mer" | "wed" => Some(2),
            "jeu" | "thu" => Some(3),
            "ven" | "fri" => Some(4),
            "sam" | "sat" => Some(5),
            "dim" | "sun" => Some(6),
            _ => None,
        }
    };
    let t = text.trim().to_lowercase();
    if matches!(t.as_str(), "tous" | "all" | "*" | "tous les jours") {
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
        return "tous les jours".into();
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
        RateSpec::Unlimited => "illimité".into(),
        RateSpec::Paused => "en pause".into(),
        RateSpec::Limited { bytes_per_sec } => {
            let b = *bytes_per_sec as f64;
            if b >= 1024.0 * 1024.0 {
                format!("{:.1} Mio/s", b / (1024.0 * 1024.0))
            } else if b >= 1024.0 {
                format!("{:.0} Kio/s", b / 1024.0)
            } else {
                format!("{b:.0} o/s")
            }
        }
    }
}

pub fn describe_limits(l: &LimitSpec) -> String {
    format!(
        "envoi {}, réception {}",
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
        let r = rule("bureau", "lun-ven", "08:00", "18:00", slow());
        assert!(!r.contains(0, 7 * 60 + 59));
        assert!(r.contains(0, 8 * 60));
        assert!(r.contains(4, 17 * 60 + 59));
        assert!(!r.contains(4, 18 * 60));
        assert!(!r.contains(5, 12 * 60), "samedi hors plage");
        assert!(!r.contains(6, 12 * 60));
    }

    #[test]
    fn window_crossing_midnight_ends_on_the_next_day() {
        // Nuit du vendredi au samedi: commence vendredi 22:00, finit samedi 06:00.
        let r = rule("nuit", "ven", "22:00", "06:00", LimitSpec::PAUSED);
        assert!(r.contains(4, 22 * 60));
        assert!(r.contains(4, 23 * 60 + 59));
        assert!(r.contains(5, 0));
        assert!(r.contains(5, 5 * 60 + 59));
        assert!(!r.contains(5, 6 * 60));
        assert!(
            !r.contains(5, 22 * 60),
            "samedi soir: la plage ne commence pas"
        );
        assert!(
            !r.contains(4, 5 * 60),
            "vendredi matin: c'est la nuit de jeudi"
        );
    }

    #[test]
    fn sunday_night_wraps_to_monday() {
        let r = rule("nuit", "dim", "23:00", "02:00", LimitSpec::PAUSED);
        assert!(r.contains(6, 23 * 60 + 30));
        assert!(r.contains(0, 60));
        assert!(!r.contains(0, 2 * 60));
    }

    #[test]
    fn all_day_window() {
        let r = rule("tout", "sam,dim", "00:00", "24:00", slow());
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
                rule("midi", "lun-ven", "12:00", "14:00", LimitSpec::PAUSED),
                rule("bureau", "lun-ven", "08:00", "18:00", slow()),
            ],
        };
        policy.validate().unwrap();
        let name = |d, m| policy.effective_at(d, m).1.map(|r| r.name.clone());
        assert_eq!(name(1, 13 * 60), Some("midi".into()), "la plus haute gagne");
        assert_eq!(name(1, 9 * 60), Some("bureau".into()));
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
        let ok = rule("a", "lun", "08:00", "09:00", slow());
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
                .map(|i| rule(&format!("r{i}"), "lun", "08:00", "09:00", slow()))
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
            parse_rate("2 Mio/s").unwrap(),
            RateSpec::Limited {
                bytes_per_sec: 2 << 20
            }
        );
        assert_eq!(
            parse_rate("750").unwrap(),
            RateSpec::Limited { bytes_per_sec: 750 }
        );
        assert_eq!(parse_rate("pause").unwrap(), RateSpec::Paused);
        assert_eq!(parse_rate("illimité").unwrap(), RateSpec::Unlimited);
        for bad in ["", "abc", "0", "-5M", "1e99", "M"] {
            assert!(parse_rate(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_time("08:30").unwrap(), 510);
        assert_eq!(parse_time("24:00").unwrap(), 1440);
        for bad in ["8", "25:00", "12:60", "24:01", "ab:cd", ""] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_days("lun-ven").unwrap(), 0b001_1111);
        assert_eq!(parse_days("sam,dim").unwrap(), 0b110_0000);
        assert_eq!(
            parse_days("ven-lun").unwrap(),
            0b111_0001,
            "plage de jours qui boucle"
        );
        assert_eq!(parse_days("Mon,Wed-Fri").unwrap(), 0b001_1101);
        assert_eq!(parse_days("tous").unwrap(), ALL_DAYS);
        for bad in ["", "foo", "lun-xyz"] {
            assert!(parse_days(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn describes_a_rule() {
        let r = rule("bureau", "lun-ven", "08:00", "18:00", slow());
        assert_eq!(
            r.describe(),
            "lun,mar,mer,jeu,ven 08:00–18:00: envoi 100 Kio/s, réception 1.0 Mio/s"
        );
    }
}

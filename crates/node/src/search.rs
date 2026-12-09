//! Searching the pictures of a space by what is said of them: a date ("juin 2026", "14 juillet",
//! "2024", "12/06/2024", "noël"), a place ("Paris", "Tunisie"), a folder, a file name, a camera.
//!
//! A query is words. The ones that read as a date become a date, the others must each be found
//! somewhere (folded: no case, no accents): in the path of the picture, in the name of the camera
//! or in the names of the place it was taken. Every word must be found (and, or). It is the node
//! that does it, on what its indexes already hold: the phone sends the words and gets the
//! pictures.

/// A date the query asks for: a year, a month, days, any of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateSpec {
    pub year: Option<i32>,
    pub month: Option<u8>,
    /// First and last day of the month, both included.
    pub days: Option<(u8, u8)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clause {
    Date(DateSpec),
    Text(String),
}

/// What is known of one picture to answer a query with.
#[derive(Default)]
pub struct Doc {
    /// The path, folded.
    pub path: String,
    /// When it was taken (or else when its file was changed).
    pub date: Option<(i32, u8, u8)>,
    /// The camera and the lens, folded.
    pub camera: String,
    /// The names of where it was taken (cities, country, other names), folded.
    pub place: String,
}

/// No case, no accents.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'ç' => out.push('c'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'ñ' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => out.push('o'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            'ß' => out.push_str("ss"),
            _ => out.push(c),
        }
    }
    out
}

fn month_of(word: &str) -> Option<u8> {
    Some(match word {
        "janvier" | "janv" | "january" | "jan" => 1,
        "fevrier" | "fevr" | "fev" | "february" | "feb" => 2,
        "mars" | "march" => 3,
        "avril" | "avr" | "april" | "apr" => 4,
        "mai" | "may" => 5,
        "juin" | "june" | "jun" => 6,
        "juillet" | "juil" | "july" | "jul" => 7,
        "aout" | "august" | "aug" => 8,
        "septembre" | "sept" | "september" | "sep" => 9,
        "octobre" | "oct" | "october" => 10,
        "novembre" | "nov" | "november" => 11,
        "decembre" | "dec" | "december" => 12,
        _ => return None,
    })
}

fn number(word: &str) -> Option<u32> {
    (!word.is_empty() && word.len() <= 4 && word.bytes().all(|b| b.is_ascii_digit()))
        .then(|| word.parse().ok())
        .flatten()
}

fn year_of(word: &str) -> Option<i32> {
    (word.len() == 4)
        .then(|| number(word))
        .flatten()
        .filter(|y| (1900..=2100).contains(y))
        .map(|y| y as i32)
}

fn valid_day(d: u32) -> Option<u8> {
    (1..=31).contains(&d).then_some(d as u8)
}

/// `2026-06`, `2026-06-14`, `06/2026`, `14/06/2026`, `14/06`.
fn numeric_date(word: &str) -> Option<DateSpec> {
    let parts: Vec<&str> = word.split(['-', '/', '.']).collect();
    let spec = |year: Option<i32>, month: u32, day: Option<u32>| {
        let month = (1..=12).contains(&month).then_some(month as u8)?;
        let days = match day {
            Some(d) => Some((valid_day(d)?, valid_day(d)?)),
            None => None,
        };
        Some(DateSpec {
            year,
            month: Some(month),
            days,
        })
    };
    match parts.as_slice() {
        [a, b] if a.len() == 4 => spec(year_of(a), number(b)?, None),
        [a, b] if b.len() == 4 => spec(year_of(b), number(a)?, None),
        [a, b] => spec(None, number(b)?, Some(number(a)?)),
        [a, b, c] if a.len() == 4 => spec(year_of(a), number(b)?, Some(number(c)?)),
        [a, b, c] if c.len() == 4 => spec(year_of(c), number(b)?, Some(number(a)?)),
        _ => None,
    }
}

/// The clauses of a query.
pub fn parse(query: &str) -> Vec<Clause> {
    let folded = fold(query);
    let words: Vec<&str> = folded
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        let next = words.get(i + 1).copied();
        let after = |n: usize| words.get(i + n).copied().and_then(year_of);
        if let Some(spec) = numeric_date(w) {
            out.push(Clause::Date(spec));
            i += 1;
        } else if let (Some(d), Some(m)) = (
            number(w).and_then(|d| valid_day(d).filter(|_| w.len() <= 2)),
            next.and_then(month_of),
        ) {
            let year = after(2);
            out.push(Clause::Date(DateSpec {
                year,
                month: Some(m),
                days: Some((d, d)),
            }));
            i += if year.is_some() { 3 } else { 2 };
        } else if let Some(m) = month_of(w) {
            let year = next.and_then(year_of);
            out.push(Clause::Date(DateSpec {
                year,
                month: Some(m),
                days: None,
            }));
            i += if year.is_some() { 2 } else { 1 };
        } else if let Some(y) = year_of(w) {
            let month = next.and_then(month_of);
            out.push(Clause::Date(DateSpec {
                year: Some(y),
                month,
                days: None,
            }));
            i += if month.is_some() { 2 } else { 1 };
        } else if w == "noel" {
            let year = next.and_then(year_of);
            out.push(Clause::Date(DateSpec {
                year,
                month: Some(12),
                days: Some((24, 26)),
            }));
            i += if year.is_some() { 2 } else { 1 };
        } else {
            out.push(Clause::Text(w.to_string()));
            i += 1;
        }
    }
    out
}

/// Whether the picture answers every clause.
pub fn matches(clauses: &[Clause], doc: &Doc) -> bool {
    clauses.iter().all(|c| match c {
        Clause::Text(t) => {
            doc.path.contains(t.as_str())
                || doc.camera.contains(t.as_str())
                || doc.place.contains(t.as_str())
        }
        Clause::Date(spec) => doc.date.is_some_and(|(y, m, d)| {
            spec.year.is_none_or(|sy| sy == y)
                && spec.month.is_none_or(|sm| sm == m)
                && spec.days.is_none_or(|(a, b)| (a..=b).contains(&d))
        }),
    })
}

/// `2026-06-14T12:00:00` → (2026, 6, 14).
pub fn date_of_taken(taken: &str) -> Option<(i32, u8, u8)> {
    let (y, rest) = taken.split_once('-')?;
    let (m, rest) = rest.split_once('-')?;
    let d = rest.get(..2)?;
    Some((y.parse().ok()?, m.parse().ok()?, d.parse().ok()?))
}

/// Seconds since 1970 → (year, month, day), UTC.
pub fn date_of_unix(secs: u64) -> (i32, u8, u8) {
    let days = (secs / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let year = (yoe + era * 400) as i32 + i32::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: Option<i32>, month: Option<u8>, days: Option<(u8, u8)>) -> Clause {
        Clause::Date(DateSpec { year, month, days })
    }

    #[test]
    fn dates_are_read_in_french_and_english_and_with_digits() {
        assert_eq!(parse("juin 2026"), [date(Some(2026), Some(6), None)]);
        assert_eq!(parse("Juin"), [date(None, Some(6), None)]);
        assert_eq!(parse("2024"), [date(Some(2024), None, None)]);
        assert_eq!(parse("2024 août"), [date(Some(2024), Some(8), None)]);
        assert_eq!(
            parse("14 juillet 2024"),
            [date(Some(2024), Some(7), Some((14, 14)))]
        );
        assert_eq!(parse("14 juillet"), [date(None, Some(7), Some((14, 14)))]);
        assert_eq!(parse("2026-06"), [date(Some(2026), Some(6), None)]);
        assert_eq!(parse("06/2026"), [date(Some(2026), Some(6), None)]);
        assert_eq!(
            parse("12/06/2024"),
            [date(Some(2024), Some(6), Some((12, 12)))]
        );
        assert_eq!(
            parse("2024-06-12"),
            [date(Some(2024), Some(6), Some((12, 12)))]
        );
        assert_eq!(parse("december 2025"), [date(Some(2025), Some(12), None)]);
        assert_eq!(
            parse("noël 2023"),
            [date(Some(2023), Some(12), Some((24, 26)))]
        );
    }

    #[test]
    fn what_is_not_a_date_is_text_and_a_lone_number_is_not_a_day() {
        assert_eq!(
            parse("Paris été, vacances"),
            [
                Clause::Text("paris".into()),
                Clause::Text("ete".into()),
                Clause::Text("vacances".into())
            ]
        );
        assert_eq!(
            parse("IMG 14"),
            [Clause::Text("img".into()), Clause::Text("14".into())]
        );
        assert_eq!(parse("1850"), [Clause::Text("1850".into())]);
        assert_eq!(parse("  "), []);
        // Mixed: a place and a month.
        assert_eq!(
            parse("tunis août"),
            [Clause::Text("tunis".into()), date(None, Some(8), None)]
        );
    }

    #[test]
    fn a_picture_must_answer_every_clause() {
        let doc = Doc {
            path: fold("Vacances/Tunisie/2024/IMG_0042.JPG"),
            date: Some((2024, 8, 12)),
            camera: fold("Apple iPhone 13"),
            place: fold("Tunis Tunisia Tunisie"),
        };
        for yes in [
            "tunisie",
            "août 2024",
            "iphone",
            "tunis 2024",
            "12 août",
            "vacances img",
            "TUNISIE Août",
        ] {
            assert!(matches(&parse(yes), &doc), "{yes}");
        }
        for no in [
            "paris",
            "juillet",
            "2023",
            "tunisie 2023",
            "13 août",
            "canon",
        ] {
            assert!(!matches(&parse(no), &doc), "{no}");
        }
        // No date known: a date never matches.
        let undated = Doc {
            date: None,
            ..Default::default()
        };
        assert!(!matches(&parse("2024"), &undated));
    }

    #[test]
    fn dates_come_from_the_taken_text_and_from_the_unix_time() {
        assert_eq!(date_of_taken("2026-06-14T12:00:00"), Some((2026, 6, 14)));
        assert_eq!(date_of_taken("garbage"), None);
        assert_eq!(date_of_unix(0), (1970, 1, 1));
        assert_eq!(date_of_unix(1_700_000_000), (2023, 11, 14));
        assert_eq!(date_of_unix(951_782_400), (2000, 2, 29));
    }

    #[test]
    fn folding_drops_case_and_accents() {
        assert_eq!(fold("Éléphant ŒUF Noël"), "elephant oeuf noel");
    }
}

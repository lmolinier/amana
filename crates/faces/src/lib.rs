//! The face index of a space as the apps read it: the record of a picture, the vectors in it, and
//! the grouping of the vectors into persons.
//!
//! The node makes the records (see `amana-photos`, which holds the models); this crate is only what
//! comes after, small enough to be carried by a phone: no model, no image decoding.
//!
//! The record of a picture is `{"engine":"sface","faces":[{"b":[x,y,w,h],"s":0.93,"e":"…"}]}`: the
//! box as fractions of the upright picture, the score of the detector, the vector with one signed
//! byte per number (base 64; the cosine is kept to a few thousandths).

pub mod cluster;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// Cosine from which two faces are the same person, for [`cluster::average_link`], by engine:
/// measured on a family library, where it holds from a baby to a child eight years old.
pub const SFACE_THRESHOLD: f32 = 0.363;
pub const ARCFACE_THRESHOLD: f32 = 0.35;

/// The threshold of an engine, by its name (`None` for one this version does not know).
pub fn threshold(engine: &str) -> Option<f32> {
    match engine {
        "sface" => Some(SFACE_THRESHOLD),
        "arcface" => Some(ARCFACE_THRESHOLD),
        _ => None,
    }
}

/// What the record of a picture says of one face.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FaceRecord {
    /// `[x, y, w, h]`, fractions of the upright picture.
    pub b: [f32; 4],
    /// The detector's score.
    pub s: f32,
    /// The vector, one signed byte per number, in base 64.
    pub e: String,
}

impl FaceRecord {
    /// The vector, unit again.
    pub fn embedding(&self) -> Option<Vec<f32>> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&self.e)
            .ok()?;
        let v: Vec<f32> = bytes.iter().map(|b| f32::from(*b as i8) / 127.0).collect();
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        (norm > 0.0).then(|| v.into_iter().map(|x| x / norm).collect())
    }
}

/// The record of a picture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Faced {
    /// The engine that made the vectors: those of two engines are not comparable.
    pub engine: String,
    pub faces: Vec<FaceRecord>,
}

pub fn parse(body: &[u8]) -> Option<Faced> {
    serde_json::from_slice(body).ok()
}

/// A unit vector as it is written in a record.
pub fn encode(v: &[f32]) -> String {
    let bytes: Vec<u8> = v
        .iter()
        .map(|x| ((x * 127.0).round().clamp(-127.0, 127.0) as i8) as u8)
        .collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// One face of a person: the picture it is in (by its hash, as the records are keyed) and where.
#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    pub picture: String,
    pub bbox: [f32; 4],
    pub score: f32,
}

impl Appearance {
    /// What names this face in a correction (see [`key_of`]).
    pub fn key(&self) -> String {
        key_of(&self.picture, &self.bbox)
    }
}

fn stem(picture: &str) -> String {
    picture.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// How a correction names a face: the picture and the centre of the face in it, in hundredths of
/// the picture (`3fa9…@41,38`). Not a number in the records: the records are made again when the
/// engine changes, and the faces come out in another order, but they are at the same places.
pub fn key_of(picture: &str, bbox: &[f32; 4]) -> String {
    let hundredth = |v: f32| (v * 100.0).round() as i32;
    format!(
        "{}@{},{}",
        stem(picture),
        hundredth(bbox[0] + bbox[2] / 2.0),
        hundredth(bbox[1] + bbox[3] / 2.0)
    )
}

fn split_key(key: &str) -> Option<(&str, i32, i32)> {
    let (picture, at) = key.split_once('@')?;
    let (x, y) = at.split_once(',')?;
    Some((picture, x.parse().ok()?, y.parse().ok()?))
}

/// A face is found by its key when it is at most this far (in hundredths of the picture) from
/// where the key says.
const KEY_TOLERANCE: i32 = 3;

/// What a person said about the persons, kept in the space as a small file of its own
/// (`.index/_user/faces/<id>.json`, the `Correction` of the node: the same JSON). Applied oldest
/// first, on the groups the faces fall into by themselves, so that a later grouping of more faces
/// still takes them into account. The operations (`op`) and their `args`:
/// - `name`: `{"face": key, "name": "Léa"}` — the person that face is in is called that (an empty
///   name takes the name away);
/// - `merge`: `{"a": key, "b": key}` — the persons of those two faces are one;
/// - `move`: `{"face": key, "to": key}` — that face is in the person of the other face; without
///   `to` (or `null`), it is nobody's: a mistake of the detector, or a face one does not want to see.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Correction {
    /// Sorts by time, and tells two apart.
    pub id: String,
    #[serde(default)]
    pub at: u64,
    pub op: String,
    #[serde(default)]
    pub args: serde_json::Value,
}

impl Correction {
    /// The file of a correction in the space.
    pub fn path(id: &str) -> String {
        format!("{DIR}/{id}.json")
    }

    /// The correction `op` with `args`, made at `at` (milliseconds since 1970); `salt` tells two
    /// made at the same millisecond apart.
    pub fn new(at: u64, salt: u32, op: &str, args: serde_json::Value) -> Self {
        Self {
            id: format!("{at:013}-{salt:08x}"),
            at,
            op: op.into(),
            args,
        }
    }
}

/// Where the corrections of the faces are in a space.
pub const DIR: &str = ".index/_user/faces";

/// A person: the faces that are the same, the surest first.
#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    /// What it was called, if somebody did.
    pub name: Option<String>,
    pub faces: Vec<Appearance>,
}

/// The most faces that are grouped at once: the similarities are a matrix of the square of that
/// many numbers (3000 faces: 36 MB). The surest faces are kept; a bigger library is to be grouped
/// by the node, or in parts.
pub const MOST_FACES: usize = 3000;

/// The persons of a library, from its records `(picture hash, body)` and the corrections made on
/// them. The faces of the engine that made most of the records are used (vectors of two engines
/// are not comparable). A person is kept when it has at least `min_faces` faces or a name; of
/// those, the persons with a name and the `limit` biggest are returned, the biggest first.
pub fn people(
    records: &[(String, Vec<u8>)],
    corrections: &[Correction],
    min_faces: usize,
    limit: usize,
) -> Vec<Person> {
    let parsed: Vec<(&String, Faced)> = records
        .iter()
        .filter_map(|(hash, body)| parse(body).map(|f| (hash, f)))
        .collect();
    let mut count = std::collections::HashMap::<&str, usize>::new();
    for (_, f) in &parsed {
        *count.entry(f.engine.as_str()).or_default() += f.faces.len();
    }
    let Some((engine, _)) = count.into_iter().max_by_key(|(_, n)| *n) else {
        return Vec::new();
    };
    let Some(threshold) = threshold(engine) else {
        return Vec::new();
    };
    let mut faces: Vec<(Appearance, Vec<f32>)> = parsed
        .iter()
        .filter(|(_, f)| f.engine == engine)
        .flat_map(|(hash, f)| {
            f.faces.iter().filter_map(|r| {
                Some((
                    Appearance {
                        picture: (*hash).clone(),
                        bbox: r.b,
                        score: r.s,
                    },
                    r.embedding()?,
                ))
            })
        })
        .collect();
    faces.sort_by(|a, b| b.0.score.total_cmp(&a.0.score));
    faces.truncate(MOST_FACES);
    let vectors: Vec<Vec<f32>> = faces.iter().map(|(_, v)| v.clone()).collect();
    // The group of each face (`None`: nobody's), and the name of each group.
    let mut group: Vec<Option<usize>> = cluster::average_link(&vectors, threshold)
        .into_iter()
        .map(Some)
        .collect();
    let mut names: std::collections::HashMap<usize, String> = std::collections::HashMap::new();

    let mut by_picture: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::new();
    for (i, (face, _)) in faces.iter().enumerate() {
        by_picture.entry(stem(&face.picture)).or_default().push(i);
    }
    let find = |key: &str| -> Option<usize> {
        let (picture, x, y) = split_key(key)?;
        let hundredth = |v: f32| (v * 100.0).round() as i32;
        by_picture
            .get(picture)?
            .iter()
            .copied()
            .map(|i| {
                let b = faces[i].0.bbox;
                let d = (hundredth(b[0] + b[2] / 2.0) - x)
                    .abs()
                    .max((hundredth(b[1] + b[3] / 2.0) - y).abs());
                (d, i)
            })
            .filter(|(d, _)| *d <= KEY_TOLERANCE)
            .min()
            .map(|(_, i)| i)
    };
    let text = |c: &Correction, name: &str| {
        c.args
            .get(name)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };

    let mut ordered: Vec<&Correction> = corrections.iter().collect();
    ordered.sort_by(|a, b| a.id.cmp(&b.id));
    for c in ordered {
        match c.op.as_str() {
            "name" => {
                let (Some(face), Some(name)) =
                    (text(c, "face").and_then(|k| find(&k)), text(c, "name"))
                else {
                    continue;
                };
                let Some(g) = group[face] else { continue };
                let name = name.trim();
                if name.is_empty() {
                    names.remove(&g);
                } else {
                    names.insert(g, name.to_string());
                }
            }
            "merge" => {
                let (Some(a), Some(b)) = (
                    text(c, "a").and_then(|k| find(&k)),
                    text(c, "b").and_then(|k| find(&k)),
                ) else {
                    continue;
                };
                let (Some(ga), Some(gb)) = (group[a], group[b]) else {
                    continue;
                };
                if ga == gb {
                    continue;
                }
                for g in group.iter_mut().filter(|g| **g == Some(gb)) {
                    *g = Some(ga);
                }
                if let Some(name) = names.remove(&gb) {
                    names.entry(ga).or_insert(name);
                }
            }
            "move" => {
                let Some(face) = text(c, "face").and_then(|k| find(&k)) else {
                    continue;
                };
                match text(c, "to") {
                    None => group[face] = None,
                    Some(to) => {
                        if let Some(g) = find(&to).and_then(|t| group[t]) {
                            group[face] = Some(g);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut groups: std::collections::BTreeMap<usize, Vec<Appearance>> =
        std::collections::BTreeMap::new();
    for ((face, _), g) in faces.into_iter().zip(group) {
        if let Some(g) = g {
            groups.entry(g).or_default().push(face);
        }
    }
    let mut persons: Vec<Person> = groups
        .into_iter()
        .filter(|(g, faces)| faces.len() >= min_faces.max(1) || names.contains_key(g))
        .map(|(g, faces)| Person {
            name: names.get(&g).cloned(),
            faces,
        })
        .collect();
    persons.sort_by_key(|p| std::cmp::Reverse(p.faces.len()));
    let mut room = limit.saturating_sub(persons.iter().filter(|p| p.name.is_some()).count());
    persons.retain(|p| {
        p.name.is_some() || {
            let keep = room > 0;
            room = room.saturating_sub(1);
            keep
        }
    });
    persons
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(engine: &str, vectors: &[[f32; 2]], score: f32) -> Vec<u8> {
        let faces: Vec<FaceRecord> = vectors
            .iter()
            .map(|v| {
                let n = (v[0] * v[0] + v[1] * v[1]).sqrt();
                FaceRecord {
                    b: [0.1, 0.1, 0.2, 0.2],
                    s: score,
                    e: encode(&[v[0] / n, v[1] / n]),
                }
            })
            .collect();
        serde_json::to_vec(&Faced {
            engine: engine.into(),
            faces,
        })
        .unwrap()
    }

    #[test]
    fn a_vector_survives_the_record() {
        let raw: Vec<f32> = (0..128)
            .map(|i| ((i * 37 % 101) as f32 - 50.0) / 50.0)
            .collect();
        let norm = raw.iter().map(|x| x * x).sum::<f32>().sqrt();
        let v: Vec<f32> = raw.iter().map(|x| x / norm).collect();
        let back = FaceRecord {
            b: [0.0; 4],
            s: 1.0,
            e: encode(&v),
        }
        .embedding()
        .unwrap();
        let cosine: f32 = v.iter().zip(&back).map(|(a, b)| a * b).sum();
        assert!(cosine > 0.999, "cosine {cosine}");
    }

    fn library() -> Vec<(String, Vec<u8>)> {
        vec![
            (
                "p1".to_string(),
                record("sface", &[[1.0, 0.0], [0.0, 1.0]], 0.9),
            ),
            ("p2".to_string(), record("sface", &[[0.99, 0.05]], 0.95)),
            (
                "p3".to_string(),
                record("sface", &[[0.97, -0.05], [0.02, 1.0]], 0.9),
            ),
            ("p4".to_string(), record("sface", &[[-1.0, -1.0]], 0.9)),
            ("p5".to_string(), Vec::new()),
        ]
    }

    fn pictures(p: &Person) -> Vec<&str> {
        let mut v: Vec<_> = p.faces.iter().map(|a| a.picture.as_str()).collect();
        v.sort_unstable();
        v
    }

    /// The key of the first face of a picture of `library()` (their boxes are the same).
    fn key(picture: &str) -> String {
        key_of(picture, &[0.1, 0.1, 0.2, 0.2])
    }

    fn fix(n: u32, op: &str, args: serde_json::Value) -> Correction {
        Correction::new(1000 + u64::from(n), n, op, args)
    }

    #[test]
    fn persons_are_the_groups_of_faces_and_the_biggest_comes_first() {
        let persons = people(&library(), &[], 2, 50);
        assert_eq!(persons.len(), 2);
        assert_eq!(pictures(&persons[0]), ["p1", "p2", "p3"]);
        assert_eq!(pictures(&persons[1]), ["p1", "p3"]);
        // The surest face first.
        assert_eq!(persons[0].faces[0].picture, "p2");
        assert!(persons.iter().all(|p| p.name.is_none()));
    }

    #[test]
    fn the_records_of_the_other_engine_and_of_an_unknown_one_are_left_out() {
        let records = vec![
            (
                "a".to_string(),
                record("sface", &[[1.0, 0.0], [1.0, 0.01]], 0.9),
            ),
            ("b".to_string(), record("arcface", &[[1.0, 0.0]], 0.9)),
        ];
        let persons = people(&records, &[], 1, 50);
        assert_eq!(persons.len(), 1);
        assert_eq!(persons[0].faces.len(), 2);
        assert!(people(
            &[("x".to_string(), record("future", &[[1.0, 0.0]], 0.9))],
            &[],
            1,
            50
        )
        .is_empty());
        assert!(people(&[], &[], 1, 50).is_empty());
    }

    #[test]
    fn a_person_is_named_by_one_of_its_faces_and_keeps_the_name_when_found_again() {
        let named = [fix(
            1,
            "name",
            serde_json::json!({"face": key("p2"), "name": "  Léa "}),
        )];
        let persons = people(&library(), &named, 2, 50);
        assert_eq!(persons[0].name.as_deref(), Some("Léa"));
        assert_eq!(persons[1].name, None);
        // A face a little off the key's place is still that face; a new picture changes nothing.
        let mut more = library();
        more.push(("p6".to_string(), record("sface", &[[0.98, 0.0]], 0.9)));
        let named = [fix(
            1,
            "name",
            serde_json::json!({"face": key_of("p2", &[0.11, 0.1, 0.2, 0.2]), "name": "Léa"}),
        )];
        assert_eq!(people(&more, &named, 2, 50)[0].name.as_deref(), Some("Léa"));
        // An empty name takes it away.
        let both = [
            named[0].clone(),
            fix(
                2,
                "name",
                serde_json::json!({"face": key("p2"), "name": ""}),
            ),
        ];
        assert_eq!(people(&library(), &both, 2, 50)[0].name, None);
    }

    #[test]
    fn two_persons_can_be_merged_and_the_name_of_the_first_stays() {
        let fixes = [
            fix(
                1,
                "name",
                serde_json::json!({"face": key("p2"), "name": "Léa"}),
            ),
            fix(
                2,
                "merge",
                serde_json::json!({"a": key("p2"), "b": key("p4")}),
            ),
        ];
        let persons = people(&library(), &fixes, 2, 50);
        assert_eq!(persons.len(), 2);
        assert_eq!(persons[0].name.as_deref(), Some("Léa"));
        assert_eq!(persons[0].faces.len(), 4);
        assert_eq!(persons[1].faces.len(), 2);
    }

    #[test]
    fn a_face_can_be_given_to_another_person_or_to_nobody() {
        // The face of p2 goes to the person of p4's face (alone: it is kept only because of the
        // name given to it).
        let fixes = [
            fix(
                1,
                "name",
                serde_json::json!({"face": key("p4"), "name": "Théo"}),
            ),
            fix(
                2,
                "move",
                serde_json::json!({"face": key("p2"), "to": key("p4")}),
            ),
        ];
        let persons = people(&library(), &fixes, 2, 50);
        let theo = persons
            .iter()
            .find(|p| p.name.as_deref() == Some("Théo"))
            .unwrap();
        assert_eq!(pictures(theo), ["p2", "p4"]);
        // To nobody: the face is gone from every person.
        let gone = [fix(1, "move", serde_json::json!({"face": key("p2")}))];
        let persons = people(&library(), &gone, 2, 50);
        assert_eq!(pictures(&persons[0]), ["p1", "p3"]);
        assert!(persons.iter().all(|p| !pictures(p).contains(&"p2")));
    }

    #[test]
    fn the_corrections_are_applied_oldest_first_whatever_the_order_they_come_in() {
        let late = fix(2, "move", serde_json::json!({"face": key("p2")}));
        let early = fix(
            1,
            "name",
            serde_json::json!({"face": key("p2"), "name": "Léa"}),
        );
        // Named first, then the face is taken away: the group keeps its name through its other faces.
        let persons = people(&library(), &[late, early], 2, 50);
        assert_eq!(persons[0].name.as_deref(), Some("Léa"));
        assert_eq!(persons[0].faces.len(), 2);
    }

    #[test]
    fn the_limit_keeps_the_biggest_and_always_the_named() {
        let records = vec![
            (
                "a".to_string(),
                record("sface", &[[1.0, 0.0], [1.0, 0.01], [1.0, 0.02]], 0.9),
            ),
            (
                "b".to_string(),
                record("sface", &[[0.0, 1.0], [0.01, 1.0]], 0.9),
            ),
            (
                "c".to_string(),
                record("sface", &[[-1.0, 0.0], [-1.0, 0.01]], 0.9),
            ),
        ];
        assert_eq!(people(&records, &[], 2, 1).len(), 1);
        assert_eq!(people(&records, &[], 2, 1)[0].faces.len(), 3);
        let named = [fix(
            1,
            "name",
            serde_json::json!({"face": key("c"), "name": "Zoé"}),
        )];
        let persons = people(&records, &named, 2, 2);
        assert_eq!(persons.len(), 2);
        assert!(persons.iter().any(|p| p.name.as_deref() == Some("Zoé")));
    }
}

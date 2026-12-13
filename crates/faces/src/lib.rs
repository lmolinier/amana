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

/// The most faces that are grouped at once: the similarities are a matrix of the square of that
/// many numbers (3000 faces: 36 MB). The surest faces are kept; a bigger library is to be grouped
/// by the node, or in parts.
pub const MOST_FACES: usize = 3000;

/// The persons of a library, from its records `(picture hash, body)`: groups of at least
/// `min_faces` faces, the biggest first, each with its faces by score. The faces of the engine that
/// made most of the records are used (vectors of two engines are not comparable).
pub fn people(records: &[(String, Vec<u8>)], min_faces: usize) -> Vec<Vec<Appearance>> {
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
    let group = cluster::average_link(&vectors, threshold);
    let mut groups: Vec<Vec<Appearance>> = Vec::new();
    for ((face, _), g) in faces.into_iter().zip(group) {
        if groups.len() <= g {
            groups.resize_with(g + 1, Vec::new);
        }
        groups[g].push(face);
    }
    groups.retain(|g| g.len() >= min_faces.max(1));
    groups.sort_by_key(|g| std::cmp::Reverse(g.len()));
    groups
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

    #[test]
    fn persons_are_the_groups_of_faces_and_the_biggest_comes_first() {
        let records = vec![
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
        ];
        let persons = people(&records, 2);
        assert_eq!(persons.len(), 2);
        fn pictures(g: &[Appearance]) -> Vec<&str> {
            let mut p: Vec<_> = g.iter().map(|a| a.picture.as_str()).collect();
            p.sort_unstable();
            p
        }
        assert_eq!(pictures(&persons[0]), ["p1", "p2", "p3"]);
        assert_eq!(pictures(&persons[1]), ["p1", "p3"]);
        // The surest face first.
        assert_eq!(persons[0][0].picture, "p2");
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
        let persons = people(&records, 1);
        assert_eq!(persons.len(), 1);
        assert_eq!(persons[0].len(), 2);
        assert!(people(
            &[("x".to_string(), record("future", &[[1.0, 0.0]], 0.9))],
            1
        )
        .is_empty());
        assert!(people(&[], 1).is_empty());
    }
}

//! `faces`: where the faces are in each picture, and a vector that says whose they are.
//!
//! Finding the faces and describing them are two steps, each behind a trait, so that a model can be
//! replaced by another without touching the rest:
//! - a [`Detector`] finds the faces of a picture (a box, a score, five landmarks): [`yunet`];
//! - an [`Embedder`] turns a face, aligned on its landmarks ([`align`]), into a unit vector:
//!   [`recognizer`], loaded as SFace or as ArcFace (the two [`Engine`]s below);
//! - [`cluster`] groups the vectors into persons.
//!
//! The record of a picture is `{"engine":"sface","faces":[{"b":[x,y,w,h],"s":0.93,"e":"…"}]}`: the
//! box as fractions of the upright picture, the score of the detector, the vector with one signed
//! byte per number (base 64; the cosine is kept to a few thousandths). A picture without a face has
//! no record body (it is not looked at again until the version changes).
//!
//! ## One engine at a time
//!
//! The vectors of two models cannot be compared, so a node makes the records of **one** engine,
//! chosen at its start: `AMANA_FACE_ENGINE` (`sface`, the default, or `arcface`). The version of
//! the index carries the engine ([`Engine::code`]): changing it makes the records again, and only
//! them. The models are not in the program: `AMANA_FACE_MODELS` names the folder that holds
//! `yunet.onnx` and `sface.onnx` / `arcface.onnx`. Without them the index is not offered at all.
//!
//! The models run in the node itself ([tract], a Rust runtime of ONNX: no library to carry, the
//! same code on a server and on a phone). Settings in the space (`params` of the kind): `min_score`
//! (0.85) and `min_size` (40 pixels, measured on the picture of at most 1600 pixels the faces are
//! looked for in).
//!
//! ## Licences
//!
//! YuNet and SFace are Apache 2.0 (OpenCV Zoo). The ArcFace network (`w600k_r50.onnx`, InsightFace's
//! `buffalo_l`) is released for non-commercial research only: using it is the operator's own
//! decision, which is why no model is bundled, and why it is not the default.

pub mod align;
pub mod cluster;
pub mod recognizer;
pub mod yunet;

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use base64::Engine as _;
use image::{DynamicImage, RgbImage};
use serde::{Deserialize, Serialize};

use super::{Indexer, Input};
use recognizer::{Pixels, Recognizer};

/// The longest side of the picture the faces are looked for in (the original is reduced to it
/// when it is decoded: a 12 MP photo costs a fraction of its full decoding).
const WORK_SIDE: u32 = 1600;
const DEFAULT_MIN_SCORE: f32 = 0.85;
const DEFAULT_MIN_SIZE: f32 = 40.0;

/// A face found in a picture, in pixels of that picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Detection {
    /// `[x, y, width, height]`.
    pub bbox: [f32; 4],
    pub score: f32,
    /// Right eye, left eye (as the viewer sees them), nose, right and left corners of the mouth.
    pub landmarks: [[f32; 2]; 5],
}

/// Finds the faces of a picture.
pub trait Detector: Send + Sync {
    /// The faces whose score is at least `min_score`, the surest first.
    fn detect(&self, image: &RgbImage, min_score: f32) -> Result<Vec<Detection>, String>;
}

/// Describes a face.
pub trait Embedder: Send + Sync {
    /// Numbers in a vector.
    fn dim(&self) -> usize;
    /// The unit vector of a face aligned in a 112×112 frame ([`align::crop`]).
    fn embed(&self, face: &RgbImage) -> Result<Vec<f32>, String>;
}

/// A recognition model, and what is known of how to use it.
#[derive(Debug, PartialEq)]
pub struct Engine {
    pub name: &'static str,
    /// Part of the version of the index: another engine makes the records again.
    pub code: u32,
    /// File of the network, in the models folder.
    pub file: &'static str,
    pub dim: usize,
    pixels: Pixels,
    /// Cosine from which two faces are the same person, for [`cluster::average_link`] (measured on a
    /// family library: it holds from a baby to a child eight years old).
    pub threshold: f32,
}

pub const SFACE: Engine = Engine {
    name: "sface",
    code: 1,
    file: "sface.onnx",
    dim: 128,
    pixels: Pixels::Raw,
    threshold: 0.363,
};
pub const ARCFACE: Engine = Engine {
    name: "arcface",
    code: 2,
    file: "arcface.onnx",
    dim: 512,
    pixels: Pixels::Centered,
    threshold: 0.35,
};

impl Engine {
    pub fn named(name: &str) -> Option<&'static Engine> {
        [&SFACE, &ARCFACE].into_iter().find(|e| e.name == name)
    }
}

/// The detector's network, in the models folder.
const DETECTOR_FILE: &str = "yunet.onnx";

struct Loaded {
    detector: Box<dyn Detector>,
    embedder: Box<dyn Embedder>,
}

/// The `faces` index, with one engine.
pub struct Faces {
    engine: &'static Engine,
    models: PathBuf,
    loaded: OnceLock<Result<Loaded, String>>,
}

impl Faces {
    /// The index for `engine`, its networks to be found in `models`. They are read at the first
    /// picture, not now: a node that has the index off never pays for them.
    pub fn new(engine: &'static Engine, models: impl Into<PathBuf>) -> Self {
        Self {
            engine,
            models: models.into(),
            loaded: OnceLock::new(),
        }
    }

    /// The index the environment asks for, if its models are there (see the module's text).
    pub fn from_env() -> Option<Self> {
        let dir = std::env::var_os("AMANA_FACE_MODELS").map(PathBuf::from)?;
        let wanted = std::env::var("AMANA_FACE_ENGINE").unwrap_or_else(|_| SFACE.name.into());
        let Some(engine) = Engine::named(&wanted) else {
            tracing::warn!("AMANA_FACE_ENGINE={wanted}: unknown (sface or arcface), no face index");
            return None;
        };
        let missing: Vec<_> = [DETECTOR_FILE, engine.file]
            .into_iter()
            .filter(|f| !dir.join(f).is_file())
            .collect();
        if !missing.is_empty() {
            tracing::warn!(
                "face index ({}): {} not found in {}",
                engine.name,
                missing.join(", "),
                dir.display()
            );
            return None;
        }
        tracing::info!("face index: {} from {}", engine.name, dir.display());
        Some(Self::new(engine, dir))
    }

    fn engine_loaded(&self) -> Result<&Loaded, String> {
        self.loaded
            .get_or_init(|| {
                let detector = yunet::YuNet::load(&self.models.join(DETECTOR_FILE))?;
                let embedder = Recognizer::load(
                    &self.models.join(self.engine.file),
                    self.engine.pixels,
                    self.engine.dim,
                )?;
                Ok(Loaded {
                    detector: Box::new(detector),
                    embedder: Box::new(embedder),
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// The faces of a picture already decoded and upright, with their vectors. The step the
    /// indexer and the tests share.
    pub fn analyse(
        &self,
        image: &RgbImage,
        min_score: f32,
        min_size: f32,
    ) -> Result<Vec<(Detection, Vec<f32>)>, String> {
        let loaded = self.engine_loaded()?;
        let mut faces = Vec::new();
        for d in loaded.detector.detect(image, min_score)? {
            if d.bbox[2].min(d.bbox[3]) < min_size {
                continue;
            }
            let vector = loaded.embedder.embed(&align::crop(image, &d.landmarks))?;
            faces.push((d, vector));
        }
        Ok(faces)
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

fn quantize(v: &[f32]) -> String {
    let bytes: Vec<u8> = v
        .iter()
        .map(|x| ((x * 127.0).round().clamp(-127.0, 127.0) as i8) as u8)
        .collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn round4(x: f32) -> f32 {
    (x * 10_000.0).round() / 10_000.0
}

/// The picture upright, at most [`WORK_SIDE`] pixels on its longest side. `None` for what cannot be
/// decoded here (a video, a HEIC…): it has no faces to look for, and trying again would not change it.
fn decode(bytes: &[u8], orientation: u32) -> Option<RgbImage> {
    let mut image = if bytes.starts_with(&[0xFF, 0xD8]) {
        crate::jpeg::decode_reduced(bytes, WORK_SIDE as u16).ok()?
    } else {
        image::load_from_memory(bytes).ok()?
    };
    if image.width().max(image.height()) > WORK_SIDE {
        image = image.resize(WORK_SIDE, WORK_SIDE, image::imageops::FilterType::Triangle);
    }
    if let Some(o) = u8::try_from(orientation)
        .ok()
        .and_then(image::metadata::Orientation::from_exif)
    {
        image.apply_orientation(o);
    }
    Some(DynamicImage::ImageRgb8(image.to_rgb8()).to_rgb8())
}

impl Indexer for Faces {
    fn kind(&self) -> &'static str {
        "faces"
    }

    fn version(&self) -> u32 {
        self.engine.code * 1000 + 1
    }

    fn needs_original(&self) -> bool {
        true
    }

    fn process(&self, input: &Input) -> Result<Vec<u8>, String> {
        if input.meta.duration.is_some() {
            return Ok(Vec::new());
        }
        let number = |key: &str, default: f32| {
            input
                .params
                .get(key)
                .and_then(serde_json::Value::as_f64)
                .map_or(default, |v| v as f32)
        };
        let (min_score, min_size) = (
            number("min_score", DEFAULT_MIN_SCORE),
            number("min_size", DEFAULT_MIN_SIZE),
        );
        self.engine_loaded()?;
        let bytes = (input.original)()?;
        let (orientation, _) = crate::meta::read(&bytes);
        let Some(image) = decode(&bytes, orientation) else {
            return Ok(Vec::new());
        };
        drop(bytes);
        let (w, h) = (image.width() as f32, image.height() as f32);
        let faces: Vec<FaceRecord> = self
            .analyse(&image, min_score, min_size)?
            .into_iter()
            .map(|(d, v)| FaceRecord {
                b: [
                    round4(d.bbox[0] / w),
                    round4(d.bbox[1] / h),
                    round4(d.bbox[2] / w),
                    round4(d.bbox[3] / h),
                ],
                s: round4(d.score),
                e: quantize(&v),
            })
            .collect();
        if faces.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::to_vec(&Faced {
            engine: self.engine.name.into(),
            faces,
        })
        .map_err(|e| e.to_string())
    }
}

/// Where the models are looked for when the environment does not say: `<data dir>/models/faces`.
pub fn default_models(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("faces")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vector_survives_the_record() {
        let raw: Vec<f32> = (0..128)
            .map(|i| ((i * 37 % 101) as f32 - 50.0) / 50.0)
            .collect();
        let norm = raw.iter().map(|x| x * x).sum::<f32>().sqrt();
        let v: Vec<f32> = raw.iter().map(|x| x / norm).collect();
        let record = FaceRecord {
            b: [0.0; 4],
            s: 1.0,
            e: quantize(&v),
        };
        let back = record.embedding().unwrap();
        let cosine: f32 = v.iter().zip(&back).map(|(a, b)| a * b).sum();
        assert!(cosine > 0.999, "cosine {cosine}");
    }

    #[test]
    fn the_engine_is_in_the_version_and_known_by_its_name() {
        let sface = Faces::new(&SFACE, "/nowhere");
        let arc = Faces::new(&ARCFACE, "/nowhere");
        assert_ne!(sface.version(), arc.version());
        assert_eq!(Engine::named("arcface"), Some(&ARCFACE));
        assert_eq!(Engine::named("other"), None);
        assert_eq!(sface.kind(), "faces");
        assert!(!sface.by_default() && sface.needs_original());
    }

    #[test]
    fn without_its_models_the_index_says_so_instead_of_making_empty_records() {
        let faces = Faces::new(&SFACE, "/nowhere");
        let meta = crate::Meta::default();
        let original = || Ok(Vec::new());
        let params = serde_json::Value::Null;
        let input = Input {
            stem: "a",
            meta: &meta,
            thumbnail: &[],
            params: &params,
            original: &original,
        };
        assert!(faces.process(&input).is_err());
    }

    #[test]
    fn a_video_has_no_faces_to_look_for() {
        let faces = Faces::new(&SFACE, "/nowhere");
        let meta = crate::Meta {
            duration: Some(12),
            ..Default::default()
        };
        let original = || Err("must not be read".to_string());
        let params = serde_json::Value::Null;
        let input = Input {
            stem: "a",
            meta: &meta,
            thumbnail: &[],
            params: &params,
            original: &original,
        };
        assert_eq!(faces.process(&input), Ok(Vec::new()));
    }

    /// Parity with a reference run, by hand: `AMANA_FACE_MODELS` (the networks), `AMANA_FACE_ENGINE`,
    /// `AMANA_FACE_TEST_IMAGE` (a picture), `AMANA_FACE_TEST_OUT` (a folder). It writes the picture
    /// as it was given to the detector (`work.png`) and the faces found (`faces.json`) for a
    /// script that runs the same networks elsewhere to compare.
    #[test]
    #[ignore = "needs the networks and a picture: see the comment"]
    fn the_faces_of_a_real_picture() {
        let faces = Faces::from_env().expect("AMANA_FACE_MODELS and its networks");
        let bytes = std::fs::read(std::env::var("AMANA_FACE_TEST_IMAGE").unwrap()).unwrap();
        let (orientation, _) = crate::meta::read(&bytes);
        let image = decode(&bytes, orientation).expect("a picture");
        let out = PathBuf::from(std::env::var("AMANA_FACE_TEST_OUT").unwrap());
        image.save(out.join("work.png")).unwrap();
        let started = std::time::Instant::now();
        let found = faces
            .analyse(&image, DEFAULT_MIN_SCORE, DEFAULT_MIN_SIZE)
            .unwrap();
        eprintln!("{} faces in {:?}", found.len(), started.elapsed());
        let json: Vec<_> = found.iter().map(|(d, v)| serde_json::json!({"bbox": d.bbox, "score": d.score, "landmarks": d.landmarks, "embedding": v})).collect();
        std::fs::write(out.join("faces.json"), serde_json::to_vec(&json).unwrap()).unwrap();
    }

    /// The same over a folder of folders of pictures (`AMANA_FACE_TEST_DIR`), for a benchmark: the
    /// faces and their vectors go to `AMANA_FACE_TEST_OUT/all.json`, and the groups made by
    /// [`cluster::average_link`] at the engine's threshold are counted.
    #[test]
    #[ignore = "needs the networks and a folder of pictures: see the comment"]
    fn a_folder_of_real_pictures() {
        let faces = Faces::from_env().expect("AMANA_FACE_MODELS and its networks");
        let root = PathBuf::from(std::env::var("AMANA_FACE_TEST_DIR").unwrap());
        let mut files = Vec::new();
        for month in std::fs::read_dir(&root).unwrap().flatten() {
            for f in std::fs::read_dir(month.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                if f.path().extension().is_some_and(|e| {
                    e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg")
                }) {
                    files.push((month.file_name().to_string_lossy().into_owned(), f.path()));
                }
            }
        }
        files.sort();
        let started = std::time::Instant::now();
        let (mut rows, mut vectors) = (Vec::new(), Vec::new());
        for (month, path) in &files {
            let bytes = std::fs::read(path).unwrap();
            let (orientation, _) = crate::meta::read(&bytes);
            let Some(image) = decode(&bytes, orientation) else {
                continue;
            };
            for (d, v) in faces
                .analyse(&image, DEFAULT_MIN_SCORE, DEFAULT_MIN_SIZE)
                .unwrap()
            {
                rows.push(serde_json::json!({"month": month, "file": path.file_name().unwrap().to_string_lossy(), "score": d.score, "embedding": v}));
                vectors.push(v);
            }
        }
        let took = started.elapsed();
        let groups = cluster::average_link(&vectors, faces.engine.threshold);
        let mut sizes = std::collections::BTreeMap::<usize, usize>::new();
        for g in &groups {
            *sizes.entry(*g).or_default() += 1;
        }
        let mut sizes: Vec<_> = sizes.into_values().collect();
        sizes.sort_unstable_by(|a, b| b.cmp(a));
        eprintln!(
            "{} pictures, {} faces in {:?} ({:?} per picture); groups of 4+: {:?}",
            files.len(),
            vectors.len(),
            took,
            took / files.len().max(1) as u32,
            sizes.iter().filter(|n| **n >= 4).collect::<Vec<_>>()
        );
        let out = PathBuf::from(std::env::var("AMANA_FACE_TEST_OUT").unwrap());
        let all: Vec<_> = rows
            .into_iter()
            .zip(groups)
            .map(|(mut r, g)| {
                r["group"] = g.into();
                r
            })
            .collect();
        std::fs::write(out.join("all.json"), serde_json::to_vec(&all).unwrap()).unwrap();
    }
}

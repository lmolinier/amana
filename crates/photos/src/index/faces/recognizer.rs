//! The network that turns an aligned face (112×112) into a vector: two faces of the same person
//! give vectors that point the same way (cosine near 1), two persons' vectors are far apart.
//! Both models of this module are of that kind; only the preparation of the pixels and the size of
//! the vector differ.

use std::path::Path;

use image::RgbImage;
use tract_onnx::prelude::*;

use super::{align, Embedder};

type Model = std::sync::Arc<TypedRunnableModel>;

/// How the pixels are given to the network.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pixels {
    /// RGB, 0 to 255 (SFace).
    Raw,
    /// RGB, (v − 127.5) / 127.5 (ArcFace).
    Centered,
}

pub struct Recognizer {
    model: Model,
    pixels: Pixels,
    dim: usize,
}

impl Recognizer {
    pub fn load(path: &Path, pixels: Pixels, dim: usize) -> Result<Self, String> {
        let side = align::SIDE as usize;
        let model = tract_onnx::onnx()
            .model_for_path(path)
            .and_then(|m| m.with_input_fact(0, f32::fact([1, 3, side, side]).into()))
            .and_then(|m| m.into_optimized())
            .and_then(|m| m.into_runnable())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self { model, pixels, dim })
    }
}

impl Embedder for Recognizer {
    fn dim(&self) -> usize {
        self.dim
    }

    fn embed(&self, face: &RgbImage) -> Result<Vec<f32>, String> {
        let side = align::SIDE as usize;
        let mut input = tract_ndarray::Array4::<f32>::zeros((1, 3, side, side));
        for (x, y, p) in face.enumerate_pixels() {
            for c in 0..3 {
                let v = f32::from(p[c]);
                input[[0, c, y as usize, x as usize]] = match self.pixels {
                    Pixels::Raw => v,
                    Pixels::Centered => (v - 127.5) / 127.5,
                };
            }
        }
        let out = self
            .model
            .run(tvec!(Tensor::from(input).into()))
            .map_err(|e| e.to_string())?;
        let v: Vec<f32> = out[0]
            .to_plain_array_view::<f32>()
            .map_err(|e| e.to_string())?
            .iter()
            .copied()
            .collect();
        if v.len() != self.dim {
            return Err(format!(
                "a vector of {} numbers, {} expected",
                v.len(),
                self.dim
            ));
        }
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm <= f32::EPSILON {
            return Err("an empty vector".into());
        }
        Ok(v.into_iter().map(|x| x / norm).collect())
    }
}

//! Face detection with YuNet (OpenCV Zoo, `face_detection_yunet_2023mar.onnx`, Apache 2.0): a
//! 230 KB network that finds faces of 10 pixels and more and their five landmarks, on a phone's CPU
//! as on a server's.
//!
//! The network takes a fixed 640×640 picture (BGR, 0 to 255, no normalization) and answers on
//! three grids (strides 8, 16 and 32); each cell says how sure it is of a face, where the face is
//! around it, and where its landmarks are. The decoding below is the one of OpenCV's
//! `FaceDetectorYN`.

use std::path::Path;

use image::{imageops::FilterType, RgbImage};
use tract_onnx::prelude::*;

use super::{Detection, Detector};

/// Side of the picture the network is given.
const INPUT: u32 = 640;
const STRIDES: [u32; 3] = [8, 16, 32];
/// Boxes that overlap more than this are one face.
const NMS_IOU: f32 = 0.3;
/// Cells under this are not looked at (a face is asked for at the caller's own score).
const FLOOR: f32 = 0.3;

type Model = std::sync::Arc<TypedRunnableModel>;

pub struct YuNet {
    model: Model,
}

impl YuNet {
    pub fn load(path: &Path) -> Result<Self, String> {
        let model = tract_onnx::onnx()
            .model_for_path(path)
            .and_then(|m| {
                m.with_input_fact(0, f32::fact([1, 3, INPUT as usize, INPUT as usize]).into())
            })
            .and_then(|m| m.into_optimized())
            .and_then(|m| m.into_runnable())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self { model })
    }
}

impl Detector for YuNet {
    fn detect(&self, image: &RgbImage, min_score: f32) -> Result<Vec<Detection>, String> {
        let (w, h) = (image.width(), image.height());
        if w == 0 || h == 0 {
            return Ok(Vec::new());
        }
        // The picture fits the square, at its top left; the rest is black.
        let scale = (INPUT as f32 / w as f32).min(INPUT as f32 / h as f32);
        let (rw, rh) = (
            ((w as f32 * scale).round() as u32).clamp(1, INPUT),
            ((h as f32 * scale).round() as u32).clamp(1, INPUT),
        );
        let small = image::imageops::resize(image, rw, rh, FilterType::Triangle);
        let side = INPUT as usize;
        let mut input = tract_ndarray::Array4::<f32>::zeros((1, 3, side, side));
        for (x, y, p) in small.enumerate_pixels() {
            let (x, y) = (x as usize, y as usize);
            input[[0, 0, y, x]] = f32::from(p[2]);
            input[[0, 1, y, x]] = f32::from(p[1]);
            input[[0, 2, y, x]] = f32::from(p[0]);
        }
        let out = self
            .model
            .run(tvec!(Tensor::from(input).into()))
            .map_err(|e| e.to_string())?;
        let view = |i: usize| {
            out[i]
                .to_plain_array_view::<f32>()
                .map_err(|e| e.to_string())
        };

        let mut found = Vec::new();
        for (level, stride) in STRIDES.into_iter().enumerate() {
            let (cls, obj, bbox, kps) = (
                view(level)?,
                view(3 + level)?,
                view(6 + level)?,
                view(9 + level)?,
            );
            let cols = (INPUT / stride) as usize;
            let cells = cols * cols;
            let (cls, obj) = (cls.as_slice().ok_or("cls")?, obj.as_slice().ok_or("obj")?);
            let (bbox, kps) = (bbox.as_slice().ok_or("bbox")?, kps.as_slice().ok_or("kps")?);
            if cls.len() < cells
                || obj.len() < cells
                || bbox.len() < cells * 4
                || kps.len() < cells * 10
            {
                return Err("the detector answered with another shape than expected".into());
            }
            let s = stride as f32;
            for i in 0..cells {
                let score = (cls[i].clamp(0.0, 1.0) * obj[i].clamp(0.0, 1.0)).sqrt();
                if score < FLOOR.min(min_score) {
                    continue;
                }
                let (row, col) = ((i / cols) as f32, (i % cols) as f32);
                let b = &bbox[i * 4..i * 4 + 4];
                let (cx, cy) = ((col + b[0]) * s, (row + b[1]) * s);
                let (bw, bh) = (b[2].exp() * s, b[3].exp() * s);
                let mut landmarks = [[0.0f32; 2]; 5];
                for (n, l) in landmarks.iter_mut().enumerate() {
                    *l = [
                        ((kps[i * 10 + 2 * n] + col) * s) / scale,
                        ((kps[i * 10 + 2 * n + 1] + row) * s) / scale,
                    ];
                }
                found.push(Detection {
                    bbox: [
                        (cx - bw / 2.0) / scale,
                        (cy - bh / 2.0) / scale,
                        bw / scale,
                        bh / scale,
                    ],
                    score,
                    landmarks,
                });
            }
        }
        found.retain(|d| d.score >= min_score);
        Ok(non_maximum_suppression(found))
    }
}

fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let (x1, y1) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x2, y2) = (
        (a[0] + a[2]).min(b[0] + b[2]),
        (a[1] + a[3]).min(b[1] + b[3]),
    );
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    let union = a[2] * a[3] + b[2] * b[3] - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// Of the boxes that cover the same face, only the surest.
fn non_maximum_suppression(mut found: Vec<Detection>) -> Vec<Detection> {
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Detection> = Vec::new();
    for d in found {
        if kept.iter().all(|k| iou(&k.bbox, &d.bbox) <= NMS_IOU) {
            kept.push(d);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, score: f32) -> Detection {
        Detection {
            bbox: [x, 0.0, 10.0, 10.0],
            score,
            landmarks: [[0.0; 2]; 5],
        }
    }

    #[test]
    fn of_two_boxes_on_one_face_the_surest_stays() {
        let kept = non_maximum_suppression(vec![at(0.0, 0.8), at(1.0, 0.95), at(50.0, 0.9)]);
        assert_eq!(kept.len(), 2);
        assert!((kept[0].score - 0.95).abs() < 1e-6 && (kept[1].score - 0.9).abs() < 1e-6);
    }

    #[test]
    fn the_overlap_is_zero_for_apart_boxes_and_one_for_the_same() {
        assert_eq!(iou(&[0.0, 0.0, 10.0, 10.0], &[20.0, 0.0, 10.0, 10.0]), 0.0);
        assert!((iou(&[0.0, 0.0, 10.0, 10.0], &[0.0, 0.0, 10.0, 10.0]) - 1.0).abs() < 1e-6);
    }
}

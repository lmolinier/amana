//! Puts a face in the frame the recognition models were trained on: 112×112 pixels, the eyes,
//! the nose and the corners of the mouth at fixed places. The two models of this module share it.

use image::RgbImage;

/// Where the five landmarks (eyes, nose, corners of the mouth) are in the 112×112 frame.
pub const TEMPLATE: [[f32; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

/// Side of the aligned face.
pub const SIDE: u32 = 112;

/// The similarity (rotation, uniform scale, translation) that best brings `from` onto `to`, in the
/// least-squares sense, as `[a, b, tx, ty]`: `x' = a·x − b·y + tx`, `y' = b·x + a·y + ty`.
pub fn similarity(from: &[[f32; 2]; 5], to: &[[f32; 2]; 5]) -> [f32; 4] {
    let n = from.len() as f32;
    let mean = |p: &[[f32; 2]; 5]| {
        let (sx, sy) = p.iter().fold((0.0, 0.0), |(x, y), q| (x + q[0], y + q[1]));
        (sx / n, sy / n)
    };
    let (fx, fy) = mean(from);
    let (tx, ty) = mean(to);
    let (mut num_a, mut num_b, mut den) = (0.0f32, 0.0f32, 0.0f32);
    for (f, t) in from.iter().zip(to) {
        let (x, y) = (f[0] - fx, f[1] - fy);
        let (u, v) = (t[0] - tx, t[1] - ty);
        num_a += x * u + y * v;
        num_b += x * v - y * u;
        den += x * x + y * y;
    }
    if den <= f32::EPSILON {
        return [1.0, 0.0, tx - fx, ty - fy];
    }
    let (a, b) = (num_a / den, num_b / den);
    [a, b, tx - (a * fx - b * fy), ty - (b * fx + a * fy)]
}

/// The face of `image` whose landmarks are `landmarks`, in the 112×112 frame (bilinear sampling;
/// what falls outside the picture is black).
pub fn crop(image: &RgbImage, landmarks: &[[f32; 2]; 5]) -> RgbImage {
    let [a, b, tx, ty] = similarity(landmarks, &TEMPLATE);
    // The inverse: from a pixel of the frame to the picture.
    let det = a * a + b * b;
    let mut out = RgbImage::new(SIDE, SIDE);
    if det <= f32::EPSILON {
        return out;
    }
    let (w, h) = (image.width() as i64, image.height() as i64);
    let px = |x: i64, y: i64| {
        if x < 0 || y < 0 || x >= w || y >= h {
            [0.0; 3]
        } else {
            let p = image.get_pixel(x as u32, y as u32).0;
            [f32::from(p[0]), f32::from(p[1]), f32::from(p[2])]
        }
    };
    for v in 0..SIDE {
        for u in 0..SIDE {
            let (du, dv) = (u as f32 - tx, v as f32 - ty);
            let x = (a * du + b * dv) / det;
            let y = (-b * du + a * dv) / det;
            let (x0, y0) = (x.floor(), y.floor());
            let (fx, fy) = (x - x0, y - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            let (p00, p10, p01, p11) = (
                px(x0, y0),
                px(x0 + 1, y0),
                px(x0, y0 + 1),
                px(x0 + 1, y0 + 1),
            );
            let mut rgb = [0u8; 3];
            for c in 0..3 {
                let top = p00[c] + (p10[c] - p00[c]) * fx;
                let bottom = p01[c] + (p11[c] - p01[c]) * fx;
                rgb[c] = (top + (bottom - top) * fy).round().clamp(0.0, 255.0) as u8;
            }
            out.put_pixel(u, v, image::Rgb(rgb));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landmarks_already_in_place_give_the_identity() {
        let [a, b, tx, ty] = similarity(&TEMPLATE, &TEMPLATE);
        assert!((a - 1.0).abs() < 1e-5 && b.abs() < 1e-5 && tx.abs() < 1e-3 && ty.abs() < 1e-3);
    }

    #[test]
    fn a_shifted_and_scaled_face_is_brought_back() {
        let moved: [[f32; 2]; 5] = TEMPLATE.map(|p| [p[0] * 2.0 + 30.0, p[1] * 2.0 + 10.0]);
        let [a, b, tx, ty] = similarity(&moved, &TEMPLATE);
        assert!((a - 0.5).abs() < 1e-4 && b.abs() < 1e-4);
        assert!((tx + 15.0).abs() < 1e-2 && (ty + 5.0).abs() < 1e-2);
    }

    #[test]
    fn a_rotated_face_is_brought_back() {
        let (s, c) = (0.3f32.sin(), 0.3f32.cos());
        let turned: [[f32; 2]; 5] =
            TEMPLATE.map(|p| [c * p[0] - s * p[1] + 50.0, s * p[0] + c * p[1] - 20.0]);
        let [a, b, ..] = similarity(&turned, &TEMPLATE);
        assert!((a - c).abs() < 1e-4 && (b + s).abs() < 1e-4);
    }

    #[test]
    fn the_crop_has_the_size_of_the_frame() {
        let image = RgbImage::from_pixel(300, 200, image::Rgb([10, 20, 30]));
        let landmarks = TEMPLATE.map(|p| [p[0] + 100.0, p[1] + 40.0]);
        let face = crop(&image, &landmarks);
        assert_eq!((face.width(), face.height()), (SIDE, SIDE));
        assert_eq!(face.get_pixel(56, 56).0, [10, 20, 30]);
    }
}

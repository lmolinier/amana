//! Thumbnails of the pictures the node decodes itself (JPEG, PNG, GIF, WebP, BMP).
//!
//! What decoding takes is worked out from the start of the file before anything is decoded
//! ([`plan`]), so that the caller can wait for that much memory ([`crate::gate`]). A JPEG, nearly
//! every picture there is, is decoded straight to a fraction of its size.

use std::io::Cursor;

use image::{
    imageops::FilterType, metadata::Orientation, DynamicImage, ImageDecoder, ImageReader, Limits,
};

use crate::{
    gate, jpeg,
    meta::{self, Meta},
};

/// The thumbnail fits in a square of this many pixels.
pub(crate) const SIDE: u32 = amana_node::sheets::SIDE;
const QUALITY: u8 = 75;

/// No side of a picture is longer than this (the most a JPEG can say): a header that claims more is
/// refused before anything is allocated. What a picture costs is its pixels, not its longest side:
/// a panorama of 18 000 pixels across is a few megabytes to reduce, and the memory budget
/// ([`gate`]) is what keeps the large ones one at a time.
const MAX_SIDE: u32 = 65_535;
/// How much of the start of a file is looked at to size the job. The frame header of a JPEG comes
/// after the EXIF block and the colour profile, a few hundred kilobytes at the very most.
pub(crate) const PREFIX: usize = 1 << 20;

/// The most of the start of a JPEG read to find its frame header, when the metadata in front of it
/// is long: phones put megabytes there (a depth map in the XMP, several profiles).
pub(crate) const MAX_PREFIX: usize = 8 << 20;

/// Whether `prefix`, read up to `asked` bytes, stops before the frame header of a JPEG: the start
/// is to be read again, longer.
pub(crate) fn needs_more(prefix: &[u8], asked: usize) -> bool {
    prefix.len() >= asked
        && asked < MAX_PREFIX
        && prefix.starts_with(&[0xFF, 0xD8])
        && jpeg::header(prefix).is_none()
}

/// How a picture is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// A JPEG straight to a fraction of its size.
    Reduced,
    /// The whole picture, then shrunk.
    Whole,
}

/// What will be done with a picture, and the memory it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    how: How,
    width: u32,
    height: u32,
    /// Bytes, counting the file itself: what to ask of the gate.
    pub cost: usize,
}

/// Works out how a picture will be decoded and what that takes, from the start of its file
/// (`prefix`) and its whole size. An error says why it is not worth decoding.
pub(crate) fn plan(prefix: &[u8], file_size: u64) -> Result<Plan, String> {
    let file = usize::try_from(file_size).unwrap_or(usize::MAX);
    let plan = if let Some(h) = jpeg::header(prefix) {
        refuse_oversize(h.width, h.height)?;
        let pixels = h.width as usize * h.height as usize;
        if h.components == 4 {
            // CMYK: the decoder that reduces does not make it.
            Plan {
                how: How::Whole,
                width: h.width,
                height: h.height,
                cost: file.saturating_add(pixels.saturating_mul(8)),
            }
        } else {
            // The reduction is the largest of one, two, four, eight that keeps 256 pixels.
            let longest = h.width.max(h.height);
            let reduction = [8usize, 4, 2, 1]
                .into_iter()
                .find(|r| longest as usize / r >= SIDE as usize)
                .unwrap_or(1);
            let kept = if h.progressive {
                // A progressive picture is made whole in coefficients before it is reduced.
                pixels.saturating_mul(7)
            } else {
                pixels / (reduction * reduction) * 3
            };
            Plan {
                how: How::Reduced,
                width: h.width,
                height: h.height,
                cost: file.saturating_add(kept).saturating_add(6 << 20),
            }
        }
    } else {
        let reader = ImageReader::new(Cursor::new(prefix))
            .with_guessed_format()
            .map_err(|e| e.to_string())?;
        let (width, height) = reader
            .into_decoder()
            .map_err(|e| e.to_string())?
            .dimensions();
        refuse_oversize(width, height)?;
        // Decoded (RGBA at worst), then a copy to shrink from.
        let pixels = width as usize * height as usize;
        Plan {
            how: How::Whole,
            width,
            height,
            cost: file.saturating_add(pixels.saturating_mul(6)),
        }
    };
    if plan.cost > gate::largest() {
        return Err(format!(
            "{}x{} needs {} MB to decode: too large",
            plan.width,
            plan.height,
            plan.cost >> 20
        ));
    }
    Ok(plan)
}

fn refuse_oversize(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(format!("a picture of {width}x{height} is not decoded"));
    }
    Ok(())
}

/// The thumbnail (JPEG) and the description of a picture.
///
/// The picture is shrunk before it is turned to its upright position: a rotated copy of the full
/// picture would cost as much as the picture itself.
pub(crate) fn generate(bytes: &[u8], plan: &Plan) -> Result<(Vec<u8>, Meta), String> {
    let (orientation, mut description) = meta::read(bytes);
    let image = match plan.how {
        How::Reduced => match jpeg::decode_reduced(bytes, SIDE as u16) {
            Ok(image) => image,
            // A kind of JPEG the reducing decoder does not make: the long way.
            Err(_) => decode_whole(bytes)?,
        },
        How::Whole => decode_whole(bytes)?,
    };
    let (width, height) = if turns(orientation) {
        (plan.height, plan.width)
    } else {
        (plan.width, plan.height)
    };
    description.width = width;
    description.height = height;
    Ok((finish(image, orientation)?, description))
}

fn decode_whole(bytes: &[u8]) -> Result<DynamicImage, String> {
    let mut limits = Limits::default();
    limits.max_alloc = Some(gate::largest() as u64);
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())
}

/// Does the camera's orientation turn the picture on its side?
pub(crate) fn turns(orientation: u32) -> bool {
    (5..=8).contains(&orientation)
}

/// Shrinks a decoded picture to fit the thumbnail's square, turns it upright, and encodes it.
pub(crate) fn finish(image: DynamicImage, orientation: u32) -> Result<Vec<u8>, String> {
    let mut small = if image.width() > SIDE || image.height() > SIDE {
        image.resize(SIDE, SIDE, FilterType::Triangle)
    } else {
        image
    };
    if let Some(o) = u8::try_from(orientation)
        .ok()
        .and_then(Orientation::from_exif)
    {
        small.apply_orientation(o);
    }
    jpeg::encode(&small.to_rgb8(), QUALITY)
}

/// A thumbnail from a whole file in memory, without waiting for the memory budget (tests, and
/// small things).
#[cfg(test)]
pub(crate) fn of_bytes(bytes: &[u8]) -> Result<(Vec<u8>, Meta), String> {
    let plan = plan(&bytes[..bytes.len().min(PREFIX)], bytes.len() as u64)?;
    generate(bytes, &plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let image =
            image::RgbImage::from_fn(width, height, |x, y| image::Rgb([x as u8, y as u8, 7]));
        DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn jpeg_of(width: u32, height: u32) -> Vec<u8> {
        let image =
            image::RgbImage::from_fn(width, height, |x, y| image::Rgb([x as u8, y as u8, 7]));
        jpeg::encode(&image, 85).unwrap()
    }

    #[test]
    fn a_jpeg_with_megabytes_of_metadata_in_front_is_planned_from_a_longer_start() {
        // A portrait photo of a phone: the depth map travels in the XMP, in segments, before the picture.
        let plain = jpeg_of(800, 600);
        let mut bytes = plain[..2].to_vec();
        for _ in 0..20 {
            let mut segment = vec![0xFF, 0xE1, 0xFF, 0xF0];
            segment.extend(std::iter::repeat_n(b'x', 0xFFF0 - 2));
            bytes.extend(segment);
        }
        bytes.extend(&plain[2..]);
        assert!(bytes.len() > PREFIX);

        let short = &bytes[..PREFIX];
        assert!(
            needs_more(short, PREFIX),
            "the start stops before the header"
        );
        let longer = &bytes[..bytes.len().min(2 * PREFIX)];
        assert!(!needs_more(longer, 2 * PREFIX));
        let planned = plan(longer, bytes.len() as u64).unwrap();
        let (jpeg, meta) = generate(&bytes, &planned).unwrap();
        assert_eq!((meta.width, meta.height), (800, 600));
        assert!(image::load_from_memory(&jpeg).is_ok());
        // A file that is not a JPEG is not read again.
        assert!(!needs_more(&png(10, 10), 10));
    }

    #[test]
    fn a_panorama_wider_than_it_was_ever_allowed_is_reduced_for_little() {
        let bytes = jpeg_of(18_000, 300);
        let planned = plan(&bytes, bytes.len() as u64).unwrap();
        assert_eq!(planned.how, How::Reduced);
        assert!(planned.cost < 32 << 20, "{} bytes", planned.cost);
        let (jpeg, meta) = generate(&bytes, &planned).unwrap();
        assert_eq!((meta.width, meta.height), (18_000, 300));
        let thumb = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (256, 4));
    }

    #[test]
    fn a_picture_with_a_side_beyond_the_limit_is_refused_before_it_is_decoded() {
        let big = png(MAX_SIDE + 1, 2);
        assert!(plan(&big, big.len() as u64).is_err());
        assert!(of_bytes(&big).is_err());
    }

    #[test]
    fn a_big_picture_gives_a_small_thumbnail_and_keeps_its_own_size_in_the_description() {
        let (jpeg, meta) = of_bytes(&png(5000, 3500)).unwrap();
        assert_eq!((meta.width, meta.height), (5000, 3500));
        let thumb = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (256, 179));
    }

    #[test]
    fn a_jpeg_is_decoded_reduced_and_costs_little() {
        let bytes = jpeg_of(4000, 3000);
        let planned = plan(&bytes, bytes.len() as u64).unwrap();
        assert_eq!(planned.how, How::Reduced);
        // Far less than the 36 MB of the whole picture decoded.
        assert!(planned.cost < 16 << 20, "{} bytes", planned.cost);
        let (jpeg, meta) = generate(&bytes, &planned).unwrap();
        assert_eq!((meta.width, meta.height), (4000, 3000));
        let thumb = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (256, 192));
    }

    #[test]
    fn a_picture_that_would_take_too_much_to_decode_is_refused() {
        // 16000 x 16000 is under the side limit and over what a decode may take.
        let header = {
            let mut p = png(8, 8);
            p[16..20].copy_from_slice(&16_000u32.to_be_bytes());
            p[20..24].copy_from_slice(&16_000u32.to_be_bytes());
            p
        };
        assert!(plan(&header[..64], 1000).is_err());
    }

    #[test]
    fn a_small_picture_is_not_enlarged() {
        let (jpeg, meta) = of_bytes(&png(100, 50)).unwrap();
        let thumb = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (100, 50));
        assert_eq!((meta.width, meta.height), (100, 50));
    }
}

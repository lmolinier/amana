use std::io::Cursor;

use image::{
    codecs::jpeg::JpegEncoder, imageops::FilterType, metadata::Orientation, DynamicImage,
    ImageDecoder, ImageReader, Limits,
};

use crate::meta::{self, Meta};

/// The thumbnail fits in a square of this many pixels.
const SIDE: u32 = amana_node::sheets::SIDE;
const QUALITY: u8 = 75;

/// No side of a picture is longer than this: a header that claims more is refused before anything
/// is allocated (a 100 MP phone photo is about 11 600 pixels wide).
const MAX_SIDE: u32 = 16_384;
/// Pictures with more pixels than this (a 16 MP photo is 48 MB once decoded) are decoded one at a
/// time: three of them at once, with a rotated copy each, would fill a small machine.
const BIG_PIXELS: u64 = 16_000_000;
/// What the decoder may allocate for one picture.
const MAX_ALLOC: u64 = 320 * 1024 * 1024;

static BIG_DECODES: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The thumbnail (JPEG) and the description of a picture.
///
/// The picture is shrunk before it is turned to its upright position: a rotated copy of the full
/// picture would cost as much as the picture itself.
pub(crate) fn generate(bytes: &[u8]) -> Result<(Vec<u8>, Meta), String> {
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().ok();
    let (width, height) = decoder.dimensions();
    // The size the picture has once upright.
    let turned = matches!(
        orientation,
        Some(
            Orientation::Rotate90
                | Orientation::Rotate270
                | Orientation::Rotate90FlipH
                | Orientation::Rotate270FlipH
        )
    );
    let (upright_width, upright_height) = if turned {
        (height, width)
    } else {
        (width, height)
    };

    let small = {
        let _one_at_a_time = if u64::from(width) * u64::from(height) > BIG_PIXELS {
            Some(BIG_DECODES.lock().unwrap_or_else(|e| e.into_inner()))
        } else {
            None
        };
        let image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
        if image.width() > SIDE || image.height() > SIDE {
            image.resize(SIDE, SIDE, FilterType::Triangle)
        } else {
            image
        }
    };
    let mut small = small;
    if let Some(o) = orientation {
        small.apply_orientation(o);
    }

    let (_, mut description) = meta::read(bytes);
    description.width = upright_width;
    description.height = upright_height;

    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, QUALITY)
        .encode_image(&small.to_rgb8())
        .map_err(|e| e.to_string())?;
    Ok((out, description))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image =
            image::RgbImage::from_fn(width, height, |x, y| image::Rgb([x as u8, y as u8, 7]));
        let mut out = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn a_picture_with_a_side_beyond_the_limit_is_refused_before_it_is_decoded() {
        assert!(generate(&png(MAX_SIDE + 1, 2)).is_err());
    }

    #[test]
    fn a_big_picture_gives_a_small_thumbnail_and_keeps_its_own_size_in_the_description() {
        let (jpeg, meta) = generate(&png(5000, 3500)).unwrap(); // 17.5 MP: the one-at-a-time path
        assert_eq!((meta.width, meta.height), (5000, 3500));
        let thumb = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (256, 179));
    }
}

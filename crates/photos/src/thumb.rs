use std::io::Cursor;

use image::{
    codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageDecoder, ImageReader,
    Limits,
};

use crate::meta::{self, Meta};

/// The thumbnail fits in a square of this many pixels.
const SIDE: u32 = 512;
const QUALITY: u8 = 80;

/// The thumbnail (JPEG) and the description of a picture.
pub(crate) fn generate(bytes: &[u8]) -> Result<(Vec<u8>, Meta), String> {
    let mut limits = Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        image.apply_orientation(o);
    }

    let (_, mut description) = meta::read(bytes);
    description.width = image.width();
    description.height = image.height();

    let small = if image.width() > SIDE || image.height() > SIDE {
        image.resize(SIDE, SIDE, FilterType::Triangle)
    } else {
        image
    };
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, QUALITY)
        .encode_image(&small.to_rgb8())
        .map_err(|e| e.to_string())?;
    Ok((out, description))
}

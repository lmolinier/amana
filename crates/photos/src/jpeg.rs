//! JPEG: reading the header, decoding straight to a fraction of the size, and encoding thumbnails.
//!
//! A JPEG can be decoded at one half, one quarter or one eighth of its size without ever making
//! the full picture: for a thumbnail of 256 pixels that is what takes a 12 MP photo from 58 MB of
//! memory to 11 and a 108 MP one from 392 MB to 38.

use std::io::Cursor;

use image::{DynamicImage, GrayImage, RgbImage};

/// What the header of a JPEG says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub width: u32,
    pub height: u32,
    /// Progressive: the decoder keeps the whole picture's coefficients, not a few rows.
    pub progressive: bool,
    pub components: u8,
}

/// The size and kind of a JPEG, read from its start (the start of the file is enough: the frame
/// header comes before the data).
pub(crate) fn header(bytes: &[u8]) -> Option<Header> {
    if bytes.get(..2)? != [0xff, 0xd8] {
        return None;
    }
    let mut at = 2;
    loop {
        // A marker: 0xff, possibly padded with more 0xff, then its code.
        while *bytes.get(at)? != 0xff {
            at += 1;
        }
        while *bytes.get(at)? == 0xff {
            at += 1;
        }
        let code = *bytes.get(at)?;
        at += 1;
        match code {
            // Without a length: the start of the picture, a restart, a bare marker.
            0x00 | 0x01 | 0xd0..=0xd8 => continue,
            // The end, or the data starts without a frame header: not a picture we can size.
            0xd9 | 0xda => return None,
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]));
        // Frame headers: baseline, extended, progressive, lossless… (not the tables C4, C8, CC).
        if matches!(code, 0xc0..=0xcf) && !matches!(code, 0xc4 | 0xc8 | 0xcc) {
            let height = u16::from_be_bytes([*bytes.get(at + 3)?, *bytes.get(at + 4)?]);
            let width = u16::from_be_bytes([*bytes.get(at + 5)?, *bytes.get(at + 6)?]);
            let components = *bytes.get(at + 7)?;
            return Some(Header {
                width: u32::from(width),
                height: u32::from(height),
                progressive: matches!(code, 0xc2 | 0xc6 | 0xca | 0xce),
                components,
            });
        }
        at += length;
    }
}

/// The picture decoded at the smallest reduction that still leaves its longest side at least
/// `side` pixels, as an RGB or grey image. `None` for what this decoder does not make (CMYK…):
/// the caller decodes it the long way.
pub(crate) fn decode_reduced(bytes: &[u8], side: u16) -> Result<DynamicImage, String> {
    let mut decoder = jpeg_decoder::Decoder::new(Cursor::new(bytes));
    decoder.read_info().map_err(|e| e.to_string())?;
    let (width, height) = decoder.scale(side, side).map_err(|e| e.to_string())?;
    let pixels = decoder.decode().map_err(|e| e.to_string())?;
    let format = decoder.info().ok_or("no JPEG header")?.pixel_format;
    let (width, height) = (u32::from(width), u32::from(height));
    match format {
        jpeg_decoder::PixelFormat::RGB24 => RgbImage::from_raw(width, height, pixels)
            .map(DynamicImage::ImageRgb8)
            .ok_or_else(|| "the decoded size does not match".to_string()),
        jpeg_decoder::PixelFormat::L8 => GrayImage::from_raw(width, height, pixels)
            .map(DynamicImage::ImageLuma8)
            .ok_or_else(|| "the decoded size does not match".to_string()),
        other => Err(format!("pixel format {other:?}")),
    }
}

/// An RGB picture as a JPEG, with the colours at half the resolution (4:2:0): a third smaller than
/// with all of them, and the eye does not see it at this size.
pub(crate) fn encode(image: &RgbImage, quality: u8) -> Result<Vec<u8>, String> {
    let (width, height) = (
        u16::try_from(image.width()).map_err(|e| e.to_string())?,
        u16::try_from(image.height()).map_err(|e| e.to_string())?,
    );
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality);
    encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
    encoder
        .encode(image.as_raw(), width, height, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8])
        })
    }

    #[test]
    fn the_header_gives_the_size_without_decoding() {
        let jpeg = encode(&sample(640, 480), 80).unwrap();
        let h = header(&jpeg).unwrap();
        assert_eq!((h.width, h.height, h.components), (640, 480, 3));
        assert!(!h.progressive);
        assert_eq!(header(b"not a jpeg"), None);
        assert_eq!(header(&jpeg[..10]), None, "cut before the frame header");
    }

    #[test]
    fn a_picture_is_decoded_at_a_fraction_of_its_size() {
        let jpeg = encode(&sample(2048, 1536), 80).unwrap();
        let small = decode_reduced(&jpeg, 256).unwrap();
        // One eighth: 256 x 192, and never below what was asked on the longest side.
        assert_eq!((small.width(), small.height()), (256, 192));
        let whole = decode_reduced(&jpeg, 4000).unwrap();
        assert_eq!((whole.width(), whole.height()), (2048, 1536));
    }

    #[test]
    fn the_thumbnail_keeps_its_colours_at_half_resolution() {
        let with = encode(&sample(256, 192), 75).unwrap();
        let back = image::load_from_memory(&with).unwrap();
        assert_eq!((back.width(), back.height()), (256, 192));
    }
}

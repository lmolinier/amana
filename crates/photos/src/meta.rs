use std::io::Cursor;

use exif::{In, Reader, Tag, Value};
use serde::{Deserialize, Serialize};

/// What is known of a picture, from its EXIF data and its size. Everything but the size is
/// optional: most pictures that do not come from a camera have none of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    /// Size after the camera's orientation is applied (what one sees).
    pub width: u32,
    pub height: u32,
    /// Date and time taken, local time, `YYYY-MM-DDTHH:MM:SS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aperture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iso: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focal_length: Option<String>,
    /// Where it was taken: latitude, longitude in degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gps: Option<(f64, f64)>,
    /// A video (the thumbnail is one of its pictures).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub video: bool,
    /// How long a video lasts, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<u32>,
}

/// The EXIF orientation (1 to 8) and the description of the picture.
pub(crate) fn read(bytes: &[u8]) -> (u32, Meta) {
    let mut meta = Meta::default();
    let Ok(exif) = Reader::new().read_from_container(&mut Cursor::new(bytes)) else {
        return (1, meta);
    };
    let text = |tag: Tag| {
        exif.get_field(tag, In::PRIMARY)
            .map(|f| {
                f.display_value()
                    .to_string()
                    .trim_matches('"')
                    .trim()
                    .to_string()
            })
            .filter(|s| !s.is_empty())
    };
    let orientation = exif
        .get_field(Tag::Orientation, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1);

    meta.taken = text(Tag::DateTimeOriginal)
        .or_else(|| text(Tag::DateTime))
        .and_then(|d| iso_date(&d));
    let make = text(Tag::Make);
    let model = text(Tag::Model);
    meta.camera = match (make, model) {
        (Some(make), Some(model)) if model.starts_with(&make) => Some(model),
        (Some(make), Some(model)) => Some(format!("{make} {model}")),
        (None, Some(one)) | (Some(one), None) => Some(one),
        (None, None) => None,
    };
    meta.lens = text(Tag::LensModel);
    meta.exposure = text(Tag::ExposureTime).map(|e| format!("{e} s"));
    meta.aperture = text(Tag::FNumber);
    meta.focal_length = text(Tag::FocalLength);
    meta.iso = exif
        .get_field(Tag::PhotographicSensitivity, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0));
    meta.gps = coordinates(&exif);
    (orientation, meta)
}

/// `2024:07:14 15:03:22` → `2024-07-14T15:03:22`.
fn iso_date(exif_date: &str) -> Option<String> {
    let (date, time) = exif_date.split_once(' ')?;
    let date = date.replace(':', "-");
    let ok = date.len() == 10 && time.len() == 8 && !date.starts_with("0000");
    ok.then(|| format!("{date}T{time}"))
}

fn coordinates(exif: &exif::Exif) -> Option<(f64, f64)> {
    let degrees = |tag, reference| {
        let field = exif.get_field(tag, In::PRIMARY)?;
        let Value::Rational(parts) = &field.value else {
            return None;
        };
        if parts.len() < 3 {
            return None;
        }
        let value = parts[0].to_f64() + parts[1].to_f64() / 60.0 + parts[2].to_f64() / 3600.0;
        let r = exif
            .get_field(reference, In::PRIMARY)?
            .display_value()
            .to_string();
        let negative = r.contains('S') || r.contains('W');
        Some(if negative { -value } else { value })
    };
    let lat = degrees(Tag::GPSLatitude, Tag::GPSLatitudeRef)?;
    let lon = degrees(Tag::GPSLongitude, Tag::GPSLongitudeRef)?;
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_become_iso() {
        assert_eq!(
            iso_date("2024:07:14 15:03:22").as_deref(),
            Some("2024-07-14T15:03:22")
        );
        assert_eq!(iso_date("0000:00:00 00:00:00"), None);
        assert_eq!(iso_date("garbage"), None);
    }

    #[test]
    fn a_picture_without_exif_has_no_metadata() {
        let (orientation, meta) = read(b"not a picture at all");
        assert_eq!(orientation, 1);
        assert_eq!(meta, Meta::default());
    }

    /// A JPEG that holds nothing but an EXIF block: make, orientation 6, date taken.
    fn jpeg_with_exif() -> Vec<u8> {
        let mut t: Vec<u8> = b"MM\x00\x2a\x00\x00\x00\x08".to_vec();
        t.extend([0, 3]); // IFD0: three entries
        t.extend([0x01, 0x0f, 0, 2, 0, 0, 0, 6, 0, 0, 0, 50]); // Make, "Canon", at 50
        t.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0]); // Orientation 6
        t.extend([0x87, 0x69, 0, 4, 0, 0, 0, 1, 0, 0, 0, 56]); // Exif IFD at 56
        t.extend([0, 0, 0, 0]); // no next IFD
        t.extend(b"Canon\0");
        t.extend([0, 1]); // Exif IFD: one entry
        t.extend([0x90, 0x03, 0, 2, 0, 0, 0, 20, 0, 0, 0, 74]); // DateTimeOriginal at 74
        t.extend([0, 0, 0, 0]);
        t.extend(b"2024:07:14 15:03:22\0");
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(t);
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe1];
        jpeg.extend(((app1.len() + 2) as u16).to_be_bytes());
        jpeg.extend(app1);
        jpeg.extend([0xff, 0xd9]);
        jpeg
    }

    #[test]
    fn the_date_the_camera_and_the_orientation_are_read() {
        let (orientation, meta) = read(&jpeg_with_exif());
        assert_eq!(orientation, 6);
        assert_eq!(meta.taken.as_deref(), Some("2024-07-14T15:03:22"));
        assert_eq!(meta.camera.as_deref(), Some("Canon"));
    }
}

//! `places`: where each picture was taken, from the GPS position in its EXIF data.
//!
//! The record is `{"lat":…,"lon":…,"cell":"…"}`. `cell` is a square of about five kilometres, the
//! same for the pictures taken around the same place: the map groups by it without computing
//! distances, and the events of the next step use it to tell that two days are in the same town.
//! Naming the place (reverse geocoding) comes later, as another version of this indexer or
//! another kind.

use serde::{Deserialize, Serialize};

use super::{Indexer, Input};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub lat: f64,
    pub lon: f64,
    pub cell: String,
}

/// Cells per degree: 1/20° is 5.5 km of latitude.
const CELLS_PER_DEGREE: f64 = 20.0;

pub fn cell_of(lat: f64, lon: f64) -> String {
    format!(
        "{}:{}",
        (lat * CELLS_PER_DEGREE).floor() as i32,
        (lon * CELLS_PER_DEGREE).floor() as i32
    )
}

pub struct Places;

impl Indexer for Places {
    fn kind(&self) -> &'static str {
        "places"
    }

    fn version(&self) -> u32 {
        1
    }

    fn by_default(&self) -> bool {
        true
    }

    fn process(&self, input: &Input) -> Result<Vec<u8>, String> {
        let Some((lat, lon)) = input.meta.gps else {
            return Ok(Vec::new());
        };
        let round = |v: f64| (v * 1e5).round() / 1e5;
        let place = Place {
            lat: round(lat),
            lon: round(lon),
            cell: cell_of(lat, lon),
        };
        serde_json::to_vec(&place).map_err(|e| e.to_string())
    }
}

/// The place of a picture, from its record.
pub fn parse(body: &[u8]) -> Option<Place> {
    serde_json::from_slice(body).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearby_pictures_share_a_cell_and_far_ones_do_not() {
        assert_eq!(cell_of(48.8566, 2.3522), cell_of(48.8600, 2.3600));
        assert_ne!(cell_of(48.8566, 2.3522), cell_of(45.7640, 4.8357));
        assert_eq!(cell_of(-33.92, -70.72), cell_of(-33.921, -70.721));
    }
}

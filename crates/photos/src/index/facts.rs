//! `facts`: what the search needs to know of a picture besides where its file is: when it was
//! taken, and with what. The record is `{"t":"2026-06-14T12:00:00","c":"camera","l":"lens"}`, a
//! field missing when it is not known. Kept apart from the thumbnail sheets so that a search reads
//! a few hundred kilobytes, not every thumbnail.

use super::{Indexer, Input};

pub struct Facts;

impl Indexer for Facts {
    fn kind(&self) -> &'static str {
        "facts"
    }

    fn version(&self) -> u32 {
        1
    }

    fn by_default(&self) -> bool {
        true
    }

    fn process(&self, input: &Input) -> Result<Vec<u8>, String> {
        let m = input.meta;
        let mut fields = serde_json::Map::new();
        for (key, value) in [("t", &m.taken), ("c", &m.camera), ("l", &m.lens)] {
            if let Some(v) = value {
                fields.insert(key.into(), v.clone().into());
            }
        }
        if fields.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::to_vec(&fields).map_err(|e| e.to_string())
    }
}

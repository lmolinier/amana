//! `geo`: the name of the place a picture was taken, from its GPS position, found in the list of
//! cities that is part of the node ([`amana_node::geo`]): nothing is asked of any service.
//!
//! The record is `{"c":"Montrouge","k":"FR","m":"Paris"}`: the nearest city, its country code, and
//! the big city nearby when it is another one (`m`), so that a picture taken in a suburb is found
//! under both names. A picture with no position, or far from any city, has an empty record.

use super::{Indexer, Input};

pub struct Geo;

impl Indexer for Geo {
    fn kind(&self) -> &'static str {
        "geo"
    }

    /// Goes up with the list of cities as well as with this code.
    fn version(&self) -> u32 {
        amana_node::geo::VERSION
    }

    fn by_default(&self) -> bool {
        true
    }

    fn process(&self, input: &Input) -> Result<Vec<u8>, String> {
        let Some((lat, lon)) = input.meta.gps else {
            return Ok(Vec::new());
        };
        let Some((city, big)) = amana_node::geo::near(lat, lon) else {
            return Ok(Vec::new());
        };
        let mut fields = serde_json::Map::new();
        fields.insert("c".into(), city.name.clone().into());
        fields.insert("k".into(), city.cc.clone().into());
        if let Some(big) = big {
            fields.insert("m".into(), big.name.clone().into());
        }
        serde_json::to_vec(&fields).map_err(|e| e.to_string())
    }
}

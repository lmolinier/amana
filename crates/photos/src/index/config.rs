//! What a person decides about the indexes of a space: which are on, and how they behave.
//!
//! One small file, `.index/config.json`, an ordinary file of the space: any device allowed to
//! write in the space can change it (the node that owns the space reads it before each pass and
//! does what it says), and it is replicated with the rest.

use std::collections::BTreeMap;

use amana_node::{Node, NodeError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::store::DIR;

/// The path of the configuration in the space.
pub const PATH: &str = ".index/config.json";

/// The settings of one kind of index.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KindConfig {
    /// `None`: what the indexer is on by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// What only that indexer understands (a threshold, a language, a model…).
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub kinds: BTreeMap<String, KindConfig>,
}

impl Config {
    /// The configuration of a space; the default one when there is none or it is unreadable.
    pub fn load(node: &Node, space: &str) -> Self {
        let mut bytes = Vec::new();
        if node.read_file(space, PATH, &mut bytes).is_err() {
            return Self::default();
        }
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    pub fn save(&self, node: &Node, space: &str) -> Result<(), NodeError> {
        let json = serde_json::to_vec_pretty(self).unwrap_or_default();
        node.add_file(space, PATH, json.as_slice())?;
        Ok(())
    }

    pub fn enabled(&self, kind: &str, by_default: bool) -> bool {
        self.kinds
            .get(kind)
            .and_then(|k| k.enabled)
            .unwrap_or(by_default)
    }

    pub fn params(&self, kind: &str) -> Value {
        self.kinds
            .get(kind)
            .map_or(Value::Null, |k| k.params.clone())
    }

    pub fn set_enabled(&mut self, kind: &str, on: bool) {
        self.kinds.entry(kind.to_string()).or_default().enabled = Some(on);
    }

    pub fn set_params(&mut self, kind: &str, params: Value) {
        self.kinds.entry(kind.to_string()).or_default().params = params;
    }
}

/// Whether a path of the space is the configuration or a correction: what a pass must look at
/// again when it changes (the rest of `.index/` is the node's own output).
pub fn is_input(path: &str) -> bool {
    path == PATH || path.starts_with(&format!("{DIR}/_user/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_round_trip_and_default_when_absent() {
        let mut c = Config::default();
        assert!(!c.enabled("faces", false) && c.enabled("places", true));
        c.set_enabled("faces", true);
        c.set_params("faces", serde_json::json!({"min_size": 40}));
        let back: Config = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        assert!(back.enabled("faces", false));
        assert_eq!(back.params("faces")["min_size"], 40);
        assert_eq!(back.params("places"), Value::Null);
    }

    #[test]
    fn only_the_inputs_are_inputs() {
        assert!(is_input(".index/config.json"));
        assert!(is_input(".index/_user/faces/1.json"));
        assert!(!is_input(".index/places/2026/05.rec"));
        assert!(!is_input("photos/a.jpg"));
    }
}

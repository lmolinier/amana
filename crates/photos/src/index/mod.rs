//! Indexes: what is known of the pictures of a space beyond their thumbnails, computed by the
//! node in the background and kept in the space.
//!
//! The gallery (the app) never computes anything: it asks, and it decides what is on. The node
//! that owns a space looks at its pictures once their thumbnails exist and, for each
//! [`Indexer`] that is on, makes the record of every picture that has none (or a record of an
//! older version of the indexer). The records are ordinary files of the space under `.index/`
//! (see [`store`]), so they are encrypted and replicated like the thumbnails: a phone, a reader
//! of a share, another host all get them without computing them.
//!
//! Three things live next to the records, because a model is never right every time:
//! - [`config`]: which indexes are on, and their settings;
//! - [`corrections`]: what a person says is wrong, kept apart so that making an index again
//!   never loses it;
//! - the version of each record, so that a better model replaces the older records, and only
//!   them.

pub mod config;
pub mod corrections;
pub mod faces;
pub mod facts;
pub mod geo;
pub mod places;
mod runner;

pub use amana_node::index_store as store;
pub use config::Config;
pub use corrections::Correction;
pub use runner::{pass, IndexHook};
pub use store::{Record, Store, DIR};

use crate::Meta;

/// What an indexer is given for one picture.
pub struct Input<'a> {
    /// Content hash of the picture, as it is named in the records.
    pub stem: &'a str,
    pub meta: &'a Meta,
    /// The thumbnail (JPEG, at most [`amana_node::sheets::SIDE`] pixels): enough for models that
    /// look at a small image, and free.
    pub thumbnail: &'a [u8],
    /// The settings of this kind in the space's configuration (`null` when there are none).
    pub params: &'a serde_json::Value,
    /// Reads the file of the picture itself, for what needs its pixels at full size (costly: it
    /// comes from the disk, or from the network).
    pub original: &'a dyn Fn() -> Result<Vec<u8>, String>,
}

/// A kind of index.
pub trait Indexer: Send + Sync {
    /// Names its folder and its settings: `places`, `faces`… Never changes.
    fn kind(&self) -> &'static str;

    /// Goes up when the records it makes are better (a new model, a bug fixed): the older ones
    /// are made again.
    fn version(&self) -> u32;

    /// Whether it is on in a space that has not said. What is costly, or sees people, is off.
    fn by_default(&self) -> bool {
        false
    }

    /// Whether it reads the original file (see [`Input::original`]): the pass then knows where
    /// the pictures are, which costs a walk of the space.
    fn needs_original(&self) -> bool {
        false
    }

    /// The record of one picture: empty when there is nothing to note (it will not be looked at
    /// again until the version changes). An error leaves it for a later pass.
    fn process(&self, input: &Input) -> Result<Vec<u8>, String>;
}

/// The indexers the node has.
pub fn standard() -> Vec<Box<dyn Indexer>> {
    let mut all: Vec<Box<dyn Indexer>> = vec![
        Box::new(places::Places),
        Box::new(facts::Facts),
        Box::new(geo::Geo),
    ];
    // Only when its models are there (see [`faces`]): an index that cannot work is not offered.
    if let Some(found) = faces::Faces::from_env() {
        all.push(Box::new(found));
    }
    all
}

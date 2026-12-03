//! External plugins: programs that react to the changes in the files of a node.
//!
//! A plugin is a program the daemon starts and talks to in lines of JSON, over the program's
//! standard input and output (protocol `file-events/1`, written down in `docs/plugins.md`). The
//! daemon tells it what changed; the plugin asks the daemon to list, read, write or remove files.
//! The plugin never touches the daemon's data: it only has what the daemon hands it, in the spaces
//! it was given.
//!
//! Each plugin is declared, with the spaces it may work on, in a `plugins.toml` file:
//!
//! ```toml
//! [[plugin]]
//! name = "ocr"
//! command = ["/usr/local/bin/ocr-plugin", "--lang", "fra"]
//! spaces = ["documents"]
//! events = ["added", "moved"]      # optional: all by default
//! ```
//!
//! A plugin runs with the rights of the daemon, in a scratch directory of its own: this is not a
//! sandbox, so only install programs you trust.

mod protocol;
mod runner;
mod spec;

pub use runner::ExternalPlugin;
pub use spec::{load, parse, PluginSpec};

/// The name of the protocol, as announced to a plugin.
pub const PROTOCOL: &str = "file-events/1";

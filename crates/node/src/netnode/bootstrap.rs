//! The bootstrap list, kept fresh by the node: directory nodes to start from.
//!
//! The list is signed (see `amana-bootstrap`); the node fetches it when the network starts and
//! then a day apart (ten minutes after a failure), and hands its directory nodes to the book. The
//! last list accepted is cached, so a node that starts offline still knows where to begin. The
//! thread ends with the network (its wake-up channel is dropped).

use std::{
    path::PathBuf,
    sync::{mpsc, Weak},
    time::Duration,
};

use amana_crypto::VerifyingKey;

use crate::Node;

const REFRESH_EVERY: Duration = Duration::from_secs(24 * 3600);
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(600);

/// Where the signed list comes from and how it is checked.
#[derive(Clone, Debug)]
pub struct BootstrapOptions {
    /// URL of the list.
    pub url: String,
    /// Key the list must be signed with.
    pub key: VerifyingKey,
    /// File where the last accepted list is kept.
    pub cache: PathBuf,
    /// Told what the node learned (a new list, a failure); the daemon prints it.
    pub report: fn(&str),
}

impl BootstrapOptions {
    /// The directory nodes of the cached list, if it is still valid.
    pub(crate) fn cached_directory_nodes(&self, now: u64) -> Vec<String> {
        amana_bootstrap::Cache { path: &self.cache }
            .load(&self.key, now)
            .map(|list| list.directory_nodes)
            .unwrap_or_default()
    }
}

impl Node {
    /// Refreshes the list now and then, until the network stops (sender dropped).
    pub(crate) fn spawn_bootstrap_refresh(
        weak: Weak<Node>,
        options: BootstrapOptions,
        wake: mpsc::Receiver<()>,
    ) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("amana-bootstrap".into())
            .spawn(move || {
                let mut last_serial = 0;
                let mut wait = Duration::ZERO;
                while !matches!(
                    wake.recv_timeout(wait),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                ) {
                    let Some(node) = weak.upgrade() else { break };
                    wait = crate::survive::round("bootstrap", || {
                        let cache = amana_bootstrap::Cache {
                            path: &options.cache,
                        };
                        let now = node.clock.now().as_secs();
                        match amana_bootstrap::refresh(&options.url, &cache, &options.key, now) {
                            Ok(list) => {
                                let added = node.directory_add_nodes(&list.directory_nodes);
                                if list.serial != last_serial {
                                    last_serial = list.serial;
                                    (options.report)(&format!(
                                        "bootstrap list {}: {} directory node(s) ({added} new), {} relay(s)",
                                        list.serial,
                                        list.directory_nodes.len(),
                                        list.relays.len()
                                    ));
                                }
                                REFRESH_EVERY
                            }
                            Err(e) => {
                                (options.report)(&format!("bootstrap list: {e}"));
                                RETRY_AFTER_FAILURE
                            }
                        }
                    })
                    .unwrap_or(RETRY_AFTER_FAILURE);
                }
            })
            .map(|_| ())
    }
}

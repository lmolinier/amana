//! What is known about the connections, to explain a failure: which path a connection takes
//! (direct address, relay), how the relay answers, who connected to the control channel and how.
//!
//! The paths come from the transport itself, so they stay right behind a reverse proxy: the
//! address a client is *seen from* by the proxy is not what is reported, but the path the QUIC
//! connection actually uses (a direct address, or the relay's URL).

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime},
};

use amana_identity::DeviceId;
use amana_shared_kernel::LockExt;
use iroh::{endpoint::Connection, TransportAddr};

use crate::PathKind;

/// One path of a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathInfo {
    /// The path carrying the data now.
    pub selected: bool,
    pub kind: PathKind,
    /// `ip:port` of a direct path, URL of a relay.
    pub addr: String,
    pub rtt: Duration,
}

pub(crate) fn describe_paths(conn: &Connection) -> Vec<PathInfo> {
    conn.paths()
        .iter()
        .map(|p| {
            let (kind, addr) = match p.remote_addr() {
                TransportAddr::Ip(a) => (PathKind::Direct, a.to_string()),
                TransportAddr::Relay(url) => (PathKind::Relay, url.to_string()),
                other => (PathKind::Unknown, format!("{other:?}")),
            };
            PathInfo {
                selected: p.is_selected(),
                kind,
                addr,
                rtt: p.rtt(),
            }
        })
        .collect()
}

/// State of the connection to a relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayState {
    pub url: String,
    pub connected: bool,
    /// The last connection error, while it is not connected.
    pub error: Option<String>,
    /// Why the relay refused this node (a wrong or missing token), if it did.
    pub denied: Option<String>,
}

/// A connection to the control channel (a phone, a command line), live or recent.
#[derive(Clone, Debug)]
pub struct ControlSessionInfo {
    pub device: DeviceId,
    pub since: SystemTime,
    /// `None` while the connection is open.
    pub ended: Option<SystemTime>,
    /// Did the node accept this device's key? A refusal is the usual reason for "nothing works".
    pub authorized: bool,
    pub requests: u64,
    /// The paths now, or at the end of the connection.
    pub paths: Vec<PathInfo>,
}

pub(crate) struct ControlEntry {
    device: DeviceId,
    since: SystemTime,
    authorized: Mutex<bool>,
    pub(crate) requests: AtomicU64,
    conn: Connection,
    ended: Mutex<Option<(SystemTime, Vec<PathInfo>)>>,
}

impl ControlEntry {
    pub(crate) fn set_authorized(&self, ok: bool) {
        *self.authorized.locked() = ok;
    }

    pub(crate) fn request(&self) {
        self.requests.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn paths(&self) -> Vec<PathInfo> {
        describe_paths(&self.conn)
    }

    pub(crate) fn end(&self) {
        *self.ended.locked() = Some((SystemTime::now(), describe_paths(&self.conn)));
    }

    fn info(&self) -> ControlSessionInfo {
        let ended = self.ended.locked().clone();
        ControlSessionInfo {
            device: self.device,
            since: self.since,
            authorized: *self.authorized.locked(),
            requests: self.requests.load(Ordering::Relaxed),
            paths: match &ended {
                Some((_, paths)) => paths.clone(),
                None => describe_paths(&self.conn),
            },
            ended: ended.map(|(at, _)| at),
        }
    }
}

const KEPT: usize = 40;

/// The control connections seen lately: the open ones and the last closed ones.
#[derive(Default)]
pub(crate) struct ControlSessions {
    entries: Mutex<VecDeque<Arc<ControlEntry>>>,
}

impl ControlSessions {
    pub(crate) fn begin(&self, conn: &Connection, device: DeviceId) -> Arc<ControlEntry> {
        let entry = Arc::new(ControlEntry {
            device,
            since: SystemTime::now(),
            authorized: Mutex::new(false),
            requests: AtomicU64::new(0),
            conn: conn.clone(),
            ended: Mutex::new(None),
        });
        let mut entries = self.entries.locked();
        entries.push_front(entry.clone());
        // Closed ones go first when there are too many.
        while entries.len() > KEPT {
            match entries.iter().rposition(|e| e.ended.locked().is_some()) {
                Some(i) => {
                    entries.remove(i);
                }
                None => {
                    entries.pop_back();
                }
            }
        }
        entry
    }

    /// Newest first.
    pub(crate) fn list(&self) -> Vec<ControlSessionInfo> {
        self.entries.locked().iter().map(|e| e.info()).collect()
    }
}

/// The paths on one line, for a log: `direct 1.2.3.4:7653 (12 ms)*, relay https://… (40 ms)`; the
/// selected path is starred.
pub fn summary(paths: &[PathInfo]) -> String {
    if paths.is_empty() {
        return "none".into();
    }
    paths
        .iter()
        .map(|p| {
            format!(
                "{} {} ({} ms){}",
                match p.kind {
                    PathKind::Direct => "direct",
                    PathKind::Relay => "relay",
                    PathKind::Unknown => "other",
                },
                p.addr,
                p.rtt.as_millis(),
                if p.selected { "*" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

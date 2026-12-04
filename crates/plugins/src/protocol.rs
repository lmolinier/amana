//! The lines of JSON exchanged with a plugin.

use amana_node::FileEvent;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// What a plugin asks of the daemon. `req` is echoed in the reply, so that the plugin can match
/// them; without it, no reply is sent.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Op {
    /// The entries of a folder.
    List {
        space: String,
        #[serde(default)]
        path: String,
        req: Option<u64>,
    },
    /// Puts a file of the space in the scratch directory; the reply names it.
    Read {
        space: String,
        path: String,
        req: Option<u64>,
    },
    /// Writes a file of the scratch directory into the space.
    Write {
        space: String,
        path: String,
        from: String,
        req: Option<u64>,
    },
    Remove {
        space: String,
        path: String,
        req: Option<u64>,
    },
    /// Asks to be told about every file that already exists in the space: they come as `added`
    /// events, in batches, once the current batch is done. The reply says how many there are.
    Replay { space: String, req: Option<u64> },
    /// The plugin has finished with the batch `id`.
    Done { id: u64 },
}

pub(crate) fn hello(name: &str, scratch: &str) -> String {
    json!({"protocol": crate::PROTOCOL, "plugin": name, "scratch": scratch}).to_string()
}

pub(crate) fn event_json(event: &FileEvent) -> Value {
    match event {
        FileEvent::Added { space, path } => json!({"event": "added", "space": space, "path": path}),
        FileEvent::Removed { space, path } => {
            json!({"event": "removed", "space": space, "path": path})
        }
        FileEvent::Moved { space, from, to } => {
            json!({"event": "moved", "space": space, "from": from, "to": to})
        }
        FileEvent::Changed => json!({"event": "changed"}),
    }
}

pub(crate) fn batch(id: u64, events: &[FileEvent]) -> String {
    json!({"batch": id, "events": events.iter().map(event_json).collect::<Vec<_>>()}).to_string()
}

#[derive(Serialize)]
pub(crate) struct Reply {
    pub reply: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(flatten)]
    pub body: Value,
}

impl Reply {
    pub(crate) fn ok(req: u64, body: Value) -> Self {
        Reply {
            reply: req,
            error: None,
            body,
        }
    }

    pub(crate) fn err(req: u64, message: impl Into<String>) -> Self {
        Reply {
            reply: req,
            error: Some(message.into()),
            body: json!({}),
        }
    }

    pub(crate) fn line(&self) -> String {
        serde_json::to_string(self).expect("a reply is always serializable")
    }
}

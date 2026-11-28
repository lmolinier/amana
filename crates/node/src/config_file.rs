//! User settings stored as readable JSON in `state/` (mode `0600`).
//!
//! These files contain no secret: they stay in clear text so they can be re-read and
//! fixed by hand. A missing file yields the defaults; an unreadable file is an
//! error (it is not silently ignored).

use std::{fs, io, path::Path};

use amana_store_fs::private::write_atomic_private;
use serde::{de::DeserializeOwned, Serialize};

use crate::NodeError;

fn path(dir: &Path, file: &str) -> std::path::PathBuf {
    dir.join("state").join(file)
}

pub(crate) fn load<T: DeserializeOwned + Default>(dir: &Path, file: &str) -> Result<T, NodeError> {
    match fs::read(path(dir, file)) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| NodeError::Corrupted(format!("{file}: {e}")))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn save<T: Serialize>(dir: &Path, file: &str, value: &T) -> Result<(), NodeError> {
    let json = serde_json::to_vec_pretty(value)
        .map_err(|e| NodeError::Corrupted(format!("{file}: {e}")))?;
    write_atomic_private(&path(dir, file), &json)?;
    Ok(())
}

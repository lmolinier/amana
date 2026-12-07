//! The client's own key: a device key, created once and kept in a private file.

use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use amana_identity::{DeviceId, DeviceIdentity};

pub struct ClientKey(DeviceIdentity);

impl ClientKey {
    pub fn generate() -> Self {
        Self(DeviceIdentity::generate())
    }

    pub fn device_id(&self) -> DeviceId {
        self.0.id()
    }

    pub(crate) fn seed(&self) -> [u8; 32] {
        *self.0.expose_seed()
    }

    /// The key from its 32 bytes (what [`ClientKey::to_bytes`] gave): for an app that keeps the key
    /// itself, sealed by the system's secure hardware, instead of in a file.
    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        let seed = <[u8; 32]>::try_from(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a device key is 32 bytes"))?;
        Ok(Self(DeviceIdentity::from_seed(seed)))
    }

    /// The 32 bytes of the key. Secret: whoever has them is this device.
    pub fn to_bytes(&self) -> [u8; 32] {
        self.seed()
    }

    /// Reads the key file, or creates it (mode `0600`) if it does not exist.
    pub fn load_or_create(path: &Path) -> io::Result<Self> {
        match Self::load(path) {
            Ok(key) => Ok(key),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let key = Self::generate();
                key.save(path)?;
                Ok(key)
            }
            Err(e) => Err(e),
        }
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        let bytes = hex::decode(text.trim())
            .ok()
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: not a client key file", path.display()),
                )
            })?;
        Ok(Self(DeviceIdentity::from_seed(bytes)))
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        writeln!(file, "{}", hex::encode(self.0.expose_seed()))?;
        file.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_created_once_and_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("client.key");
        let first = ClientKey::load_or_create(&path).unwrap();
        let second = ClientKey::load_or_create(&path).unwrap();
        assert_eq!(first.device_id(), second.device_id());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "the key must be private");
        }
    }

    #[test]
    fn a_malformed_key_file_is_an_error_not_a_new_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.key");
        fs::write(&path, "not hex").unwrap();
        assert!(ClientKey::load_or_create(&path).is_err());
    }
}

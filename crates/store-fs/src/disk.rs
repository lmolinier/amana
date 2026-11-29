//! Free space of the file system that holds a directory.

use std::path::Path;

/// Size and free space of a file system, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskSpace {
    pub total: u64,
    /// Free for unprivileged users: what a daemon can really still write.
    pub free: u64,
}

/// The file system holding `path`, or `None` if it cannot be queried.
pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    let stat = rustix::fs::statvfs(path).ok()?;
    let unit = stat.f_frsize;
    Some(DiskSpace {
        total: stat.f_blocks.saturating_mul(unit),
        free: stat.f_bavail.saturating_mul(unit),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_existing_directory_has_a_size_and_free_space() {
        let dir = tempfile::tempdir().unwrap();
        let space = disk_space(dir.path()).expect("statvfs works on a temporary directory");
        assert!(space.total > 0);
        assert!(space.free <= space.total);
    }

    #[test]
    fn a_missing_directory_has_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(disk_space(&dir.path().join("missing")), None);
    }
}

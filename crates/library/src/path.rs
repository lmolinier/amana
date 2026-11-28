use std::fmt;

use crate::LibraryError;

const MAX_COMPONENT_BYTES: usize = 255;
const MAX_DEPTH: usize = 64;

/// Normalized path inside a space: `photos/2026/summer.jpg`.
///
/// The empty path denotes the root. Empty components, `.` and `..`, control
/// characters and overly long components are rejected.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct SpacePath(Vec<String>);

impl SpacePath {
    pub fn root() -> Self {
        Self::default()
    }

    pub fn parse(raw: &str) -> Result<Self, LibraryError> {
        let trimmed = raw.trim_matches('/');
        if trimmed.is_empty() {
            return Ok(Self::root());
        }
        let components: Vec<String> = trimmed.split('/').map(str::to_owned).collect();
        if components.len() > MAX_DEPTH {
            return Err(LibraryError::InvalidPath("too deep".into()));
        }
        for c in &components {
            if c.is_empty() || c == "." || c == ".." {
                return Err(LibraryError::InvalidPath(format!(
                    "forbidden component in '{raw}'"
                )));
            }
            if c.len() > MAX_COMPONENT_BYTES || c.chars().any(char::is_control) {
                return Err(LibraryError::InvalidPath(format!(
                    "invalid component in '{raw}'"
                )));
            }
        }
        Ok(Self(components))
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn components(&self) -> &[String] {
        &self.0
    }

    pub fn file_name(&self) -> Option<&str> {
        self.0.last().map(String::as_str)
    }

    /// Rejects the root, for operations that target a specific entry.
    pub(crate) fn require_entry(&self, raw: &str) -> Result<(), LibraryError> {
        if self.is_root() {
            Err(LibraryError::InvalidPath(format!(
                "'{raw}' denotes the root"
            )))
        } else {
            Ok(())
        }
    }
}

impl fmt::Display for SpacePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.join("/"))
    }
}

impl fmt::Debug for SpacePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SpacePath({self})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_slashes() {
        assert_eq!(SpacePath::parse("/a/b/c/").unwrap().to_string(), "a/b/c");
        assert!(SpacePath::parse("").unwrap().is_root());
        assert!(SpacePath::parse("/").unwrap().is_root());
    }

    #[test]
    fn rejects_dangerous_components() {
        for bad in ["a//b", "a/./b", "../x", "a/..", "a/\0b", "a/\nb"] {
            assert!(SpacePath::parse(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(SpacePath::parse(&"x".repeat(256)).is_err());
        assert!(SpacePath::parse(&vec!["d"; 65].join("/")).is_err());
    }

    #[test]
    fn accepts_unicode_names() {
        let p = SpacePath::parse("photos/夏 2026/кофе.jpg").unwrap();
        assert_eq!(p.file_name(), Some("кофе.jpg"));
        assert_eq!(p.components().len(), 3);
    }
}

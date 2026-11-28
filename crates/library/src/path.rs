use std::fmt;

use crate::LibraryError;

const MAX_COMPONENT_BYTES: usize = 255;
const MAX_DEPTH: usize = 64;

/// Chemin normalisé à l'intérieur d'un espace: `photos/2026/ete.jpg`.
///
/// Le chemin vide désigne la racine. Les composants vides, `.` et `..`, les
/// caractères de contrôle et les composants trop longs sont refusés.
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
            return Err(LibraryError::InvalidPath("trop profond".into()));
        }
        for c in &components {
            if c.is_empty() || c == "." || c == ".." {
                return Err(LibraryError::InvalidPath(format!(
                    "composant interdit dans « {raw} »"
                )));
            }
            if c.len() > MAX_COMPONENT_BYTES || c.chars().any(char::is_control) {
                return Err(LibraryError::InvalidPath(format!(
                    "composant invalide dans « {raw} »"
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

    /// Refuse la racine, pour les opérations qui visent une entrée précise.
    pub(crate) fn require_entry(&self, raw: &str) -> Result<(), LibraryError> {
        if self.is_root() {
            Err(LibraryError::InvalidPath(format!(
                "« {raw} » désigne la racine"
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
            assert!(
                SpacePath::parse(bad).is_err(),
                "{bad:?} devrait être refusé"
            );
        }
        assert!(SpacePath::parse(&"x".repeat(256)).is_err());
        assert!(SpacePath::parse(&vec!["d"; 65].join("/")).is_err());
    }

    #[test]
    fn accepts_unicode_names() {
        let p = SpacePath::parse("photos/été 2026/café.jpg").unwrap();
        assert_eq!(p.file_name(), Some("café.jpg"));
        assert_eq!(p.components().len(), 3);
    }
}

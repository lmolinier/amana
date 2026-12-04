use std::path::Path;

use serde::Deserialize;

/// What the daemon is told about a plugin.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginSpec {
    /// A short name (letters, digits, dashes): it names the plugin in the logs and its scratch
    /// directory.
    pub name: String,
    /// The program and its arguments. No shell is involved.
    pub command: Vec<String>,
    /// The spaces the plugin may read and write. Required: a plugin sees nothing by default.
    pub spaces: Vec<String>,
    /// The events it wants (`added`, `removed`, `moved`, `changed`); all by default.
    #[serde(default)]
    pub events: Vec<String>,
    /// Also works on the spaces of the daemon's family accounts, not only on the administrator's.
    /// Off by default: an account's files are its owner's, and a plugin that reads them is a
    /// decision of that owner's, so the administrator has to say so explicitly.
    #[serde(default)]
    pub family_accounts: bool,
    /// Tell the plugin about every file that already exists in its spaces, once, the first time
    /// it runs on a node (`added` events, in batches). For a plugin installed on a space that has a
    /// history. A plugin can also ask for it itself with the `replay` request.
    #[serde(default)]
    pub replay: bool,
    /// Seconds a plugin may take over one batch of events before it is stopped (default 600).
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}

fn default_timeout() -> u64 {
    600
}

const EVENTS: [&str; 4] = ["added", "removed", "moved", "changed"];

impl PluginSpec {
    fn check(&self) -> Result<(), String> {
        let name = &self.name;
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(format!(
                "plugin `{name}`: the name is made of lowercase letters, digits and dashes"
            ));
        }
        if self.command.first().is_none_or(|c| c.is_empty()) {
            return Err(format!("plugin `{name}`: `command` is empty"));
        }
        if self.spaces.is_empty() {
            return Err(format!(
                "plugin `{name}`: `spaces` lists the spaces it may work on (it sees nothing by default)"
            ));
        }
        if let Some(bad) = self.events.iter().find(|e| !EVENTS.contains(&e.as_str())) {
            return Err(format!(
                "plugin `{name}`: unknown event `{bad}` (known: {})",
                EVENTS.join(", ")
            ));
        }
        if self.timeout_secs == 0 {
            return Err(format!("plugin `{name}`: `timeout_secs` cannot be 0"));
        }
        Ok(())
    }

    pub(crate) fn wants(&self, kind: &str) -> bool {
        self.events.is_empty() || self.events.iter().any(|e| e == kind)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    plugin: Vec<PluginSpec>,
}

/// Reads a plugins file.
pub fn parse(text: &str) -> Result<Vec<PluginSpec>, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut seen = std::collections::BTreeSet::new();
    for spec in &file.plugin {
        spec.check()?;
        if !seen.insert(&spec.name) {
            return Err(format!("plugin `{}` is declared twice", spec.name));
        }
    }
    Ok(file.plugin)
}

pub fn load(path: &Path) -> Result<Vec<PluginSpec>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_is_declared_with_its_spaces() {
        let specs = parse(
            r#"
            [[plugin]]
            name = "ocr"
            command = ["/usr/bin/ocr", "--lang", "fra"]
            spaces = ["documents"]
            events = ["added"]
            "#,
        )
        .unwrap();
        assert_eq!(specs.len(), 1);
        assert!(specs[0].wants("added") && !specs[0].wants("removed"));
        assert_eq!(specs[0].timeout_secs, 600);
        assert!(parse("").unwrap().is_empty());
    }

    /// A plugin reads the files of the accounts it works for: the family's only on request.
    #[test]
    fn a_plugin_works_for_the_administrator_unless_it_says_more() {
        let toml = |extra: &str| {
            format!("[[plugin]]\nname = \"a\"\ncommand = [\"x\"]\nspaces = [\"s\"]\n{extra}")
        };
        assert!(!parse(&toml("")).unwrap()[0].family_accounts);
        assert!(parse(&toml("family_accounts = true")).unwrap()[0].family_accounts);
    }

    #[test]
    fn a_plugin_may_ask_to_be_told_about_the_files_that_already_exist() {
        let toml = |extra: &str| {
            format!("[[plugin]]\nname = \"a\"\ncommand = [\"x\"]\nspaces = [\"s\"]\n{extra}")
        };
        assert!(!parse(&toml("")).unwrap()[0].replay);
        assert!(parse(&toml("replay = true")).unwrap()[0].replay);
    }

    #[test]
    fn mistakes_are_refused_with_a_reason() {
        let bad = |extra: &str| {
            parse(&format!(
                "[[plugin]]\nname = \"a\"\ncommand = [\"x\"]\n{extra}"
            ))
            .unwrap_err()
        };
        assert!(
            bad("").contains("spaces"),
            "a plugin with no space sees nothing"
        );
        assert!(bad("spaces = [\"s\"]\nevents = [\"seen\"]").contains("unknown event"));
        assert!(bad("spaces = [\"s\"]\nsurprise = 1").contains("surprise"));
        assert!(parse("[[plugin]]\nname = \"A b\"\ncommand = [\"x\"]\nspaces = [\"s\"]").is_err());
        let twice = "[[plugin]]\nname=\"a\"\ncommand=[\"x\"]\nspaces=[\"s\"]\n".repeat(2);
        assert!(parse(&twice).unwrap_err().contains("twice"));
    }
}

//! The daemon's configuration file (TOML), as one more source of its settings.
//!
//! Every setting of `amanad run` can come from, in order of precedence: the command line, an
//! `AMANAD_*` environment variable (what a container passes), the configuration file, the default.
//! The file's keys are the flags' names with underscores: `relay_token_file = "…"` is
//! `--relay-token-file` is `AMANAD_RELAY_TOKEN_FILE`. There is a single table of settings (the
//! daemon's command-line definition), so a new flag is a new key without anything else to
//! maintain, and a key that does not exist is an error (a typo must not be silently ignored).
//!
//! The file holds no secret: passphrases and tokens are given as the path of a file.
//!
//! The file is applied by exporting its values as the corresponding environment variables, for
//! those that are not set yet, before the command line is read: precedence comes out right for
//! every option at once.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// Prefix of the environment variables.
pub const ENV_PREFIX: &str = "AMANAD_";
/// Name of the file looked for in the data directory when `--config` is not given.
pub const DEFAULT_FILE: &str = "amanad.toml";
/// The environment variable that holds the data directory (also the `data_dir` key of the file).
pub const DATA_DIR_ENV: &str = "AMANA_DATA_DIR";

/// Where the file is looked for besides the data directory (which cannot say where it is itself):
/// the user's configuration directory, then `/etc/amana`.
pub fn standard_places() -> Vec<PathBuf> {
    let mut places = Vec::new();
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(dir) = config_home {
        places.push(dir.join("amana").join(DEFAULT_FILE));
    }
    places.push(PathBuf::from("/etc/amana").join(DEFAULT_FILE));
    places
}

/// An absolute path set in the configuration file found in a standard place (or at
/// `$AMANAD_CONFIG`): `data_dir`, `socket`. Used by every program that has to find them (the
/// command line included), so a mistake is not reported here: the daemon reads the whole file
/// strictly when it starts.
pub fn configured_path(key: &str) -> Option<PathBuf> {
    let asked = std::env::var_os("AMANAD_CONFIG").map(PathBuf::from);
    let file = match asked {
        Some(path) => path,
        None => standard_places().into_iter().find(|p| p.is_file())?,
    };
    let table: toml::Table = std::fs::read_to_string(file).ok()?.parse().ok()?;
    let path = PathBuf::from(table.get(key)?.as_str()?);
    path.is_absolute().then_some(path)
}

/// The `data_dir` of the configuration file, if it sets one.
pub fn configured_data_dir() -> Option<PathBuf> {
    configured_path("data_dir")
}

/// The settings, as `(key, environment variable)` pairs, from the daemon's environment variables.
pub fn keys_of(env_names: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    env_names
        .into_iter()
        .filter_map(|name| name.strip_prefix(ENV_PREFIX).map(str::to_lowercase))
        .collect()
}

/// Reads the file's text and returns the environment variables it stands for.
///
/// `allowed` are the valid keys. A value is a string, an integer, a boolean, or an array of those
/// (joined with commas, as the lists of the command line are).
pub fn to_env(text: &str, allowed: &BTreeSet<String>) -> Result<Vec<(String, String)>, String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let mut out = Vec::new();
    for (key, value) in table {
        // The data directory is not a setting of `amanad run` but of every program: it is the
        // variable they all read.
        if key == "data_dir" {
            let dir = scalar(&key, &value)?;
            if !Path::new(&dir).is_absolute() {
                return Err("`data_dir` must be an absolute path".to_string());
            }
            out.push((DATA_DIR_ENV.to_string(), dir));
            continue;
        }
        if !allowed.contains(&key) {
            let mut known: Vec<&str> = allowed.iter().map(String::as_str).collect();
            known.sort_unstable();
            return Err(format!(
                "unknown setting `{key}` (known: {})",
                known.join(", ")
            ));
        }
        let text = scalar(&key, &value)?;
        out.push((format!("{ENV_PREFIX}{}", key.to_uppercase()), text));
    }
    Ok(out)
}

fn scalar(key: &str, value: &toml::Value) -> Result<String, String> {
    match value {
        toml::Value::String(s) => Ok(s.clone()),
        toml::Value::Integer(i) => Ok(i.to_string()),
        toml::Value::Boolean(b) => Ok(b.to_string()),
        toml::Value::Array(items) => items
            .iter()
            .map(|item| match item {
                toml::Value::Array(_) | toml::Value::Table(_) => {
                    Err(format!("`{key}`: only a flat list is allowed"))
                }
                other => scalar(key, other),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|parts| parts.join(",")),
        _ => Err(format!(
            "`{key}`: expected a string, a number, a boolean or a list of those"
        )),
    }
}

/// Which file to read: the one asked for (it must exist), else `<data dir>/amanad.toml` if there
/// is one, else the first one of the standard places.
pub fn locate(asked: Option<&Path>, data_dir: &Path) -> Result<Option<PathBuf>, String> {
    locate_among(asked, data_dir, &standard_places())
}

fn locate_among(
    asked: Option<&Path>,
    data_dir: &Path,
    places: &[PathBuf],
) -> Result<Option<PathBuf>, String> {
    match asked {
        Some(path) if path.is_file() => Ok(Some(path.to_path_buf())),
        Some(path) => Err(format!("configuration file {} not found", path.display())),
        None => {
            let default = data_dir.join(DEFAULT_FILE);
            if default.is_file() {
                return Ok(Some(default));
            }
            Ok(places.iter().find(|p| p.is_file()).cloned())
        }
    }
}

/// Exports the file's settings as environment variables that are not already set. Returns the
/// number applied. Call it before the command line is parsed, while the program is still
/// single-threaded.
pub fn apply(path: &Path, allowed: &BTreeSet<String>) -> Result<usize, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let settings = to_env(&text, allowed).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut applied = 0;
    for (name, value) in settings {
        if std::env::var_os(&name).is_none() {
            std::env::set_var(name, value);
            applied += 1;
        }
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed() -> BTreeSet<String> {
        keys_of(
            [
                "AMANAD_LISTEN",
                "AMANAD_NO_NETWORK",
                "AMANAD_SYNC_INTERVAL",
                "AMANAD_WEB",
            ]
            .map(String::from),
        )
    }

    #[test]
    fn keys_are_the_environment_names_without_the_prefix_in_lowercase() {
        assert_eq!(
            allowed().into_iter().collect::<Vec<_>>(),
            ["listen", "no_network", "sync_interval", "web"]
        );
    }

    #[test]
    fn values_become_the_environment_variables_the_command_line_already_understands() {
        let text = r#"
            listen = ["0.0.0.0:7653", "[::]:7653"]
            no_network = false
            sync_interval = 120
            web = "127.0.0.1:7680"
        "#;
        let env: std::collections::BTreeMap<_, _> =
            to_env(text, &allowed()).unwrap().into_iter().collect();
        assert_eq!(env["AMANAD_LISTEN"], "0.0.0.0:7653,[::]:7653");
        assert_eq!(env["AMANAD_NO_NETWORK"], "false");
        assert_eq!(env["AMANAD_SYNC_INTERVAL"], "120");
        assert_eq!(env["AMANAD_WEB"], "127.0.0.1:7680");
    }

    #[test]
    fn a_misspelled_setting_is_an_error_that_lists_the_valid_ones() {
        let error = to_env("sync_intervall = 5", &allowed()).unwrap_err();
        assert!(
            error.contains("unknown setting `sync_intervall`"),
            "{error}"
        );
        assert!(error.contains("sync_interval"), "{error}");
    }

    #[test]
    fn nested_tables_and_odd_types_are_refused() {
        assert!(to_env("[web]\nlisten = 1", &allowed()).is_err());
        assert!(to_env("listen = [[1]]", &allowed()).is_err());
        assert!(to_env("sync_interval = 1.5", &allowed()).is_err());
        assert!(to_env("this is not toml", &allowed()).is_err());
    }

    #[test]
    fn the_environment_wins_over_the_file_and_the_file_fills_the_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("amanad.toml");
        std::fs::write(&file, "web = \"127.0.0.1:1\"\nsync_interval = 9\n").unwrap();
        let keys = keys_of(["AMANAD_WEB", "AMANAD_SYNC_INTERVAL"].map(String::from));
        // Already set in the environment: kept. Not set: taken from the file.
        std::env::set_var("AMANAD_WEB", "127.0.0.1:2");
        std::env::remove_var("AMANAD_SYNC_INTERVAL");
        assert_eq!(apply(&file, &keys).unwrap(), 1);
        assert_eq!(std::env::var("AMANAD_WEB").unwrap(), "127.0.0.1:2");
        assert_eq!(std::env::var("AMANAD_SYNC_INTERVAL").unwrap(), "9");
        std::env::remove_var("AMANAD_WEB");
        std::env::remove_var("AMANAD_SYNC_INTERVAL");
    }

    #[test]
    fn the_file_is_found_where_asked_or_in_the_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(locate(None, dir.path()).unwrap(), None);
        let default = dir.path().join(DEFAULT_FILE);
        std::fs::write(&default, "").unwrap();
        assert_eq!(locate(None, dir.path()).unwrap(), Some(default));
        assert!(locate(Some(&dir.path().join("missing.toml")), dir.path()).is_err());
    }

    #[test]
    fn the_standard_places_come_after_the_data_directory() {
        let data = tempfile::tempdir().unwrap();
        let etc = tempfile::tempdir().unwrap();
        let places = [etc.path().join(DEFAULT_FILE)];
        assert_eq!(locate_among(None, data.path(), &places).unwrap(), None);
        std::fs::write(&places[0], "").unwrap();
        assert_eq!(
            locate_among(None, data.path(), &places).unwrap(),
            Some(places[0].clone())
        );
        let inside = data.path().join(DEFAULT_FILE);
        std::fs::write(&inside, "").unwrap();
        assert_eq!(
            locate_among(None, data.path(), &places).unwrap(),
            Some(inside)
        );
    }

    #[test]
    fn the_data_directory_is_a_key_of_the_file_and_must_be_absolute() {
        let env: std::collections::BTreeMap<_, _> = to_env(
            "data_dir = \"/var/lib/amana\"\nweb = \"127.0.0.1:1\"",
            &allowed(),
        )
        .unwrap()
        .into_iter()
        .collect();
        assert_eq!(env[DATA_DIR_ENV], "/var/lib/amana");
        assert_eq!(env["AMANAD_WEB"], "127.0.0.1:1");
        assert!(to_env("data_dir = \"relative/dir\"", &allowed())
            .unwrap_err()
            .contains("absolute"));
        assert!(to_env("data_dir = 3", &allowed()).is_err());
    }
}

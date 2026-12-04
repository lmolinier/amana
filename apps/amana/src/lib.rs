//! Helpers shared by the CLI (`amana`) and the daemon (`amanad`).

use std::{
    env, fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
};

pub mod daemon_config;
pub mod render;
pub mod service;
pub mod update;

/// Prints the completion script of `command` for `shell` on standard output. The script is
/// built in memory first, so that `| head` (a closed pipe) ends quietly instead of panicking.
pub fn print_completions(shell: clap_complete::Shell, command: &mut clap::Command) {
    use std::io::Write as _;
    let name = command.get_name().to_string();
    let mut script = Vec::new();
    clap_complete::generate(shell, command, name, &mut script);
    let _ = io::stdout().write_all(&script);
}

/// Data directory: `$AMANA_DATA_DIR`, then the `data_dir` of the configuration file (in
/// `~/.config/amana/amanad.toml` or `/etc/amana/amanad.toml`, or at `$AMANAD_CONFIG`), otherwise
/// `~/.amana`.
pub fn default_data_dir() -> PathBuf {
    if let Some(dir) = env::var_os(daemon_config::DATA_DIR_ENV) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = daemon_config::configured_data_dir() {
        return dir;
    }
    env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".amana"))
        .unwrap_or_else(|| PathBuf::from(".amana"))
}

/// The daemon's control socket: `$AMANAD_SOCKET`, then the `socket` of the configuration file
/// (needed when the data directory is on a share that cannot hold a socket), otherwise a private
/// subdirectory of the data directory.
pub fn socket_path(data_dir: &Path) -> PathBuf {
    if let Some(path) = env::var_os("AMANAD_SOCKET") {
        return PathBuf::from(path);
    }
    if let Some(path) = daemon_config::configured_path("socket") {
        return path;
    }
    data_dir.join("run").join("amanad.sock")
}

/// Where to read the passphrase from. Never as a command-line argument: arguments are visible
/// to every user of the machine (`ps`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassphraseSource {
    Prompt,
    File(PathBuf),
    Stdin,
}

impl PassphraseSource {
    pub fn from_flags(file: Option<PathBuf>, stdin: bool) -> Self {
        match (file, stdin) {
            (Some(path), _) => Self::File(path),
            (None, true) => Self::Stdin,
            (None, false) => Self::Prompt,
        }
    }
}

/// Reads a passphrase. `confirm` asks for the input a second time (creation).
pub fn read_passphrase(
    source: &PassphraseSource,
    prompt: &str,
    confirm: bool,
) -> Result<String, String> {
    match source {
        PassphraseSource::File(path) => read_secret_file(path),
        PassphraseSource::Stdin => {
            let mut line = String::new();
            io::stdin()
                .lock()
                .read_line(&mut line)
                .map_err(|e| format!("reading standard input: {e}"))?;
            Ok(strip_newline(&line).to_string())
        }
        PassphraseSource::Prompt => {
            let first = rpassword::prompt_password(prompt)
                .map_err(|e| format!("cannot read input ({e}); use --passphrase-file"))?;
            if confirm {
                let again = rpassword::prompt_password("Confirm the passphrase: ")
                    .map_err(|e| format!("cannot read input: {e}"))?;
                if first != again {
                    return Err("the two entries do not match".into());
                }
            }
            Ok(first)
        }
    }
}

/// Reads a secret from a file, removing only the trailing newline.
pub fn read_secret_file(path: &Path) -> Result<String, String> {
    let content = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(strip_newline(&content).to_string())
}

fn strip_newline(s: &str) -> &str {
    s.strip_suffix('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s))
        .unwrap_or(s)
}

/// Human-readable size: `1.5 MiB`.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Human-readable UTC date (`2026-11-28 14:03:21Z`) from Unix seconds.
pub fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Days since 1970-01-01 to civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KiB");
        assert_eq!(human_size(1536 * 1024), "1.5 MiB");
    }

    #[test]
    fn dates_are_formatted_in_utc() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00Z"); // leap year
        assert_eq!(format_utc(1_795_944_201), "2026-11-29 09:23:21Z");
        assert_eq!(format_utc(1_785_000_000), "2026-07-25 17:20:00Z");
        assert_eq!(format_utc(4_102_444_799), "2099-12-31 23:59:59Z");
    }

    #[test]
    fn secret_files_lose_only_the_trailing_newline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p");
        fs::write(&path, " phrase with spaces \n").unwrap();
        assert_eq!(read_secret_file(&path).unwrap(), " phrase with spaces ");
        fs::write(&path, "windows\r\n").unwrap();
        assert_eq!(read_secret_file(&path).unwrap(), "windows");
        fs::write(&path, "no newline").unwrap();
        assert_eq!(read_secret_file(&path).unwrap(), "no newline");
        assert!(read_secret_file(&dir.path().join("absent")).is_err());
    }

    #[test]
    fn passphrase_source_from_flags() {
        assert_eq!(
            PassphraseSource::from_flags(None, false),
            PassphraseSource::Prompt
        );
        assert_eq!(
            PassphraseSource::from_flags(None, true),
            PassphraseSource::Stdin
        );
        assert_eq!(
            PassphraseSource::from_flags(Some("f".into()), true),
            PassphraseSource::File("f".into())
        );
    }

    /// One test: it changes the environment, which the other tests of this binary do not read.
    #[test]
    fn socket_lives_in_a_private_subdirectory_unless_the_variable_or_the_file_say_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("amanad.toml");
        std::env::remove_var("AMANAD_SOCKET");
        std::env::set_var("AMANAD_CONFIG", dir.path().join("absent.toml"));
        assert_eq!(
            socket_path(Path::new("/d")),
            PathBuf::from("/d/run/amanad.sock")
        );

        // The file sets it (an absolute path only); a relative one is ignored.
        std::env::set_var("AMANAD_CONFIG", &file);
        std::fs::write(&file, "socket = \"/run/user/1/amana.sock\"\n").unwrap();
        assert_eq!(
            socket_path(Path::new("/d")),
            PathBuf::from("/run/user/1/amana.sock")
        );
        std::fs::write(&file, "socket = \"relative.sock\"\n").unwrap();
        assert_eq!(
            socket_path(Path::new("/d")),
            PathBuf::from("/d/run/amanad.sock")
        );
        std::fs::write(&file, "this is not toml = = =").unwrap();
        assert_eq!(
            socket_path(Path::new("/d")),
            PathBuf::from("/d/run/amanad.sock")
        );

        // The variable wins over the file.
        std::fs::write(&file, "socket = \"/from/file.sock\"\n").unwrap();
        std::env::set_var("AMANAD_SOCKET", "/from/env.sock");
        assert_eq!(
            socket_path(Path::new("/d")),
            PathBuf::from("/from/env.sock")
        );
        std::env::remove_var("AMANAD_SOCKET");
        std::env::remove_var("AMANAD_CONFIG");
    }
}

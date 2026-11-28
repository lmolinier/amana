//! Aides partagées par la CLI (`amana`) et le daemon (`amanad`).

use std::{
    env, fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
};

/// Répertoire de données: `$AMANA_DATA_DIR`, sinon `~/.amana`.
pub mod render;

pub fn default_data_dir() -> PathBuf {
    if let Some(dir) = env::var_os("AMANA_DATA_DIR") {
        return PathBuf::from(dir);
    }
    env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".amana"))
        .unwrap_or_else(|| PathBuf::from(".amana"))
}

/// Socket de contrôle du daemon, dans un sous-répertoire privé.
pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("run").join("amanad.sock")
}

/// D'où lire la phrase secrète. Jamais en argument de ligne de commande: les arguments
/// sont visibles de tous les utilisateurs de la machine (`ps`).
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

/// Lit une phrase secrète. `confirm` redemande la saisie (création).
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
                .map_err(|e| format!("lecture de l'entrée standard: {e}"))?;
            Ok(strip_newline(&line).to_string())
        }
        PassphraseSource::Prompt => {
            let first = rpassword::prompt_password(prompt)
                .map_err(|e| format!("saisie impossible ({e}); utilisez --passphrase-file"))?;
            if confirm {
                let again = rpassword::prompt_password("Confirmez la phrase secrète: ")
                    .map_err(|e| format!("saisie impossible: {e}"))?;
                if first != again {
                    return Err("les deux saisies ne correspondent pas".into());
                }
            }
            Ok(first)
        }
    }
}

/// Lit un secret dans un fichier, en retirant seulement le saut de ligne final.
pub fn read_secret_file(path: &Path) -> Result<String, String> {
    let content = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(strip_newline(&content).to_string())
}

fn strip_newline(s: &str) -> &str {
    s.strip_suffix('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s))
        .unwrap_or(s)
}

/// Taille lisible: `1.5 Mio`.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["o", "Kio", "Mio", "Gio", "Tio"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} o")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Date UTC lisible (`2026-11-28 14:03:21Z`) depuis des secondes Unix.
pub fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Jours depuis 1970-01-01 vers date civile (algorithme de Howard Hinnant).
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
        assert_eq!(human_size(0), "0 o");
        assert_eq!(human_size(1023), "1023 o");
        assert_eq!(human_size(1024), "1.0 Kio");
        assert_eq!(human_size(1536 * 1024), "1.5 Mio");
    }

    #[test]
    fn dates_are_formatted_in_utc() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00Z"); // année bissextile
        assert_eq!(format_utc(1_795_944_201), "2026-11-29 09:23:21Z");
        assert_eq!(format_utc(1_785_000_000), "2026-07-25 17:20:00Z");
        assert_eq!(format_utc(4_102_444_799), "2099-12-31 23:59:59Z");
    }

    #[test]
    fn secret_files_lose_only_the_trailing_newline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p");
        fs::write(&path, " phrase avec espaces \n").unwrap();
        assert_eq!(read_secret_file(&path).unwrap(), " phrase avec espaces ");
        fs::write(&path, "windows\r\n").unwrap();
        assert_eq!(read_secret_file(&path).unwrap(), "windows");
        fs::write(&path, "sans saut").unwrap();
        assert_eq!(read_secret_file(&path).unwrap(), "sans saut");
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

    #[test]
    fn socket_lives_in_a_private_subdirectory() {
        assert_eq!(
            socket_path(Path::new("/d")),
            PathBuf::from("/d/run/amanad.sock")
        );
    }
}

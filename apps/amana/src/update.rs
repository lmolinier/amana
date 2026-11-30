//! Checking whether a newer release exists, and saying how to get it.
//!
//! The only network access is one request to GitHub's "latest release" page, made when the
//! person runs `amana update`: nothing is ever checked in the background. Installing is left to
//! whatever installed Amana (Homebrew, the install script, cargo), because that is what knows
//! how to replace the binaries and keep them consistent.

use std::{cmp::Ordering, path::Path, time::Duration};

use serde::Serialize;
use ureq::ResponseExt as _;

/// The repository releases are published from (override with `AMANA_REPO`, for a fork).
pub const DEFAULT_REPO: &str = "lmolinier/amana";

/// How this copy of Amana was installed, judged from the path of the running executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallMethod {
    Homebrew,
    Cargo,
    /// `install.sh`, or a manual copy.
    Script,
}

impl InstallMethod {
    pub fn detect(exe: &Path) -> Self {
        let has = |part: &str| exe.components().any(|c| c.as_os_str() == part);
        if has("Cellar") || has("linuxbrew") || has("Homebrew") {
            Self::Homebrew
        } else if has(".cargo") {
            Self::Cargo
        } else {
            Self::Script
        }
    }

    /// The command that updates a copy installed this way.
    pub fn command(self, repo: &str) -> String {
        match self {
            Self::Homebrew => "brew update && brew upgrade amana".to_string(),
            Self::Cargo => format!("cargo install --git https://github.com/{repo} --locked amana"),
            Self::Script => {
                format!("curl -fsSL https://raw.githubusercontent.com/{repo}/main/install.sh | sh")
            }
        }
    }
}

/// The outcome of a check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateReport {
    pub current: String,
    pub latest: String,
    pub update_available: bool,
    pub method: InstallMethod,
    /// What to run to update; `None` when already current.
    pub command: Option<String>,
}

impl UpdateReport {
    pub fn new(current: &str, latest: &str, method: InstallMethod, repo: &str) -> Self {
        let update_available = compare(latest, current) == Some(Ordering::Greater);
        Self {
            current: current.to_string(),
            latest: latest.to_string(),
            update_available,
            method,
            command: update_available.then(|| method.command(repo)),
        }
    }

    pub fn render(&self) -> String {
        match &self.command {
            Some(command) => format!(
                "Update available: {} -> {}\nUpdate with:\n  {command}\n\
                 (then restart amanad, which keeps running the old version until then)\n",
                self.current, self.latest
            ),
            None if compare(&self.current, &self.latest) == Some(Ordering::Greater) => format!(
                "amana {} is newer than the latest release ({}).\n",
                self.current, self.latest
            ),
            None => format!("amana {} is up to date.\n", self.current),
        }
    }
}

/// Parses `1.2.3` or `v1.2.3` (a pre-release or build suffix is ignored).
fn parse(version: &str) -> Option<[u64; 3]> {
    let core = version.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let mut out = [0u64; 3];
    for slot in &mut out {
        *slot = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// Compares two versions; `None` when either is not `X.Y.Z`.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    Some(parse(a)?.cmp(&parse(b)?))
}

/// The version of the latest release: GitHub redirects `/releases/latest` to
/// `/releases/tag/vX.Y.Z` (this avoids the API and its rate limit).
pub fn latest_version(releases_latest_url: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let response = agent
        .get(releases_latest_url)
        .call()
        .map_err(|e| format!("cannot reach {releases_latest_url}: {e}"))?;
    let uri = response.get_uri().to_string();
    let tag = uri.rsplit('/').next().unwrap_or_default();
    match parse(tag) {
        Some(_) => Ok(tag.trim_start_matches('v').to_string()),
        None => Err(format!("no release found (got {uri})")),
    }
}

/// `amana update`: checks the latest release against the running version.
pub fn check(current: &str, exe: &Path) -> Result<UpdateReport, String> {
    let repo = std::env::var("AMANA_REPO").unwrap_or_else(|_| DEFAULT_REPO.to_string());
    let latest = latest_version(&format!("https://github.com/{repo}/releases/latest"))?;
    Ok(UpdateReport::new(
        current,
        &latest,
        InstallMethod::detect(exe),
        &repo,
    ))
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        path::PathBuf,
    };

    use super::*;

    #[test]
    fn versions_compare_numerically_not_alphabetically() {
        assert_eq!(compare("0.10.0", "0.9.9"), Some(Ordering::Greater));
        assert_eq!(compare("v0.3.1", "0.3.1"), Some(Ordering::Equal));
        assert_eq!(compare("0.3.0", "0.3.1"), Some(Ordering::Less));
        assert_eq!(compare("1.0.0-rc.1", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(compare("latest", "0.3.1"), None);
        assert_eq!(compare("1.2", "1.2.0"), None);
        assert_eq!(compare("1.2.3.4", "1.2.3"), None);
    }

    #[test]
    fn the_install_method_comes_from_the_executable_path() {
        let m = |p: &str| InstallMethod::detect(&PathBuf::from(p));
        assert_eq!(
            m("/opt/homebrew/Cellar/amana/0.3.1/bin/amana"),
            InstallMethod::Homebrew
        );
        assert_eq!(
            m("/home/linuxbrew/.linuxbrew/bin/amana"),
            InstallMethod::Homebrew
        );
        assert_eq!(m("/home/a/.cargo/bin/amana"), InstallMethod::Cargo);
        assert_eq!(m("/home/a/.local/bin/amana"), InstallMethod::Script);
        assert_eq!(m("/usr/local/bin/amana"), InstallMethod::Script);
    }

    #[test]
    fn the_report_names_the_right_command() {
        let newer = UpdateReport::new("0.3.1", "0.4.0", InstallMethod::Homebrew, DEFAULT_REPO);
        assert!(newer.update_available);
        assert_eq!(
            newer.command.as_deref(),
            Some("brew update && brew upgrade amana")
        );
        assert!(newer.render().contains("0.3.1 -> 0.4.0"));

        let script = UpdateReport::new("0.3.1", "0.4.0", InstallMethod::Script, DEFAULT_REPO);
        assert!(script.command.unwrap().contains("install.sh | sh"));

        let current = UpdateReport::new("0.4.0", "0.4.0", InstallMethod::Script, DEFAULT_REPO);
        assert!(!current.update_available && current.command.is_none());
        assert!(current.render().contains("up to date"));

        let ahead = UpdateReport::new("0.5.0", "0.4.0", InstallMethod::Script, DEFAULT_REPO);
        assert!(!ahead.update_available);
        assert!(ahead.render().contains("newer than the latest release"));
    }

    /// A one-shot HTTP server: `/releases/latest` redirects to the tag page, as GitHub does.
    fn serve(tag_path: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                // Read the whole request head before answering: closing a socket that still
                // has unread data resets the connection, and the client sees an error. Every
                // reply says `Connection: close`: the client must not try to reuse a socket
                // that this server is about to close (it follows the redirect on a new one).
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&buf[..n]);
                }
                let request = String::from_utf8_lossy(&request);
                let reply = if request.starts_with("GET /releases/latest") {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: {tag_path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        .to_string()
                };
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        base
    }

    #[test]
    fn the_latest_version_is_read_from_the_redirect() {
        let base = serve("/releases/tag/v9.8.7");
        let latest = latest_version(&format!("{base}/releases/latest")).unwrap();
        assert_eq!(latest, "9.8.7");
    }

    #[test]
    fn a_page_that_is_not_a_release_is_an_error() {
        let base = serve("/releases");
        let error = latest_version(&format!("{base}/releases/latest")).unwrap_err();
        assert!(error.contains("no release found"), "{error}");
    }
}

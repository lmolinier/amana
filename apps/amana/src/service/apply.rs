//! Running a plan. All I/O of the installer is behind [`Host`], so that the order and the content
//! of what is done can be tested with a fake one.

use std::{
    fs,
    io::{self, Write as _},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    process::Command,
};

use super::plan::{Content, Plan, Step};

pub trait Host {
    fn user_exists(&mut self, name: &str) -> bool;
    fn create_user(&mut self, name: &str, home: &Path) -> io::Result<()>;
    fn create_dir(&mut self, path: &Path, mode: u32) -> io::Result<()>;
    fn write_file(&mut self, path: &Path, mode: u32, content: &[u8]) -> io::Result<()>;
    fn remove_file(&mut self, path: &Path) -> io::Result<()>;
    /// Copies an executable next to its destination, then renames it over it.
    fn copy_executable(&mut self, from: &Path, to: &Path) -> io::Result<()>;
    fn chown(&mut self, path: &Path, owner: &str) -> io::Result<()>;
    /// Runs a command with the terminal as its input and output; its exit code.
    fn run(&mut self, argv: &[String]) -> io::Result<i32>;
}

/// Runs the steps in order, reporting each one. `files_only`: write the files but run no command.
pub fn apply(
    plan: &Plan,
    host: &mut dyn Host,
    files_only: bool,
    report: &mut dyn io::Write,
) -> Result<(), String> {
    for step in &plan.steps {
        match step {
            Step::CreateUser { name, home } => {
                if host.user_exists(name) {
                    say(report, &format!("user \"{name}\" already exists"));
                } else {
                    host.create_user(name, home)
                        .map_err(|e| format!("creating the user \"{name}\": {e}"))?;
                    say(report, &format!("created the user \"{name}\""));
                }
            }
            Step::CreateDir { path, mode, owner } => {
                host.create_dir(path, *mode)
                    .map_err(|e| format!("creating {}: {e}", path.display()))?;
                if let Some(owner) = owner {
                    host.chown(path, owner)
                        .map_err(|e| format!("giving {} to {owner}: {e}", path.display()))?;
                }
            }
            Step::WriteFile {
                path,
                mode,
                owner,
                content,
            } => {
                let bytes: &[u8] = match content {
                    Content::Text(text) => text.as_bytes(),
                    Content::Secret(secret) => secret.expose().as_bytes(),
                };
                host.write_file(path, *mode, bytes)
                    .map_err(|e| format!("writing {}: {e}", path.display()))?;
                if let Some(owner) = owner {
                    host.chown(path, owner)
                        .map_err(|e| format!("giving {} to {owner}: {e}", path.display()))?;
                }
                say(report, &format!("wrote {}", path.display()));
            }
            Step::CopyFile { from, to } => {
                host.copy_executable(from, to)
                    .map_err(|e| format!("copying {} to {}: {e}", from.display(), to.display()))?;
                say(report, &format!("copied {}", to.display()));
            }
            Step::RemoveFile { path } => match host.remove_file(path) {
                Ok(()) => say(report, &format!("removed {}", path.display())),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("removing {}: {e}", path.display())),
            },
            Step::Run {
                argv,
                why,
                optional,
            } => {
                if files_only {
                    continue;
                }
                match host.run(argv) {
                    Ok(0) => say(report, why),
                    Ok(code) if *optional => {
                        say(
                            report,
                            &format!("could not {why} (`{}` exited {code})", argv.join(" ")),
                        );
                    }
                    Ok(code) => {
                        return Err(format!("`{}` failed (exit {code}): {why}", argv.join(" ")));
                    }
                    Err(e) if *optional => {
                        say(report, &format!("could not {why}: {e}"));
                    }
                    Err(e) => return Err(format!("running `{}`: {e}", argv.join(" "))),
                }
            }
        }
    }
    Ok(())
}

fn say(report: &mut dyn io::Write, text: &str) {
    let _ = writeln!(report, "  ✓ {text}");
}

/// The real machine.
pub struct SystemHost;

impl Host for SystemHost {
    fn user_exists(&mut self, name: &str) -> bool {
        Command::new("id")
            .args(["-u", name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn create_user(&mut self, name: &str, home: &Path) -> io::Result<()> {
        let nologin = ["/usr/sbin/nologin", "/sbin/nologin", "/bin/false"]
            .into_iter()
            .find(|p| Path::new(p).exists())
            .unwrap_or("/bin/false");
        let status = Command::new("useradd")
            .args(["--system", "--user-group", "--no-create-home", "--home-dir"])
            .arg(home)
            .args(["--shell", nologin, name])
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("useradd exited with {status}")))
        }
    }

    fn create_dir(&mut self, path: &Path, mode: u32) -> io::Result<()> {
        fs::create_dir_all(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }

    fn write_file(&mut self, path: &Path, mode: u32, content: &[u8]) -> io::Result<()> {
        // Created with its final mode, so that a secret is never readable, even for an instant.
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(path)?;
        // An existing file keeps its old mode when opened: set it before writing.
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.write_all(content)?;
        file.flush()
    }

    fn remove_file(&mut self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn copy_executable(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let name = to
            .file_name()
            .ok_or_else(|| io::Error::other("no file name"))?;
        let staging = to.with_file_name(format!(".{}.new", name.to_string_lossy()));
        fs::copy(from, &staging)?;
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o755))?;
        fs::rename(&staging, to)
    }

    fn chown(&mut self, path: &Path, owner: &str) -> io::Result<()> {
        let status = Command::new("chown")
            .arg(format!("{owner}:{owner}"))
            .arg(path)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("chown exited with {status}")))
        }
    }

    fn run(&mut self, argv: &[String]) -> io::Result<i32> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| io::Error::other("empty command"))?;
        let status = Command::new(program).args(args).status()?;
        Ok(status.code().unwrap_or(-1))
    }
}

/// Who is running the installer, and where the Amana binaries are.
pub fn detect_environment() -> Result<super::Environment, String> {
    let id = |flag: &str| -> Option<String> {
        let out = Command::new("id").arg(flag).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let uid: u32 = id("-u")
        .and_then(|u| u.parse().ok())
        .ok_or("cannot tell which user this is (`id -u` failed)")?;
    let user = id("-un").ok_or("cannot tell the user's name (`id -un` failed)")?;
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or("$HOME is not set")?;
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate this program: {e}"))?;
    // `AMANA_BINDIR` points elsewhere, for packagers and tests.
    let bindir = match std::env::var_os("AMANA_BINDIR") {
        Some(dir) => std::path::PathBuf::from(dir),
        None => super::stable_bindir(exe.parent().unwrap_or(Path::new("/"))),
    };
    for binary in ["amanad", "amanad-service"] {
        if !bindir.join(binary).is_file() {
            return Err(format!(
                "{binary} is not next to amana ({}): install Amana with Homebrew or install.sh, \
                 which provide it",
                bindir.display()
            ));
        }
    }
    Ok(super::Environment {
        platform: super::Platform::current(),
        uid,
        user,
        home,
        bindir,
        default_data_dir: crate::default_data_dir(),
    })
}

//! Getting root, when a system service needs it. `amana` runs itself again through `sudo` (or
//! `doas`) instead of asking the person to retype the command: same arguments, same terminal,
//! so the questions and the password prompt work as usual.
//!
//! What runs as root is this very program, the one the person started. That is what `sudo
//! amana ...` would do, and the plan is shown and confirmed before anything is written.

use std::{
    env,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elevator {
    Sudo,
    Doas,
}

impl Elevator {
    pub fn program(self) -> &'static str {
        match self {
            Self::Sudo => "sudo",
            Self::Doas => "doas",
        }
    }
}

/// The first available way to become root. `has`: whether a program is on the PATH.
pub fn find_elevator(has: impl Fn(&str) -> bool) -> Option<Elevator> {
    [Elevator::Sudo, Elevator::Doas]
        .into_iter()
        .find(|e| has(e.program()))
}

/// Whether an executable of this name is on the PATH.
pub fn on_path(program: &str) -> bool {
    env::var_os("PATH")
        .map(|paths| {
            env::split_paths(&paths).any(|dir| {
                let candidate: PathBuf = dir.join(program);
                candidate.is_file()
            })
        })
        .unwrap_or(false)
}

/// `args` with `--system` in it exactly once: the elevated run must not ask again.
pub fn with_system_flag(args: &[String]) -> Vec<String> {
    let mut out = args.to_vec();
    if !out.iter().any(|a| a == "--system") {
        out.push("--system".into());
    }
    out
}

/// The command line that runs `exe args...` as root. `keep`: environment variables to carry
/// over (sudo resets the environment).
pub fn command(elevator: Elevator, exe: &Path, args: &[String], keep: &[String]) -> Vec<String> {
    let mut argv = vec![elevator.program().to_string()];
    if elevator == Elevator::Sudo {
        if !keep.is_empty() {
            argv.push(format!("--preserve-env={}", keep.join(",")));
        }
        argv.push("--".into());
    }
    argv.push(exe.to_string_lossy().into_owned());
    argv.extend(args.iter().cloned());
    argv
}

/// What to tell the person when there is no way to become root.
pub fn manual_hint(exe: &Path, args: &[String]) -> String {
    format!(
        "this needs root, and neither sudo nor doas is available: log in as root and run: {} {}",
        exe.display(),
        with_system_flag(args).join(" ")
    )
}

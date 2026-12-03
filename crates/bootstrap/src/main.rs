//! `amana-bootstrap`: the CI's tool to sign the bootstrap list, and to check it.
//!
//! ```text
//! amana-bootstrap keygen                       # prints SECRET and PUBLIC (hexadecimal)
//! BOOTSTRAP_SIGNING_KEY=<secret> amana-bootstrap sign bootstrap/nodes.json > bootstrap/list.json
//! amana-bootstrap verify bootstrap/list.json [--key <public>]
//! ```

use std::{path::PathBuf, process::ExitCode, time::Duration};

use amana_bootstrap::{accept, parse_key, pinned_key, sign, Source};
use amana_crypto::SigningKey;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "amana-bootstrap",
    version,
    about = "Sign and check the Amana bootstrap list"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate a signing key: prints the secret (keep it in the CI's secrets) and the public key
    /// (compile it into `PINNED_KEY`).
    Keygen,
    /// Sign a source file (`{"directory_nodes": [...], "relays": [...]}`) and print the list.
    Sign {
        source: PathBuf,
        /// Secret key, hexadecimal (default: the BOOTSTRAP_SIGNING_KEY environment variable).
        #[arg(long, env = "BOOTSTRAP_SIGNING_KEY", hide_env_values = true)]
        key: String,
        /// How long the list stays valid, in days.
        #[arg(long, default_value_t = 60)]
        valid_days: u64,
    },
    /// Check a signed list against the pinned key (or another).
    Verify {
        list: PathBuf,
        /// Public key, hexadecimal (default: the key compiled into the binary).
        #[arg(long)]
        key: Option<String>,
    },
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Keygen => {
            let key = SigningKey::generate();
            println!("SECRET={}", hex::encode(key.expose_seed()));
            println!("PUBLIC={}", hex::encode(key.verifying_key().as_bytes()));
        }
        Command::Sign {
            source,
            key,
            valid_days,
        } => {
            let seed: [u8; 32] = hex::decode(key.trim())
                .ok()
                .and_then(|v| v.try_into().ok())
                .ok_or("the secret key must be 64 hexadecimal characters")?;
            let text = std::fs::read_to_string(&source)
                .map_err(|e| format!("{}: {e}", source.display()))?;
            let source: Source = serde_json::from_str(&text).map_err(|e| format!("source: {e}"))?;
            let list = sign(
                source,
                &SigningKey::from_seed(seed),
                now(),
                Duration::from_secs(valid_days * 24 * 3600),
            )
            .map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?
            );
        }
        Command::Verify { list, key } => {
            let key = match key {
                Some(k) => {
                    parse_key(&k).ok_or("the public key must be 64 hexadecimal characters")?
                }
                None => pinned_key(),
            };
            let bytes = std::fs::read(&list).map_err(|e| format!("{}: {e}", list.display()))?;
            let payload = accept(&bytes, &key, now(), 0).map_err(|e| e.to_string())?;
            println!(
                "ok: serial {}, {} directory node(s), {} relay(s), expires at {}",
                payload.serial,
                payload.directory_nodes.len(),
                payload.relays.len(),
                payload.expires_at
            );
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("amana-bootstrap: {message}");
            ExitCode::FAILURE
        }
    }
}

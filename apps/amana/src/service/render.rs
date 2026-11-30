//! The text of the files a service needs. Pure: a spec in, strings out.

use super::{DaemonOptions, Layout, PassphraseSetup, RelayToken, Scope, ServiceSpec, SYSTEM_USER};

/// The environment file read by `amanad-service`: shell syntax, one `KEY='value'` per line.
pub fn env_file(spec: &ServiceSpec, layout: &Layout) -> String {
    let mut out = String::from(
        "# Settings of the Amana daemon, read by amanad-service (shell syntax, one KEY=value per\n\
         # line). Every `amanad run` option has an AMANAD_* variable: see `amanad run --help`.\n\
         # Written by `amana service install`; change it, then restart the service.\n",
    );
    let mut line = |key: &str, value: &str| {
        out.push_str(&format!("{key}={}\n", shell_quote(value)));
    };
    line("AMANA_DATA_DIR", &spec.data_dir.to_string_lossy());
    let passphrase = match &spec.passphrase {
        PassphraseSetup::ExistingFile(path) => path.clone(),
        PassphraseSetup::Write(_) | PassphraseSetup::Later => layout.passphrase_file.clone(),
    };
    line("AMANAD_PASSPHRASE_FILE", &passphrase.to_string_lossy());
    let DaemonOptions {
        rendezvous,
        relay,
        relay_quic_port,
        relay_token,
        hosting_quota_gib,
    } = &spec.options;
    if let Some(url) = rendezvous {
        line("AMANAD_RENDEZVOUS", url);
    }
    if let Some(url) = relay {
        line("AMANAD_RELAY", url);
    }
    if let Some(port) = relay_quic_port {
        line("AMANAD_RELAY_QUIC_PORT", &port.to_string());
    }
    match relay_token {
        Some(RelayToken::File(path)) => line("AMANAD_RELAY_TOKEN_FILE", &path.to_string_lossy()),
        Some(RelayToken::Write(_)) => {
            line(
                "AMANAD_RELAY_TOKEN_FILE",
                &layout.relay_token_file.to_string_lossy(),
            );
        }
        None => {}
    }
    if let Some(gib) = hosting_quota_gib {
        line("AMANAD_HOSTING_QUOTA_GIB", &gib.to_string());
    }
    out
}

/// A single-quoted shell word.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// The systemd unit, for a user or a system service.
pub fn systemd_unit(spec: &ServiceSpec, layout: &Layout) -> String {
    let bindir = spec.service_bindir.display();
    let env_file = layout.env_file.display();
    let mut out = String::from(
        "# Written by `amana service install`. Settings: the environment file below; logs: \
         journalctl.\n\
         [Unit]\n\
         Description=Amana node daemon\n\
         Documentation=https://github.com/lmolinier/amana\n\
         After=network-online.target\n\
         Wants=network-online.target\n\n\
         [Service]\n\
         Type=simple\n",
    );
    if spec.scope == Scope::System {
        out.push_str(&format!("User={SYSTEM_USER}\nGroup={SYSTEM_USER}\n"));
    }
    out.push_str(&format!(
        "Environment=AMANAD_ENV_FILE={env_file}\n\
         ExecStart={bindir}/amanad-service\n\
         # SIGTERM is a clean stop (accounts and network stopped, socket removed).\n\
         KillSignal=SIGTERM\n\
         TimeoutStopSec=30\n\
         Restart=on-failure\n\
         RestartSec=10\n\
         # 78: no passphrase file yet, restarting would not help.\n\
         RestartPreventExitStatus=78\n\
         NoNewPrivileges=yes\n\
         RestrictSUIDSGID=yes\n\
         LockPersonality=yes\n"
    ));
    if spec.scope == Scope::System {
        // A dedicated user with no home: the file system is read-only to it but for its data.
        out.push_str(&format!(
            "Environment=HOME={data}\n\
             ProtectSystem=strict\n\
             ReadWritePaths={data}\n\
             ProtectHome=yes\n\
             PrivateTmp=yes\n\
             PrivateDevices=yes\n\
             ProtectKernelTunables=yes\n\
             ProtectKernelModules=yes\n\
             ProtectControlGroups=yes\n",
            data = spec.data_dir.display()
        ));
    }
    let wanted_by = if spec.scope == Scope::System {
        "multi-user.target"
    } else {
        "default.target"
    };
    out.push_str(&format!("\n[Install]\nWantedBy={wanted_by}\n"));
    out
}

/// The launchd agent (macOS, user service).
pub fn launchd_plist(spec: &ServiceSpec, layout: &Layout) -> String {
    let log = layout
        .log_file
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by the amana service installer. Settings: the environment file below. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>org.amana.amanad</string>
  <key>ProgramArguments</key>
  <array>
    <string>{bindir}/amanad-service</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>AMANAD_ENV_FILE</key>
    <string>{env_file}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>ThrottleInterval</key>
  <integer>30</integer>
  <key>ProcessType</key>
  <string>Background</string>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        bindir = spec.service_bindir.display(),
        env_file = layout.env_file.display(),
    )
}

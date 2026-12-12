//! The text of the files a service needs. Pure: a spec in, strings out.

use super::{DaemonOptions, Layout, PassphraseSetup, RelayToken, Scope, ServiceSpec, SYSTEM_USER};

/// The daemon's configuration file (TOML), read by `amanad run`: the keys are the flags' names
/// with underscores. It holds paths only, never a secret.
pub fn config_file(spec: &ServiceSpec, layout: &Layout) -> String {
    let mut out = String::from(
        "# Settings of the Amana daemon. Every key is an `amanad run` option (the flag's name with
         # underscores): see `amanad run --help`, and packaging/amanad.example.toml for the list.
         # Written by `amana service install`; change it, then restart the service.
",
    );
    let mut line = |key: &str, value: String| {
        out.push_str(&format!("{key} = {value}\n"));
    };
    let text = |p: &std::path::Path| toml_string(&p.to_string_lossy());
    let passphrase = match &spec.passphrase {
        PassphraseSetup::ExistingFile(path) => path.clone(),
        PassphraseSetup::Write(_) | PassphraseSetup::Later => layout.passphrase_file.clone(),
    };
    line("passphrase_file", text(&passphrase));
    let DaemonOptions {
        rendezvous,
        relay,
        relay_quic_port,
        relay_token,
        hosting_quota_gib,
        memory_mb,
    } = &spec.options;
    if let Some(url) = rendezvous {
        line("rendezvous", toml_string(url));
    }
    if let Some(url) = relay {
        line("relay", toml_string(url));
    }
    if let Some(port) = relay_quic_port {
        line("relay_quic_port", port.to_string());
    }
    match relay_token {
        Some(RelayToken::File(path)) => line("relay_token_file", text(path)),
        Some(RelayToken::Write(_)) => line("relay_token_file", text(&layout.relay_token_file)),
        None => {}
    }
    if let Some(gib) = hosting_quota_gib {
        line("hosting_quota_gib", gib.to_string());
    }
    if let Some(mb) = memory_mb {
        line("memory_mb", mb.to_string());
    }
    out
}

/// A TOML basic string.
fn toml_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The systemd unit, for a user or a system service.
pub fn systemd_unit(spec: &ServiceSpec, layout: &Layout) -> String {
    let bindir = spec.service_bindir.display();
    let config_file = layout.config_file.display();
    let data_dir = spec.data_dir.display();
    let mut out = String::from(
        "# Written by `amana service install`. Settings: the configuration file below; logs: \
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
        "Environment=AMANAD_CONFIG={config_file}\n\
         Environment=AMANA_DATA_DIR={data_dir}\n\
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
<!-- Written by the amana service installer. Settings: the configuration file below. -->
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
    <key>AMANAD_CONFIG</key>
    <string>{config_file}</string>
    <key>AMANA_DATA_DIR</key>
    <string>{data_dir}</string>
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
        config_file = layout.config_file.display(),
        data_dir = spec.data_dir.display(),
    )
}

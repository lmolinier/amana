#!/bin/sh
# Installs or updates the Amana command line (`amana`) and daemon (`amanad`) from the GitHub
# releases. Running it again updates: it does nothing when the installed version is current.
#
#   curl -fsSL https://raw.githubusercontent.com/lmolinier/amana/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/lmolinier/amana/main/install.sh | sh -s -- --version v0.3.0
#
# Options:
#   --version vX.Y.Z   install this release instead of the latest
#   --prefix DIR       where to put the binaries (default: /usr/local/bin as root,
#                      otherwise ~/.local/bin)
#   --force            reinstall even if this version is already installed (repairs a damaged
#                      install; with --version, also reinstalls or downgrades to that release)
#   --no-completions   do not set up shell completions (by default the bash, zsh and fish files
#                      are installed and, for a non-root install, a marked block is added to
#                      ~/.zshrc and ~/.bashrc so that they are loaded; --uninstall removes it)
#   --service          also install the daemon as a user service (systemd on Linux, launchd on
#                      macOS) from the release; it is never started for you: it needs the
#                      node's passphrase in a file first (the script tells you how)
#   --check            only say whether an update is available
#   --uninstall        remove the binaries (your data, in ~/.amana or wherever you put it, is kept)
#   --help
#
# Every download is verified against the release's SHA256SUMS before anything is installed.
# macOS users should prefer Homebrew: brew tap lmolinier/amana https://github.com/lmolinier/amana
set -eu

REPO="${AMANA_REPO:-lmolinier/amana}"
# Only tests change this: the server that stands in for github.com.
SITE="${AMANA_SITE:-https://github.com}"
BINARIES="amana amanad"
version=""
prefix=""
mode="install"
completions=1
force=0
service=0

say() { printf '%s\n' "$*"; }
die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }

usage() {
  if [ -r "$0" ] && grep -q '^# Installs or updates' "$0" 2>/dev/null; then
    sed -n '2,/^set -eu/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'
  else
    say "usage: install.sh [--version vX.Y.Z] [--prefix DIR] [--check] [--uninstall]"
  fi
}

while [ $# -gt 0 ]; do
  case "$1" in
    --version) [ $# -ge 2 ] || die "--version needs a value"; version="$2"; shift 2 ;;
    --prefix) [ $# -ge 2 ] || die "--prefix needs a value"; prefix="$2"; shift 2 ;;
    --no-completions) completions=0; shift ;;
    --force) force=1; shift ;;
    --service) service=1; shift ;;
    --check) mode="check"; shift ;;
    --uninstall) mode="uninstall"; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
done

if [ -z "$prefix" ]; then
  if [ "$(id -u)" -eq 0 ]; then prefix=/usr/local/bin; else prefix="$HOME/.local/bin"; fi
fi

installed_version() {
  [ -x "$prefix/amana" ] || return 0
  "$prefix/amana" --version 2>/dev/null | awk '{print $2}' | head -n 1
}

# Where each shell looks for completions: system-wide as root, in the home directory otherwise.
if [ "$(id -u)" -eq 0 ]; then
  bash_dir=/usr/share/bash-completion/completions
  zsh_dir=/usr/local/share/zsh/site-functions
  fish_dir=/usr/share/fish/vendor_completions.d
else
  data="${XDG_DATA_HOME:-$HOME/.local/share}"
  bash_dir="$data/bash-completion/completions"
  zsh_dir="$data/zsh/site-functions"
  fish_dir="${XDG_CONFIG_HOME:-$HOME/.config}/fish/completions"
fi
completion_file() { # shell binary
  case "$1" in
    bash) printf '%s/%s' "$bash_dir" "$2" ;;
    zsh) printf '%s/_%s' "$zsh_dir" "$2" ;;
    fish) printf '%s/%s.fish' "$fish_dir" "$2" ;;
  esac
}

# Shells that do not look in our directory by themselves (zsh, and bash without the
# bash-completion package) get a small block, delimited by markers so that it is replaced on
# update and removed on uninstall.
BEGIN_MARK="# >>> amana completions >>>"
END_MARK="# <<< amana completions <<<"
rc_remove() { # file
  [ -f "$1" ] || return 0
  grep -qF "$BEGIN_MARK" "$1" || return 0
  awk -v b="$BEGIN_MARK" -v e="$END_MARK" '$0 == b {skip=1} !skip {print} $0 == e {skip=0}' "$1" > "$1.amana.tmp" \
    && cat "$1.amana.tmp" > "$1"
  rm -f "$1.amana.tmp"
}
rc_add() { # file, then the block's lines on stdin
  rc_remove "$1"
  { printf '\n%s\n' "$BEGIN_MARK"; cat; printf '%s\n' "$END_MARK"; } >> "$1"
}
zshrc="${ZDOTDIR:-$HOME}/.zshrc"
bashrc="$HOME/.bashrc"
[ -f "$bashrc" ] || bashrc="$HOME/.bash_profile"

# The daemon as a user service (systemd user unit, or launchd agent on macOS).
uid=$(id -u)
if [ "$(uname -s)" = Darwin ]; then
  unit_src="org.amana.amanad.plist"
  unit_file="$HOME/Library/LaunchAgents/org.amana.amanad.plist"
else
  unit_src="amanad.service"
  unit_file="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/amanad.service"
fi
service_installed() { [ -f "$unit_file" ]; }
service_active() {
  if [ "$(uname -s)" = Darwin ]; then
    launchctl print "gui/$uid/org.amana.amanad" >/dev/null 2>&1
  else
    command -v systemctl >/dev/null 2>&1 && systemctl --user is-active --quiet amanad 2>/dev/null
  fi
}
service_restart() {
  if [ "$(uname -s)" = Darwin ]; then
    launchctl kickstart -k "gui/$uid/org.amana.amanad"
  else
    systemctl --user restart amanad
  fi
}
service_remove() {
  service_installed || return 0
  if [ "$(uname -s)" = Darwin ]; then
    launchctl bootout "gui/$uid/org.amana.amanad" >/dev/null 2>&1 || true
  elif command -v systemctl >/dev/null 2>&1; then
    systemctl --user disable --now amanad >/dev/null 2>&1 || true
  fi
  rm -f "$unit_file"
  if [ "$(uname -s)" != Darwin ] && command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload >/dev/null 2>&1 || true
  fi
  say "removed the service ($unit_file)"
}
# Installs the unit shipped in the archive ($1 = its directory), pointing at $prefix.
service_install() {
  [ "$uid" -ne 0 ] || die "--service installs a *user* service: run it as the user who owns the node, not as root"
  [ -f "$1/service/$unit_src" ] || die "this release has no service files (needs a newer release)"
  mkdir -p "$(dirname "$unit_file")"
  sed -e "s|@BINDIR@|$prefix|g" -e "s|@HOME@|$HOME|g" "$1/service/$unit_src" > "$unit_file"
  [ "$(uname -s)" = Darwin ] && mkdir -p "$HOME/Library/Logs"
  say "Installed the service: $unit_file"
  pass="${XDG_CONFIG_HOME:-$HOME/.config}/amana/passphrase"
  say "To start it:"
  say "  1. put the node's passphrase in $pass (chmod 600: whoever reads it can unlock the node)"
  if [ "$(uname -s)" = Darwin ]; then
    say "  2. launchctl bootstrap gui/$uid $unit_file"
  else
    command -v systemctl >/dev/null 2>&1 && systemctl --user daemon-reload >/dev/null 2>&1 || true
    say "  2. systemctl --user enable --now amanad"
    say "  3. loginctl enable-linger \"\$USER\"   (keeps it running when you are logged out)"
  fi
  say "Options (relay, rendezvous, data directory...) go in ~/.config/amana/amanad.env"
}

if [ "$mode" = "uninstall" ]; then
  service_remove
  if [ "$(id -u)" -ne 0 ]; then rc_remove "$zshrc"; rc_remove "$HOME/.bashrc"; rc_remove "$HOME/.bash_profile"; fi
  rm -f "$prefix/amanad-service"
  for b in $BINARIES; do
    if [ -e "$prefix/$b" ]; then rm -f "$prefix/$b"; say "removed $prefix/$b"; fi
    for sh in bash zsh fish; do rm -f "$(completion_file "$sh" "$b")"; done
  done
  exit 0
fi

command -v curl >/dev/null 2>&1 || die "curl is required"
command -v tar >/dev/null 2>&1 || die "tar is required"
if command -v sha256sum >/dev/null 2>&1; then
  sha256() { sha256sum "$1" | awk '{print $1}'; }
elif command -v shasum >/dev/null 2>&1; then
  sha256() { shasum -a 256 "$1" | awk '{print $1}'; }
else
  die "sha256sum or shasum is required to verify the download"
fi

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target="x86_64-unknown-linux-gnu" ;;
  Linux-aarch64|Linux-arm64) target="aarch64-unknown-linux-gnu" ;;
  Darwin-arm64) target="aarch64-apple-darwin" ;;
  *) die "no build for $(uname -s) $(uname -m) (available: Linux x86_64 and arm64, macOS arm64)" ;;
esac

if [ -z "$version" ]; then
  # The "latest" redirect avoids the API (and its rate limit).
  url=$(curl -fsSL -o /dev/null -w '%{url_effective}' "$SITE/$REPO/releases/latest") \
    || die "cannot reach GitHub"
  version="${url##*/}"
  case "$version" in v[0-9]*) ;; *) die "no release found for $REPO" ;; esac
fi
case "$version" in v[0-9]*) ;; *) version="v$version" ;; esac
wanted="${version#v}"
current="$(installed_version || true)"

# Completions come from the binary that is installed, so they always match its commands. A
# failure here (read-only home, older release without the command) never fails the install.
setup_completions() {
  [ "$completions" -eq 1 ] || return 0
  tmp=$(mktemp)
  for b in $BINARIES; do
    for sh in bash zsh fish; do
      file=$(completion_file "$sh" "$b")
      if mkdir -p "$(dirname "$file")" 2>/dev/null \
        && "$prefix/$b" completions "$sh" > "$tmp" 2>/dev/null \
        && cp "$tmp" "$file" 2>/dev/null; then :; else rm -f "$file" 2>/dev/null || true; fi
    done
  done
  if [ "$(id -u)" -ne 0 ]; then
    if [ -f "$(completion_file zsh amana)" ] && { [ -f "$zshrc" ] || [ "${SHELL##*/}" = zsh ]; }; then
      rc_add "$zshrc" <<RC
fpath=("$zsh_dir" \$fpath)
autoload -Uz compinit && compinit
RC
    fi
    if [ -f "$(completion_file bash amana)" ] && [ -f "$bashrc" ]; then
      rc_add "$bashrc" <<RC
for f in "$bash_dir/amana" "$bash_dir/amanad"; do [ -r "\$f" ] && . "\$f"; done
RC
    fi
  fi
  for sh in bash zsh fish; do
    if [ -f "$(completion_file "$sh" amana)" ]; then
      say "Completions installed: open a new shell to use them."
      break
    fi
  done
  rm -f "$tmp"
}

if [ "$current" = "$wanted" ] && { { [ "$force" -eq 0 ] && [ "$service" -eq 0 ]; } || [ "$mode" = check ]; }; then
  say "amana $current is already installed in $prefix: up to date."
  [ "$mode" = "install" ] && setup_completions
  exit 0
fi
if [ "$mode" = "check" ]; then
  if [ -n "$current" ]; then say "update available: $current -> $wanted"; else say "not installed; $wanted is available"; fi
  exit 0
fi

archive="amana-$version-$target.tar.gz"
base="$SITE/$REPO/releases/download/$version"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT INT TERM

say "Downloading ${archive}..."
curl -fsSL -o "$work/$archive" "$base/$archive" || die "cannot download $base/$archive (does this release exist?)"
curl -fsSL -o "$work/SHA256SUMS" "$base/SHA256SUMS" || die "cannot download the checksums"
expected=$(awk -v f="$archive" '$2 == f {print $1}' "$work/SHA256SUMS")
[ -n "$expected" ] || die "$archive is not listed in SHA256SUMS"
[ "$(sha256 "$work/$archive")" = "$expected" ] || die "checksum mismatch for $archive: nothing was installed"

tar xzf "$work/$archive" -C "$work"
dir="$work/amana-$version-$target"
mkdir -p "$prefix" || die "cannot create $prefix (try --prefix, or run as root)"
[ -w "$prefix" ] || die "$prefix is not writable (try --prefix ~/.local/bin, or run as root)"
for b in $BINARIES; do
  [ -f "$dir/$b" ] || die "$b is missing from the archive"
  # Copy beside the destination, then rename: a running daemon keeps its old binary, and a
  # failure never leaves a half-written executable.
  cp "$dir/$b" "$prefix/.$b.new" && chmod 755 "$prefix/.$b.new" && mv -f "$prefix/.$b.new" "$prefix/$b"
done

# The service script is optional: releases before it was added do not have one.
if [ -f "$dir/amanad-service" ]; then
  cp "$dir/amanad-service" "$prefix/.amanad-service.new" && chmod 755 "$prefix/.amanad-service.new" \
    && mv -f "$prefix/.amanad-service.new" "$prefix/amanad-service"
fi

setup_completions
[ "$service" -eq 0 ] || service_install "$dir"

if [ "$current" = "$wanted" ]; then say "Reinstalled amana $wanted in $prefix."
elif [ -n "$current" ]; then say "Updated amana $current -> $wanted in $prefix."; else say "Installed amana $wanted in $prefix."; fi
case ":$PATH:" in
  *":$prefix:"*) ;;
  *) say "Note: $prefix is not in your PATH. Add: export PATH=\"$prefix:\$PATH\"" ;;
esac
if service_installed && service_active; then
  # The daemon keeps running the old binary until it restarts: the service manager does it.
  if service_restart; then say "Restarted the amanad service on the new version."; else say "Could not restart the amanad service: restart it yourself."; fi
elif command -v pgrep >/dev/null 2>&1 && pgrep -x amanad >/dev/null 2>&1; then
  say "amanad is running: restart it to use the new version."
fi
say "Check: $prefix/amana --version"

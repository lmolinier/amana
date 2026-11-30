#!/bin/sh
# Tests install.sh end to end against a fake release served locally (no network, no real
# binaries): install, up to date, --force, completions wired into the shell files, --service,
# --uninstall. Needs python3. Run from anywhere: packaging/test-install.sh
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
server=""
cleanup() { [ -z "$server" ] || kill "$server" 2>/dev/null || true; rm -rf "$work"; }
trap cleanup EXIT INT TERM

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=x86_64-unknown-linux-gnu ;;
  Linux-aarch64|Linux-arm64) target=aarch64-unknown-linux-gnu ;;
  Darwin-arm64) target=aarch64-apple-darwin ;;
  *) echo "no build for this platform: skipped"; exit 0 ;;
esac

# --- the fake release
version=v9.9.9
pkg="$work/pkg/amana-$version-$target"
dl="$work/srv/o/r/releases/download/$version"
mkdir -p "$pkg" "$dl" "$work/home"
for b in amana amanad; do
  # The fake binaries answer --version and completions, and `amana` records `service` calls.
  # shellcheck disable=SC2016 # the fake binary expands $1 and $2 itself
  printf '#!/bin/sh\ncase "$1" in --version) echo "%s 9.9.9";; completions) echo "# completions of %s for $2";; service) echo "$*" >> "$HOME/service-calls";; esac\n' "$b" "$b" > "$pkg/$b"
  chmod +x "$pkg/$b"
done
cp "$root/packaging/service/amanad-service" "$pkg/"
(cd "$work/pkg" && tar czf "$dl/amana-$version-$target.tar.gz" "amana-$version-$target")
(cd "$dl" && if command -v sha256sum >/dev/null 2>&1; then sha256sum "amana-$version-$target.tar.gz"; else shasum -a 256 "amana-$version-$target.tar.gz"; fi > SHA256SUMS)

cat > "$work/server.py" <<PY
import http.server, os, sys
os.chdir("$work/srv")
class H(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path.endswith("/releases/latest"):
            self.send_response(302); self.send_header("Location", self.path.replace("latest", "tag/$version")); self.send_header("Content-Length", "0"); self.end_headers(); return
        if "/releases/tag/" in self.path:
            self.send_response(200); self.send_header("Content-Length", "2"); self.end_headers(); self.wfile.write(b"ok"); return
        super().do_GET()
    def log_message(self, *a): pass
srv = http.server.HTTPServer(("127.0.0.1", 0), H)
open("$work/port", "w").write(str(srv.server_port))
srv.serve_forever()
PY
python3 "$work/server.py" &
server=$!
i=0
while [ ! -s "$work/port" ]; do i=$((i + 1)); [ "$i" -lt 100 ] || { echo "server did not start"; exit 1; }; sleep 0.1; done

port=$(cat "$work/port")
export AMANA_SITE="http://127.0.0.1:$port" AMANA_REPO=o/r HOME="$work/home" SHELL=/bin/zsh
unset XDG_DATA_HOME XDG_CONFIG_HOME ZDOTDIR
prefix="$work/bin"
install() { sh "$root/install.sh" --prefix "$prefix" "$@" 2>&1; }
fail() { echo "FAILED: $*" >&2; exit 1; }
has() { printf '%s' "$1" | grep -q "$2" || fail "expected '$2' in: $1"; }
count() { grep -c ">>> amana completions" "$1" || true; }

printf '# zsh\n' > "$HOME/.zshrc"; printf '# bash\n' > "$HOME/.bashrc"

out=$(install --check); has "$out" "not installed"
out=$(install); has "$out" "Installed amana 9.9.9"
[ -x "$prefix/amana" ] && [ -x "$prefix/amanad" ] && [ -x "$prefix/amanad-service" ] || fail "binaries missing"
[ -f "$HOME/.config/fish/completions/amana.fish" ] || fail "fish completions missing"
[ -f "$HOME/.local/share/zsh/site-functions/_amanad" ] || fail "zsh completions missing"
[ "$(count "$HOME/.zshrc")" = 1 ] && [ "$(count "$HOME/.bashrc")" = 1 ] || fail "completion blocks not added once"
echo "ok  install, completions and shell files"

out=$(install); has "$out" "up to date"
[ "$(count "$HOME/.zshrc")" = 1 ] || fail "block duplicated on re-run"
: > "$HOME/.zshrc"; install >/dev/null
[ "$(count "$HOME/.zshrc")" = 1 ] || fail "block not restored on an up-to-date install"
out=$(install --check --force); has "$out" "up to date"
echo "ok  up to date, repair of the shell file, --check ignores --force"

echo broken > "$prefix/amanad"
out=$(install --force); has "$out" "Reinstalled amana 9.9.9"
"$prefix/amanad" --version | grep -q 9.9.9 || fail "--force did not repair amanad"
echo "ok  --force"

[ ! -f "$HOME/service-calls" ] || fail "the service installer ran without --service"
: > "$work/tty" # stands in for the terminal
out=$(AMANA_TTY="$work/tty" install --service)
grep -q '^service install$' "$HOME/service-calls" || fail "--service did not run amana service install"
out=$(AMANA_TTY="$work/no-such-tty" install --service); has "$out" "No terminal here"
[ "$(grep -c '^service install$' "$HOME/service-calls")" = 1 ] || fail "ran without a terminal"
echo "ok  --service hands over to amana service install (when there is a terminal)"

out=$(install --uninstall)
[ ! -e "$prefix/amana" ] && [ ! -e "$prefix/amanad-service" ] || fail "uninstall left files"
has "$out" "removed the service"
[ "$(count "$HOME/.zshrc")" = 0 ] && [ "$(count "$HOME/.bashrc")" = 0 ] || fail "uninstall left shell blocks"
[ ! -e "$HOME/.config/fish/completions/amana.fish" ] || fail "uninstall left completions"
echo "ok  --uninstall asks amana to remove the service, then removes binaries, completions and shell blocks"

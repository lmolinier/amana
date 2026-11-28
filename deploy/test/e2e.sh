#!/bin/sh
# End-to-end test of the deployment recipe, with no domain and no Internet:
#   - builds and starts the stack (service, Caddy, relay) with Caddy's internal certificates;
#   - checks the rendezvous service through Caddy (TLS, errors, per-address limit despite a
#     spoofed X-Forwarded-For, internal port not published);
#   - runs real clients against the relay: correct token accepted, wrong token and missing token
#     refused (crates/net/tests/relay_deployed.rs).
# Usage: deploy/test/e2e.sh   (Docker and Rust required; ~2 min once the images are built)
set -eu
cd "$(dirname "$0")/.."
dc() { docker compose -f compose.yaml -f test/compose.yaml --env-file test/test.env "$@"; }
cleanup() { dc down -v >/dev/null 2>&1 || true; rm -f "$CA"; }
CA="$(mktemp)"
trap cleanup EXIT

dc up -d --build
echo "Waiting for the relay…"
i=0
until dc logs relay 2>&1 | grep -q "relay" && [ "$(dc ps --status running --services | grep -c .)" -ge 3 ] \
  && echo | openssl s_client -connect 127.0.0.1:18443 -servername relay.localhost >/dev/null 2>&1; do
  i=$((i + 1)); [ "$i" -gt 90 ] && { echo "The relay did not start:"; dc logs relay; exit 1; }
  sleep 2
done
dc exec -T caddy cat /data/caddy/pki/authorities/local/root.crt > "$CA"

c() { curl -s --cacert "$CA" --resolve rdv.localhost:9443:127.0.0.1 "$@"; }
[ "$(c https://rdv.localhost:9443/healthz)" = "ok" ] || { echo "FAILED: /healthz via TLS"; exit 1; }
echo "OK  rendezvous service reachable over HTTPS through Caddy"
[ "$(c -o /dev/null -w '%{http_code}' -X POST -H 'content-type: application/json' -d '{}' https://rdv.localhost:9443/v1/routes/lookup)" -ge 400 ] \
  || { echo "FAILED: an invalid request should be refused"; exit 1; }
echo "OK  invalid request refused"
limited=0
for i in $(seq 1 150); do
  code=$(c -o /dev/null -w '%{http_code}' -H "X-Forwarded-For: 10.1.1.$((i % 250))" https://rdv.localhost:9443/healthz)
  [ "$code" = "429" ] && limited=$((limited + 1))
done
[ "$limited" -gt 0 ] || { echo "FAILED: the per-address limit must apply despite a spoofed X-Forwarded-For"; exit 1; }
echo "OK  per-address limit applied despite a spoofed X-Forwarded-For ($limited refusals out of 150)"
if curl -s -o /dev/null --max-time 3 http://127.0.0.1:8080/healthz; then
  echo "FAILED: internal port 8080 is published"; exit 1
fi
echo "OK  the service's internal port is not published"

cd ..
AMANA_E2E_RELAY_URL=https://relay.localhost:18443 AMANA_E2E_RELAY_QUIC_PORT=17842 \
AMANA_E2E_RELAY_CA="$CA" AMANA_E2E_RELAY_TOKEN=test-token-0123456789abcdef \
  cargo test -p amana-net --test relay_deployed -- --ignored --nocapture
echo "OK  relay: correct token accepted, wrong token and missing token refused"
echo "Recipe validated."

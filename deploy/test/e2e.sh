#!/bin/sh
# Essai de bout en bout de la recette de déploiement, sans domaine ni Internet:
#   - construit et démarre la pile (service, Caddy, relais) avec les certificats internes de Caddy;
#   - vérifie le service de rendez-vous à travers Caddy (TLS, erreurs, limite par adresse malgré un
#     X-Forwarded-For usurpé, port interne non publié);
#   - lance de vrais clients contre le relais: bon jeton accepté, mauvais jeton et absence de jeton
#     refusés (crates/net/tests/relay_deployed.rs).
# Usage: deploy/test/e2e.sh   (Docker et Rust requis; ~2 min une fois les images construites)
set -eu
cd "$(dirname "$0")/.."
dc() { docker compose -f compose.yaml -f test/compose.yaml --env-file test/test.env "$@"; }
cleanup() { dc down -v >/dev/null 2>&1 || true; rm -f "$CA"; }
CA="$(mktemp)"
trap cleanup EXIT

dc up -d --build
echo "Attente du relais…"
i=0
until dc logs relay 2>&1 | grep -q "relay" && [ "$(dc ps --status running --services | grep -c .)" -ge 3 ] \
  && echo | openssl s_client -connect 127.0.0.1:18443 -servername relay.localhost >/dev/null 2>&1; do
  i=$((i + 1)); [ "$i" -gt 90 ] && { echo "Le relais n'a pas démarré:"; dc logs relay; exit 1; }
  sleep 2
done
dc exec -T caddy cat /data/caddy/pki/authorities/local/root.crt > "$CA"

c() { curl -s --cacert "$CA" --resolve rdv.localhost:9443:127.0.0.1 "$@"; }
[ "$(c https://rdv.localhost:9443/healthz)" = "ok" ] || { echo "ÉCHEC: /healthz via TLS"; exit 1; }
echo "OK  service de rendez-vous joignable en HTTPS via Caddy"
[ "$(c -o /dev/null -w '%{http_code}' -X POST -H 'content-type: application/json' -d '{}' https://rdv.localhost:9443/v1/routes/lookup)" -ge 400 ] \
  || { echo "ÉCHEC: une requête invalide devrait être refusée"; exit 1; }
echo "OK  requête invalide refusée"
limited=0
for i in $(seq 1 150); do
  code=$(c -o /dev/null -w '%{http_code}' -H "X-Forwarded-For: 10.1.1.$((i % 250))" https://rdv.localhost:9443/healthz)
  [ "$code" = "429" ] && limited=$((limited + 1))
done
[ "$limited" -gt 0 ] || { echo "ÉCHEC: la limite par adresse doit s'appliquer malgré un X-Forwarded-For usurpé"; exit 1; }
echo "OK  limite par adresse appliquée malgré un X-Forwarded-For usurpé ($limited refus sur 150)"
if curl -s -o /dev/null --max-time 3 http://127.0.0.1:8080/healthz; then
  echo "ÉCHEC: le port interne 8080 est publié"; exit 1
fi
echo "OK  le port interne du service n'est pas publié"

cd ..
AMANA_E2E_RELAY_URL=https://relay.localhost:18443 AMANA_E2E_RELAY_QUIC_PORT=17842 \
AMANA_E2E_RELAY_CA="$CA" AMANA_E2E_RELAY_TOKEN=jeton-de-test-0123456789abcdef \
  cargo test -p amana-net --test relay_deployed -- --ignored --nocapture
echo "OK  relais: bon jeton accepté, mauvais jeton et absence de jeton refusés"
echo "Recette validée."

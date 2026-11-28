#!/bin/sh
# Prépare la configuration du relais, attend que Caddy ait obtenu le certificat du domaine, puis
# lance iroh-relay. Le certificat est relu régulièrement (renouvellement sans redémarrage).
set -eu
: "${RELAY_DOMAIN:?RELAY_DOMAIN est requis}"
: "${IROH_RELAY_ACCESS_TOKEN:?IROH_RELAY_ACCESS_TOKEN est requis (voir .env.example)}"
ISSUER="${CERT_ISSUER_DIR:-acme-v02.api.letsencrypt.org-directory}"
DIR="/caddy-data/caddy/certificates/$ISSUER/$RELAY_DOMAIN"
CRT="$DIR/$RELAY_DOMAIN.crt"
KEY="$DIR/$RELAY_DOMAIN.key"

echo "En attente du certificat de $RELAY_DOMAIN ($CRT)…"
i=0
while [ ! -s "$CRT" ] || [ ! -s "$KEY" ]; do
  i=$((i + 1))
  if [ "$i" -gt 180 ]; then
    echo "Certificat introuvable après 3 minutes: le domaine pointe-t-il vers ce serveur ? (ports 80 et 443 ouverts)" >&2
    exit 1
  fi
  sleep 1
done

cat > /tmp/relay.toml <<TOML
enable_relay = true
enable_quic_addr_discovery = true
enable_metrics = false
# Page d'accueil HTTP seulement; tout le reste passe par HTTPS.
http_bind_addr = "0.0.0.0:8080"

# Seuls les nœuds qui présentent ce jeton peuvent relayer (le jeton réel vient de
# IROH_RELAY_ACCESS_TOKEN). Retirez cette section pour un relais ouvert à tous.
[access]
shared_token = ["remplace-par-IROH_RELAY_ACCESS_TOKEN"]

[tls]
https_bind_addr = "0.0.0.0:8443"
quic_bind_addr = "0.0.0.0:7842"
cert_mode = "Reloading"
manual_cert_path = "$CRT"
manual_key_path = "$KEY"
TOML

exec iroh-relay --config-path /tmp/relay.toml

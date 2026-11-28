#!/bin/sh
# Prepares the relay configuration, waits for Caddy to obtain the domain's certificate, then
# starts iroh-relay. The certificate is re-read regularly (renewal without a restart).
set -eu
: "${RELAY_DOMAIN:?RELAY_DOMAIN is required}"
: "${IROH_RELAY_ACCESS_TOKEN:?IROH_RELAY_ACCESS_TOKEN is required (see .env.example)}"
ISSUER="${CERT_ISSUER_DIR:-acme-v02.api.letsencrypt.org-directory}"
DIR="/caddy-data/caddy/certificates/$ISSUER/$RELAY_DOMAIN"
CRT="$DIR/$RELAY_DOMAIN.crt"
KEY="$DIR/$RELAY_DOMAIN.key"

echo "Waiting for the certificate of $RELAY_DOMAIN ($CRT)…"
i=0
while [ ! -s "$CRT" ] || [ ! -s "$KEY" ]; do
  i=$((i + 1))
  if [ "$i" -gt 180 ]; then
    echo "Certificate not found after 3 minutes: does the domain point to this server? (ports 80 and 443 open)" >&2
    exit 1
  fi
  sleep 1
done

cat > /tmp/relay.toml <<TOML
enable_relay = true
enable_quic_addr_discovery = true
enable_metrics = false
# HTTP landing page only; everything else goes through HTTPS.
http_bind_addr = "0.0.0.0:8080"

# Only nodes presenting this token can relay (the real token comes from
# IROH_RELAY_ACCESS_TOKEN). Remove this section for a relay open to everyone.
[access]
shared_token = ["replaced-by-IROH_RELAY_ACCESS_TOKEN"]

[tls]
https_bind_addr = "0.0.0.0:8443"
quic_bind_addr = "0.0.0.0:7842"
cert_mode = "Reloading"
manual_cert_path = "$CRT"
manual_key_path = "$KEY"
TOML

exec iroh-relay --config-path /tmp/relay.toml

#!/bin/sh
# Starts the service. Port 8080 is reachable only through the proxy (compose's internal network):
# --trust-proxy is therefore safe here.
set -eu
set -- --listen 0.0.0.0:8080 --db /data/rendezvous.sqlite --trust-proxy \
  --max-members "${MAX_MEMBERS:-10000}"
# Private server: a /config/allow.txt file (one member public key per line) restricts access
# to those members.
if [ -s /config/allow.txt ]; then
  set -- "$@" --allow-file /config/allow.txt
fi
exec rendezvous "$@"

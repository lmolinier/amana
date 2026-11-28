#!/bin/sh
# Lance le service. Le port 8080 n'est joignable que par le proxy (réseau interne de compose):
# --trust-proxy est donc sûr ici.
set -eu
set -- --listen 0.0.0.0:8080 --db /data/rendezvous.sqlite --trust-proxy \
  --max-members "${MAX_MEMBERS:-10000}"
# Serveur privé: un fichier /config/allow.txt (une clé publique de membre par ligne) restreint
# l'accès à ces membres.
if [ -s /config/allow.txt ]; then
  set -- "$@" --allow-file /config/allow.txt
fi
exec rendezvous "$@"

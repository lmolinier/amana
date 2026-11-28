# Journal des versions

## À venir

- **Service de rendez-vous** (`rendezvous`, crates `amana-rendezvous*`): annuaire de routes
  authentifié par la clé du membre (signature, horodatage, nonce anti-rejeu), quotas, limitation
  de débit, liste d'admission optionnelle, stockage SQLite. Le nœud y publie sa route
  (`amanad --rendezvous URL`) et `amana net add --member <identité>` retrouve un membre sans
  billet. Le service ne garde aucune donnée ni secret; il n'est pas une racine de confiance.
- **Recette de déploiement** (`deploy/`): service de rendez-vous + Caddy (TLS Let's Encrypt) +
  relais `iroh-relay` (jeton partagé) en `docker compose`, avec un essai de bout en bout local
  (`deploy/test/e2e.sh`).
- **Premiers pas** (`docs/premiers-pas.md`).
- `amanad --relay-ca`: faire confiance à une autorité privée pour le relais.
- `Signature::from_bytes`, `amana_net::EndpointId`.

## 0.1.0

Première version publiée. **Non auditée: ne pas y mettre de données réelles.**

- Espaces chiffrés de bout en bout (XChaCha20-Poly1305, BLAKE3, Ed25519, HPKE), versions signées
  et chaînées, partage par clés enveloppées, rotation de clé à la révocation.
- Communauté: fondation, invitation à usage unique avec confirmation d'empreinte, admission,
  révocation.
- Réseau pair à pair (QUIC): sauvegarde croisée chez des membres qui ne peuvent rien lire,
  lecture à la demande, résilience aux pertes et coupures, relais et perçage de NAT, redirection
  de port automatique (UPnP, NAT-PMP, PCP).
- Audit des hébergeurs par défis de présence, réparation, vérification d'intégrité en tâche de
  fond, nettoyage des orphelins, rétention des versions et plafond du cache (LRU), fichiers pack.
- Limites de débit et plages horaires, budget disque pour les tâches de fond.
- CLI `amana` et daemon `amanad` (Unix).

Voir le README pour les limites connues.

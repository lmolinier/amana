# Journal des versions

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

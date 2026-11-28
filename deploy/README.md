# Héberger le service de rendez-vous et le relais

Une recette pour une communauté (famille, amis): **un petit serveur avec une adresse publique**
fait tourner le service de rendez-vous (annuaire de routes) et le relais de traversée de NAT. Les
nœuds de chacun restent chez eux, derrière leur box: ils n'ont qu'à appeler ce serveur en sortie.

> Le service ne voit **aucune donnée ni clé de déchiffrement**: seulement des adresses et des
> certificats d'appareil qui expirent en 15 minutes. Voir « Service de rendez-vous » dans le
> [README](../README.md) pour ce qu'il voit et ne voit pas.

## Ce qu'il faut

- Un serveur Linux avec une **adresse IP publique** et Docker (un VPS à quelques euros par mois
  suffit largement: le service est minuscule, le relais ne transporte que du trafic chiffré).
- **Deux noms de domaine** (ou sous-domaines) qui pointent vers cette adresse, par exemple
  `rendezvous.exemple.org` et `relais.exemple.org` (enregistrements A, et AAAA si IPv6).
- Les ports suivants ouverts dans le pare-feu du serveur:

  | Port | Rôle |
  |---|---|
  | 80/tcp, 443/tcp (et 443/udp) | Caddy: certificats Let's Encrypt et service de rendez-vous en HTTPS |
  | 8443/tcp | Relais (HTTPS) |
  | 7842/udp | Relais: découverte d'adresse QUIC (indispensable au perçage de NAT) |

## Installation

```sh
git clone https://github.com/lmolinier/amana && cd amana/deploy
cp .env.example .env            # éditez: domaines, e-mail, jeton du relais
docker compose up -d --build    # compile les deux images (quelques minutes la première fois)
docker compose ps               # les trois services doivent être « running » (« healthy »)
```

Générez le jeton du relais avec `openssl rand -hex 24` et mettez-le dans `RELAY_TOKEN`. **Sans
jeton, n'importe qui sur Internet pourrait utiliser votre relais**: le service refuse de démarrer
sans lui.

Au premier démarrage, Caddy obtient les certificats (il faut que les noms de domaine pointent déjà
vers le serveur); le relais attend le sien (jusqu'à 3 minutes), puis démarre. Vérification:

```sh
curl https://rendezvous.exemple.org/healthz          # → ok
curl -i https://relais.exemple.org:8443/relay        # → refusé (401/403): pas de jeton
```

## Configurer les nœuds

Sur le NAS de **chaque membre**:

```sh
echo -n 'le-jeton-du-relais' > ~/.amana-relay-token && chmod 600 ~/.amana-relay-token

amanad run \
  --rendezvous https://rendezvous.exemple.org \
  --relay https://relais.exemple.org:8443 \
  --relay-quic-port 7842 \
  --relay-token-file ~/.amana-relay-token
```

(Avec un certificat Let's Encrypt, rien d'autre n'est nécessaire. Pour un relais à certificat
auto-signé ou d'une autorité privée, ajoutez `--relay-ca /chemin/ca.pem`.)

Puis, pour ajouter un pair sans échanger de billet: `amana net add --member <identité du membre>`
(sa clé publique, ou son jeton `amana-member:…`, que `amana whoami` affiche).

Le jeton du relais se partage comme un mot de passe de famille: par un canal de confiance, jamais
dans un dépôt ou un message public.

## Serveur privé (recommandé)

Par défaut, n'importe quel détenteur d'une clé peut s'inscrire (avec des quotas). Pour réserver
l'annuaire à votre communauté, créez `deploy/allow.txt` avec **une clé publique de membre par
ligne** (`amana whoami` l'affiche; `#` pour les commentaires), puis décommentez la ligne
`./allow.txt:/config/allow.txt:ro` dans `compose.yaml` et relancez `docker compose up -d`.
Ajouter un membre = ajouter une ligne et relancer `docker compose restart rendezvous`.

## Exploitation

- **Mise à jour:** `git pull && docker compose up -d --build`.
- **Sauvegarde:** inutile en pratique. La base ne contient que des routes qui expirent en 15
  minutes: si elle est perdue, chaque nœud republie dans les 5 minutes. Seuls les certificats
  (volume `caddy-data`) valent la peine d'être gardés, pour éviter de redemander à Let's Encrypt
  (limites de fréquence).
- **Journaux:** `docker compose logs -f rendezvous relay caddy`.
- **Renouvellement des certificats:** automatique. Caddy renouvelle, le relais relit le fichier
  (vérification toutes les quelques minutes); aucun redémarrage.
- **Si le serveur tombe:** rien ne casse. Les nœuds gardent leurs connexions et leurs billets; seuls
  la découverte par identité et le repli par relais sont indisponibles jusqu'à son retour.

## Ce que ce serveur voit

Les adresses IP des nœuds qui s'y connectent, quels membres s'interrogent entre eux, et à quelle
fréquence; pour le relais, du trafic **chiffré de bout en bout** (volumes et horaires, pas le
contenu). Il n'enregistre pas les adresses des clients (la limitation de débit est en mémoire).
Si vous l'hébergez chez un tiers (un VPS), ce tiers peut voir ces mêmes métadonnées réseau.

## Sécurité du déploiement

- Le service de rendez-vous n'est **pas** publié sur Internet directement: seul Caddy lui parle,
  sur le réseau interne de Docker. C'est ce qui rend `--trust-proxy` sûr (le service croit
  l'adresse que Caddy lui donne). **Ne publiez pas son port 8080.**
- Les conteneurs tournent sans privilèges (`cap_drop: ALL`, `no-new-privileges`), le service avec
  un système de fichiers en lecture seule (hors `/data`).
- Le relais n'a accès aux certificats de Caddy qu'en **lecture seule**.

## Tester la recette sans domaine ni Internet

`deploy/test/` contient un essai local complet: mêmes images, ports décalés, certificats d'une
autorité interne de Caddy. Un seul script le déroule:

```sh
deploy/test/e2e.sh        # Docker et Rust requis; ~2 minutes une fois les images construites
```

Il construit et démarre la pile, puis vérifie:

- le service de rendez-vous en **HTTPS à travers Caddy**, et qu'une requête invalide est refusée;
- que la **limite par adresse** s'applique même si un client usurpe `X-Forwarded-For` (Caddy ajoute
  l'adresse réelle, que le service est seul à croire);
- que le **port interne du service n'est pas publié** sur l'hôte;
- avec de **vrais clients** (`crates/net/tests/relay_deployed.rs`): le relais, dont le certificat
  vient de Caddy, accepte le bon jeton et relaie un transfert de 2 Mio, et refuse un mauvais jeton
  comme l'absence de jeton.

Ce que cet essai **ne prouve pas**: l'obtention d'un vrai certificat Let's Encrypt (il faut un vrai
nom de domaine et Internet), ni un vrai perçage de NAT (tout est sur la même machine).
`--relay-ca` (voir plus bas) n'est utile que pour ce genre d'essai ou pour une autorité privée.

## Limites

- Un seul serveur: pas de haute disponibilité (le service est rapide à redémarrer et sans état
  précieux, donc c'est rarement un problème).
- Les certificats viennent de Let's Encrypt via Caddy: le serveur doit être joignable depuis
  Internet sur les ports 80 et 443 au moins au premier démarrage et lors des renouvellements.
- Le relais exige un jeton partagé par tous les membres (pas de jeton par membre).

# Amana

[![CI](https://github.com/lmolinier/amana/actions/workflows/ci.yml/badge.svg)](https://github.com/lmolinier/amana/actions/workflows/ci.yml) · licence [AGPL-3.0-or-later](LICENSE) · [journal des versions](CHANGELOG.md) · [sécurité](SECURITY.md) · **[premiers pas](docs/premiers-pas.md)**

Stockage de fichiers chiffré, auto-hébergé, partagé au sein d'une communauté
(famille, amis). Chaque membre héberge les sauvegardes chiffrées des autres.

> **État: partage en réseau fonctionnel entre nœuds, non audité: ne pas y mettre de données réelles.**
> Les nœuds se joignent par adresse directe ou, derrière une box, par un **relais** qui aide au
> perçage de NAT et sert de repli (voir « Franchir les box » et [deploy/README.md](deploy/README.md)). Comptes et liens de partage viendront
> avec le service de rendez-vous.

## Essayer

```sh
cargo build --release          # produit target/release/amana et target/release/amanad

# 1. Créer le nœud. Notez les 24 mots sur papier: ils ne seront plus affichés.
amana init

# 2. Démarrer le daemon (il demande la phrase secrète et garde la clé en mémoire).
amanad run &

# 3. Utiliser.
amana space create docs
amana files add docs ~/Documents/lettre.pdf --as lettres/lettre.pdf
amana files ls docs lettres
amana files get docs lettres/lettre.pdf ./lettre-retrouvee.pdf
amana files history docs
amana community create Famille
amana status
amana stop
```

### Inviter quelqu'un et partager un espace

Les invitations et les partages s'échangent par **jetons** à copier-coller (message, mail, QR…).
En mode texte, un jeton sort seul sur la sortie standard et les consignes sur la sortie d'erreur:
`amana … > invitation.txt` ou `$(amana …)` fonctionnent. Passer `-` à la place d'un jeton le lit
sur l'entrée standard.

```sh
# Alice (administratrice de « Famille »)
amana community invite Famille                 # -> amana-invite:…   (à usage unique, 60 min)

# Bob
amana community join <invitation>              # -> amana-join:…     + son empreinte

# Alice vérifie l'empreinte que Bob lui annonce par un autre canal (voix, message)
amana community admit Famille <demande>        # demande confirmation; ou --fingerprint "…"
                                               # -> amana-welcome:…

# Bob
amana community accept <certificat>

# Partager un espace en lecture
amana whoami                                   # Bob: son jeton amana-member:…
amana space share photos <jeton-de-Bob>        # Alice -> amana-grant:…
amana space accept <partage> --name photos-alice   # Bob

# Retirer un lecteur ou un membre
amana space revoke photos <début-de-son-identifiant>
amana community remove Famille <début-de-son-identifiant>   # -> mise à jour à faire importer
amana community import Famille <mise-à-jour>
```

L'admission exige l'**empreinte** du demandeur (8 groupes de 4 caractères). Sans elle, un
intermédiaire qui aurait remplacé la clé de Bob pendant l'échange des jetons serait admis à sa
place.

### Se connecter et partager par le réseau

Chaque nœud a une identité réseau (la clé de son appareil) et se joint à partir d'un **billet**.

```sh
amanad run                         # écoute en UDP sur le port 7653 (--listen pour en changer)

amana net info                     # identité réseau, adresses, pairs, et votre billet amana-peer:…
amana net add <billet-de-Alice>    # Bob se connecte à Alice (elle doit être de confiance)
amana net add <billet> --via <ip:port>   # même chose, en passant par une adresse donnée
                                   # (redirection de port sur la box)
amana net remove <début-d'id>
amana net sync                     # synchronise maintenant (sinon: toutes les 60 s et après
                                   # chaque écriture)
amana space pull photos-alice      # copie locale complète d'un espace partagé
amana hosting                      # ce que ce nœud héberge pour les autres membres
```

Ce que le réseau fait, sans autre commande:

- **Lecture à la demande.** Bob lit `photos-alice` comme un dossier local: les versions et les
  chunks manquants sont récupérés chez les pairs, en parallèle, vérifiés par leur hash, puis
  conservés (et resservis aux autres).
- **Sauvegarde croisée.** Chaque espace dont vous êtes propriétaire est répliqué chez 2 membres
  de la communauté (`--replication`), qui l'hébergent **sans pouvoir le lire**, dans la limite d'un
  quota par membre (`--hosting-quota-gib`, 50 par défaut). Si vous êtes éteint, vos lecteurs lisent
  la copie de vos hébergeurs.
- **Annuaire.** Les révocations de membres se propagent d'elles-mêmes.

Un pair n'est accepté que s'il est **membre d'une de vos communautés**, **propriétaire d'un espace
que vous lisez**, **lecteur d'un de vos espaces** (lecture seule, aucun hébergement), ou un autre
appareil de **votre propre identité** (par exemple votre téléphone). Les droits sont revérifiés à
chaque requête: retirer un membre coupe aussi ses connexions déjà ouvertes.

Les données sont dans `~/.amana` (ou `--data-dir`, ou `$AMANA_DATA_DIR`). Toutes les commandes
acceptent `--json` pour les scripts. Codes de sortie: 0 succès, 1 erreur, 2 usage incorrect,
3 daemon injoignable. La phrase secrète se saisit au terminal, ou par `--passphrase-file` /
`--passphrase-stdin`; elle n'est jamais passée en argument.

Perdu l'appareil ? `amana recover` recrée l'identité depuis les 24 mots et retrouve les espaces
dont les versions sont encore présentes dans le répertoire.

### Franchir les box (perçage de NAT et relais)

Deux nœuds derrière des box différentes ne peuvent pas se joindre directement. On ajoute un
**relais** (`--relay`), puis tout est automatique:

1. Chaque nœud se connecte au relais, qui l'aide à découvrir son adresse publique. Le billet
   (`amana net info`) contient l'URL du relais.
2. La première connexion passe **par le relais** (repli chiffré de bout en bout: il ne voit que
   des octets chiffrés, leurs tailles et qui parle à qui).
3. Pendant ce temps, les deux nœuds tentent un **perçage de NAT** (QUIC multi-chemins d'iroh).
   S'il réussit, le trafic bascule sur la liaison directe, sans coupure. Sinon il reste sur le
   relais. `amana net info` indique le chemin de chaque pair: `direct` ou `relais`.
4. Si le relais tombe, une liaison directe déjà établie continue; sans relais joignable au
   démarrage, le nœud démarre quand même et les liaisons directes restent possibles.

```sh
amanad run --relay https://relay.exemple.org
# options: --relay-quic-port <port UDP de découverte d'adresse>  --relay-token-file <fichier>
#          --relay-ca <certificat PEM d'une autorité privée>
```

Le relais est le serveur officiel `iroh-relay` (open source, aucune donnée ni secret: il peut être
hébergé par le projet, par vous, ou par un membre de la communauté):

```sh
cargo install iroh-relay --features server
iroh-relay --dev                   # essai local en HTTP clair (port 3340)
iroh-relay --config-path relay.toml  # production: TLS (certificat manuel ou Let's Encrypt),
                                   # port UDP de découverte d'adresse QUIC, jeton d'accès
```

**Redirection automatique (UPnP, NAT-PMP, PCP).** Le daemon demande à la box d'ouvrir son port
UDP, ce qu'iroh fait déjà par défaut. Si la box accepte, l'adresse publique obtenue entre dans le
billet et un pair peut se connecter directement, sans relais ni perçage. `amana net info` affiche
`Publique:` quand c'est le cas. `amanad run --no-portmap` désactive cette demande (découverte
multicast gênante pour un pare-feu, ou refus que le daemon modifie la box). Beaucoup de box
désactivent UPnP, et un CGNAT d'opérateur l'ignore: la redirection n'est donc qu'un bonus.
Constaté une fois sur une vraie box (une box grand public française): la redirection a été obtenue
en moins d'une seconde et l'adresse publique est entrée dans le billet. Le mécanisme est donc
réel, mais ce n'est qu'un seul réseau; le reste (box qui refuse, CGNAT) n'est pas testé. Les tests
automatiques désactivent la redirection pour ne pas solliciter le routeur de la machine.

**Ce qui est testé et ce qui ne l'est pas.** Les tests (`crates/net/tests/relay.rs`,
`crates/node/tests/relay.rs`) prouvent, avec un vrai relais local: la connexion entre deux nœuds
qui n'ont aucun chemin direct (IPv4 contre IPv6), le transfert de plusieurs Mio par le relais, la
bascule vers le direct, la survie à l'arrêt du relais, et le démarrage avec un relais injoignable.
Ils **ne** prouvent **pas** le perçage face à de vrais NAT: un NAT symétrique ou un CGNAT d'opérateur
(courant en 4G) empêche souvent le perçage, et le trafic reste alors sur le relais, plus lent et
dépendant de lui. À valider sur de vraies box avant de s'y fier.

Limites du relais mesurées (`crates/net/tests/relay_limits.rs`, boucle locale, build release):
16 Mio en 0,67 s par le relais contre 0,51 s en direct (le surcoût du relais est faible; sur
Internet, c'est la bande passante du relais qui borne). Des adresses directes mortes dans le billet
(cas d'un NAT qui n'ouvre rien) retardent la connexion de ~20 ms seulement: elle se fait par le
relais. Si le relais tombe en plein transfert, la connexion relayée est perdue (« connection
lost »); une fois le relais revenu, la reconnexion reprend le chunk là où il s'était arrêté.

## Limites de débit et plages horaires

On borne ce que le daemon envoie et reçoit, en permanence ou selon l'heure (heure locale du nœud,
changements d'heure compris). Les changements s'appliquent **à chaud**, y compris aux transferts
en cours (en moins d'une seconde pour une commande, 15 s au plus pour un changement de plage).

```sh
amana limits show                              # en vigueur, plages, volume transféré
amana limits set --up 500K --down 5M           # par défaut, hors plage (K/M/G = 1024, par seconde)
amana limits set --up unlimited                # retire une limite
amana limits add bureau --days lun-ven --from 08:00 --to 18:00 --up 100K
amana limits add nuit --from 23:00 --to 06:00 --pause   # passe minuit: finit le lendemain
amana limits remove bureau
amana limits clear
```

- **Deux sens, indépendants.** `--up`: ce que le nœud sert aux autres et dépose chez eux.
  `--down`: ce qu'il reçoit. Un sens non précisé dans une plage est illimité.
- **Première plage qui correspond gagne** (l'ordre est celui de `limits show`); hors plage, les
  limites par défaut s'appliquent. Jusqu'à 32 plages, `from`/`to` de 00:00 à 24:00.
- **Pause.** Les données ne circulent plus dans le sens suspendu: le pair reçoit « occupé » et
  réessaie plus tard, sans compter d'échec de connexion. Si les deux sens sont suspendus, la
  synchronisation automatique ne se lance même pas. Annuaires, versions et messages de contrôle
  continuent de passer (ils sont petits), donc les révocations ne sont jamais retardées.
- **Un budget par nœud**, partagé équitablement entre toutes les connexions (pas de limite par
  pair ni par espace). Les lectures demandées par l'utilisateur sont limitées comme le reste.
- Les limites sont enregistrées dans `state/limits.json` (en clair, droits `0600`: elles ne
  contiennent aucun secret) et survivent au redémarrage.

**Ce que le débit mesure.** Les octets de chunks (les données utiles). L'en-tête QUIC/TLS, les
retransmissions après perte et les petits messages de contrôle ne sont pas comptés: le trafic réel
sur le fil dépasse donc la limite de quelques pour cent, davantage sur un lien qui perd beaucoup.
Pour une borne stricte du fil, utilisez aussi la limitation de votre box.

## Auditer les hébergeurs

Un hébergeur qui répond « je l'ai » ne prouve rien: son disque a pu perdre ou abîmer le fichier.
`amana audit` (et le daemon, toutes les 6 h par défaut, `--audit-interval-hours`) tire au hasard
des chunks de vos espaces et **défie** chaque hébergeur de prouver qu'il les détient *maintenant*:

- Le défi porte sur une fenêtre d'au plus 256 Kio du chunk et sur un nonce neuf. La preuve est
  un hash BLAKE3 à clé (le nonce) de l'identifiant, de la position et des octets: impossible à
  précalculer ou à rejouer. Vous avez les chunks en local, donc vous recalculez la bonne réponse.
- L'hébergeur relit le chunk **en entier** et en vérifie le hash. S'il est altéré, il le
  supprime (quota recalculé) et répond « absent »: un disque qui s'abîme se répare.
- **Réparation.** Ce qui manque est renvoyé tout de suite, puis re-défié pour le constater.
  Sans audit, la synchronisation ne s'en apercevrait pas: elle ne renvoie que ce qui change.
- **Rétrogradation.** Un hébergeur pris en défaut à deux audits de suite n'est plus choisi qu'en
  dernier recours: l'espace est alors répliqué chez un autre membre. Une panne réseau pendant
  l'audit n'est pas une faute de l'hébergeur et ne compte pas.
- `amana audit` indique, par espace, combien de copies saines existent sur le nombre voulu.

```sh
amana audit                # tous les chunks jusqu'à --sample (16) par hébergeur et par espace
amana audit --sample 500   # audit approfondi
```

**Ce que ça garantit, et ce que ça ne garantit pas.** Un échantillon aléatoire détecte vite la
perte de nombreux chunks, pas celle d'un seul chunk sur des milliers (compter 16 sur 1000 chunks:
~1,6 % de chances de tomber dessus par audit; l'audit répété l'attrape avec le temps, ou utilisez
`--sample` plus grand). Le défi ne porte que sur une fenêtre du chunk, mais l'hébergeur vérifie
le chunk entier avant de répondre, donc une altération ailleurs dans le chunk est aussi corrigée.
Un hébergeur malveillant qui relaierait les défis vers un complice qui détient les données
passerait l'audit: la preuve établit que *quelqu'un* peut produire les octets, pas que c'est
ce disque. Seuls vos propres espaces sont audités; vous ne vérifiez pas ce que les autres vous
confient.

## Intégrité du stockage, nettoyage et ressources

Un chunk est nommé par son hash: il se vérifie sans rien stocker de plus. Ce qui manquait, c'était
de **relire** les fichiers régulièrement, de signaler les problèmes et de les réparer.

```sh
amana verify              # état: dernière passe, chunks altérés/récupérés/perdus, budget disque
amana verify --now        # lance une passe complète et attend la fin
amana gc --dry-run        # combien de chunks orphelins, sans rien supprimer
amana gc                  # supprime les chunks locaux que plus aucune version ne référence
amana gc --hosted         # demande aussi aux hébergeurs d'oublier vos orphelins
amana limits set --disk 10M     # débit disque des tâches de fond (défaut 20M, `pause` possible)
```

**Vérification en tâche de fond** (une passe complète tous les 7 jours, `--scrub-interval-days`,
0 pour la couper). Elle relit et re-hashe le stockage local **et** ce que vous hébergez pour les
autres:

- chunk local altéré: supprimé puis récupéré chez un hébergeur (le hash fait foi);
- chunk de vos espaces absent du disque: détecté en parcourant vos espaces, récupéré de même;
- chunk hébergé altéré: supprimé; son propriétaire le renvoie à son prochain audit;
- ce que **personne** ne peut rendre est listé par `amana verify` (⚠), à chaque passe, jusqu'à
  ce qu'une copie saine réapparaisse;
- la passe est **reprenable**: le curseur est enregistré (`state/maintenance.json`), un
  redémarrage la reprend au lieu de tout relire.

**Ressources.** Un seul thread travaille. Chaque lecture « paie » sa taille à un budget d'octets
par seconde (20 Mio/s par défaut, réglable à chaud, ou en pause): comme le hash coûte autant que
la lecture, cela borne aussi le CPU. La vérification cède la place pendant 1 s quand le réseau
vient de transférer plus de 256 Kio. Les mesures: au budget de 2 Mio/s, 6 Mo mettent bien plus de
2,5 s à être vérifiés; sans limite, moins de 5 s (test). Le taux de CPU réel n'est pas mesuré
(seul le débit l'est), et le budget ne suit pas les plages horaires (une seule valeur).

**Nettoyage.** Il ne supprime jamais dans le doute:

- il abandonne, sans rien supprimer, si l'un de **vos** espaces ne peut pas être parcouru en
  local (donc: un dossier disparu → `amana verify --now` d'abord);
- un espace que vous lisez à la demande a un cache incomplet par nature: il est parcouru
  « au mieux » et son cache n'est pas touché;
- les écritures sont suspendues pendant le calcul, et un chunk arrivé depuis moins d'une heure
  (`--grace-hours`) est conservé;
- `--hosted` est volontairement à part: l'hébergeur ne peut pas lire vos arbres, c'est vous qui
  lui désignez ce qu'il peut oublier. **Si un autre de vos appareils crée un espace que ce nœud ne
  connaît pas encore, ses chunks hébergés passeraient pour orphelins.** À ne lancer que si tous
  vos espaces sont connus de ce nœud.

### Rétention des versions et plafond du cache

Chaque écriture crée une version. Par défaut **tout est conservé**; la rétention permet d'oublier
les *données* des anciennes versions pour libérer de la place:

```sh
amana retention show                              # politique, et par espace: versions / gardées
amana retention set --versions 20 --days 90       # garder les 20 dernières OU celles de moins de 90 j
amana retention set --cache-max 20G               # plafonner le cache de lecture
amana retention set --versions all                # retirer une limite (`clear` retire tout)
```

- Une version est gardée si elle est **la dernière**, **ou** parmi les N dernières, **ou** plus
  récente que D jours. La dernière version n'est jamais oubliée.
- **L'historique reste entier.** Les versions (dates, auteur, chaîne de signatures) sont minuscules
  et conservées: `amana files history` liste toujours tout. Ce qui disparaît, ce sont les chunks
  qui ne servent qu'à d'anciennes versions, donc **ces anciennes versions ne sont plus lisibles**.
- Les copies chez les hébergeurs suivent: la réplication, l'audit et la vérification ne
  considèrent que les versions gardées. Les hébergeurs oublient le reste avec `amana gc --hosted`.
- L'application est automatique: après chaque passe de vérification, le daemon lance le nettoyage
  (local seulement) si une politique est définie. Un chunk n'est supprimé qu'après le délai de
  grâce (1 h), donc l'espace d'une réécriture n'est libéré qu'une heure plus tard.
- **Plafond du cache.** Ne concerne que les chunks d'espaces **d'autres membres** (jamais vos
  propres données). Au-delà du plafond, les chunks **utilisés le moins récemment** sont évincés (LRU).
  La date d'usage est la date de modification du fichier, rafraîchie quand le chunk est lu ou servi
  à un pair, **à 5 minutes près** (pour ne pas écrire à chaque lecture); un chunk utilisé dans la
  dernière heure n'est pas évincé (délai de grâce). Les chunks évincés se récupèrent chez le
  propriétaire ou un hébergeur, vérifiés par leur hash. **Attention:** si le propriétaire et tous les hébergeurs ont
  perdu un chunk, votre copie évincée était peut-être la dernière.

### Fichiers pack

Un chunk par fichier est coûteux quand les chunks sont petits (dossiers, fins de fichiers, petits
fichiers): un inode et au moins un bloc de disque chacun. Les **packs** regroupent beaucoup de
petits chunks dans un seul fichier.

```sh
amana pack --stats        # chunks isolés / en packs, octets morts, local et hébergé
amana pack                # regroupe maintenant (le daemon le fait seul après chaque vérification)
```

- Seuls les chunks d'au plus **128 Kio** et arrivés **depuis plus d'une heure** sont regroupés,
  par paquets d'environ 32 Mio; un pack n'est écrit que s'il contient au moins 16 chunks ou 1 Mio.
- **Mesuré** (test, 1500 chunks de 1 à 9 Kio, disque ext4/APFS à blocs de 4 Kio): 6000 fichiers
  → 2 fichiers et ~28 % d'espace alloué en moins (41 → 30 Mio pour 29 Mio de données utiles).
  Le gain dépend du système de fichiers; les gros chunks (256 Kio à 4 Mio) ne sont pas concernés.
- **Aucun changement visible**: lecture, vérification, audit, nettoyage, quota et hébergement
  fonctionnent à l'identique sur un chunk isolé ou en pack. Chaque lecture revérifie le hash du
  chunk: un pack abîmé ne peut pas rendre de mauvais octets. La vérification d'intégrité relit
  aussi les packs, et un chunk abîmé dans un pack est supprimé puis récupéré chez un hébergeur.
- **Format.** Un pack (`packs/pk-….pack`) est **immuable**; un index (`.idx`) dit quels chunks y
  sont vivants. Index perdu, illisible ou incohérent: il est reconstruit en relisant le pack.
  Supprimer un chunk ne réécrit pas le pack; l'espace n'est rendu que par le **compactage**
  (un pack dont moins de 60 % est vivant est réécrit, ou supprimé s'il est vide). Un index non
  enregistré avant une coupure peut faire revenir des chunks supprimés: le nettoyage les
  supprimera de nouveau.
- **Limites.** La date de dernière utilisation d'un chunk en pack n'est tenue qu'en mémoire (perdue
  au redémarrage, on retombe sur la date du pack), donc l'éviction LRU du cache est moins précise
  pour les petits chunks. Les écritures et lectures du regroupement passent par le budget disque.

## Service de rendez-vous

Sans lui, deux nœuds ne se joignent qu'avec un **billet** échangé à la main, qui se périme dès
qu'une adresse change. Le service de rendez-vous est un **annuaire de routes**: chaque nœud y
publie « voici mon certificat d'appareil, mon relais et mes adresses », et un autre membre le
retrouve par son **identité** (sa clé publique).

```sh
# Le service (derrière un proxy inverse qui termine le TLS: Caddy, nginx…).
# Recette complète prête à l'emploi (service + Caddy + relais): deploy/README.md
rendezvous --listen 127.0.0.1:8080 --db /var/lib/amana/rendezvous.sqlite --trust-proxy

# Chaque nœud
amanad run --rendezvous https://rendezvous.exemple.org
amana net add --member <clé publique du membre, ou jeton amana-member:…>
```

**Ce qu'il garde:** des routes (certificat d'appareil signé par le membre, URL de relais, adresses
`ip:port`), qui **expirent en 15 minutes** (le nœud republie toutes les 5), et la liste des
membres qui se sont fait connaître (oubliés après 30 jours de silence). **Rien d'autre**: ni
fichier, ni clé de déchiffrement, ni liste de communautés, ni adresse IP des clients (la
limitation de débit est en mémoire).

**Ce qu'il n'est pas:** une racine de confiance. Il ne dit pas *qui est digne de confiance*, il
dit *où joindre* quelqu'un. La connexion (QUIC, clé de l'appareil) authentifie le pair et les
certificats de communauté décident s'il est admis, exactement comme avec un billet: un membre
trouvé dans l'annuaire mais étranger à votre communauté est refusé. Un serveur malveillant ou
piraté peut donc refuser de répondre ou donner de mauvaises adresses; il ne peut pas faire passer
un appareil pour un autre (le client revalide chaque certificat) ni lire quoi que ce soit.

**Authentification.** Chaque requête est signée par la clé du membre (Ed25519), liée à l'opération,
à un horodatage (±2 min) et à un nonce neuf (un rejeu est refusé; les nonces ne sont retenus
qu'après vérification de la signature, donc un inconnu ne peut pas saturer la mémoire). Pas de
compte à créer: l'identité *est* la clé.

**Abus.** Limitation par adresse IP (avant même de lire le corps, donc aussi pour les requêtes mal
formées) et par membre; corps limité à 48 Kio; au plus 8 appareils par membre et 10 000 membres
(`--max-members`); chercher dans l'annuaire exige de s'y être fait connaître (pas d'aspiration
anonyme); `--allow-file` en fait un **serveur privé** réservé à une liste de membres (par exemple
une famille). `--trust-proxy` n'est à activer que si le serveur n'est joignable que par le proxy
(sinon n'importe qui peut usurper une adresse et contourner la limite).

**Relais.** Le service ne remplace pas le relais (`iroh-relay`, voir « Franchir les box ») mais
l'annonce: l'URL du relais de chaque nœud est publiée avec sa route.

**Confidentialité, honnêtement.** Le service voit les adresses IP des nœuds (publiées par eux, et
celles des clients qui l'interrogent, en mémoire seulement), quels membres s'interrogent, et à
quelle fréquence. N'importe quel membre connu peut demander les adresses d'un autre membre dont il
connaît la clé: l'annuaire n'est pas secret pour ses membres. Un serveur privé (`--allow-file`),
voire auto-hébergé par la communauté, réduit cette exposition.

**Pas encore fait** (le service est volontairement minimal): connexion sociale (OIDC) liée à la clé
du membre, coffre de clés chiffré (OPAQUE), liens de partage par URL (il faut d'abord les espaces
de partage et la page de lecture servie par le nœud), passerelle de notifications chiffrées, et la
republication automatique d'un billet périmé: un pair déjà connu dont l'adresse a changé n'est pas
re-cherché tout seul, relancez `amana net add --member`.

## Résilience réseau

Le réseau est conçu pour des liens qui perdent des paquets, sont lents, instables ou se coupent.
Tout cela est **testé** avec un simulateur (`amana-netsim`) qui dégrade le trafic UDP entre de vrais
nœuds: perte, latence, gigue, débit limité, doublons, corruption, coupures totales.

Ce que le code fait:

- **Des délais de stagnation, pas des délais globaux.** Un transfert lent mais vivant n'échoue pas
  (1 Mio à 48 Kio/s, soit 22 s, passe avec une tolérance de 4 s); un transfert immobile échoue
  vite (une connexion coupée est détectée en 4 à 30 s selon les réglages, un serveur qui ne répond
  plus en `--stall-timeout`, 60 s par défaut).
- **Transferts reprenables par morceaux de 512 Kio.** Après une coupure, un téléchargement repart
  de l'octet où il s'était arrêté (même auprès d'un autre pair), et un dépôt chez un hébergeur
  reprend là où celui-ci en est. Les octets douteux (hash faux) sont jetés.
- **Reconnexion et nouvelles tentatives** (4 tours, attente croissante) quand une connexion casse
  en plein transfert; un refus définitif (quota, droits) interrompt tout de suite.
- **Un pair lent n'est pas un pair éteint**, et un pair éteint ne retarde pas les autres: dès
  qu'un pair répond, les retardataires n'ont qu'un court délai de grâce.
- **BBR par défaut** (`--congestion cubic` pour l'autre choix).

Mesures du simulateur (médiane de 3, 1 Mio):

| Lien | CUBIC | BBR (défaut) |
|---|---|---|
| réseau local, ou ADSL sans perte | 0,15 s / 1,3 s | identique |
| perte 2 % / 5 % / 10 % (100 ms d'aller-retour) | 8 / 16 / 23 s | **1,2 / 1,4 / 2,0 s** |
| mobile (10 % de perte, 1 Mio/s, gigue) | 37 s | 27 s |
| 500 ms d'aller-retour, forte gigue, sans perte | 13 s | 17 à 20 s |

Au niveau du nœud (BBR, délais courts): une coupure de 8 s en pleine lecture de 6 Mio est absorbée
(26 s de bout en bout pour 12 s de transfert utile), une coupure d'une seconde toutes les quatre
secondes n'empêche pas de lire 4 Mio (9 s), un aller-retour de 2,4 s (type satellite) n'est pas pris
pour une panne, et un hébergeur éteint est signalé en 4 s sans gêner les autres.

Limites de cette résilience:

- **Le plancher existe.** Avec 10 % de perte *et* de la gigue *et* un plafond de débit, on tombe
  vers 30 Kio/s (30 s par Mio), quel que soit l'algorithme: la lecture aboutit, lentement.
- BBR est un peu moins bon que CUBIC avec une forte gigue **sans** perte, et **son équité envers
  les autres flux de la connexion (une visioconférence pendant une sauvegarde) n'a pas été mesurée.**
  Si la sauvegarde gêne la maison, passez à `--congestion cubic`.
- Pas encore de limitation de débit par l'utilisateur ni de plages horaires.
- Une coupure plus longue que les 4 tours de reprise (de l'ordre de 1 à 2 minutes avec les délais
  par défaut) fait échouer l'opération en cours; elle reprend à la synchronisation suivante, sans
  rien retransférer de ce qui est déjà passé.

Pour rejouer les mesures: `cargo test -p amana-net --test resilience -- --nocapture`, et la
comparaison complète CUBIC/BBR (13 min): `cargo test -p amana-net --test resilience
compare_congestion -- --ignored --nocapture`.

## Organisation

| Crate | Rôle |
|---|---|
| `amana-shared-kernel` | `Timestamp`, `Clock`, sérialisation canonique (postcard) |
| `amana-crypto` | BLAKE3, XChaCha20-Poly1305, Ed25519, HPKE (RFC 9180), HKDF |
| `amana-identity` | Graine de 24 mots, clés de membre dérivées, certificats d'appareil |
| `amana-community` | Fondation, invitation à usage unique, admission, révocation, vérification des pairs |
| `amana-storage` | Port `ChunkStore` (stockage adressé par hash) et adaptateur mémoire (tests). **Aucune entrée-sortie** |
| `amana-store-fs` | Adaptateur disque du port: un fichier par chunk, **packs** pour les petits chunks, aides d'écriture privée/atomique |
| `amana-library` | Espaces, partage (`Grant`), manifest en arbre Merkle chiffré, versions |
| `amana-netsim` | Simulateur de mauvais réseau (proxy UDP: perte, latence, gigue, débit, coupures), pour les tests de résilience |
| `amana-net` | Transport (iroh, QUIC), poignée de main par certificats, droits d'accès, protocole d'échange de chunks, versions, annuaire et hébergement |
| `amana-node` | Couche application: coffre à phrase secrète (Argon2id), état chiffré au repos, heads sur disque, façade `Node`, réseau (lecture à la demande, réplication, synchronisation), audit, vérification et nettoyage, limites, rétention, protocole de contrôle |
| `amana-rendezvous-proto` | Protocole du service de rendez-vous: requêtes signées (clé du membre), routes, vérifications. Sans entrée-sortie |
| `amana-rendezvous` | Service de rendez-vous: politique (authentification, rejeu, quotas, admission), stockage SQLite, HTTP (axum) |
| `amana-rendezvous-client` | Client synchrone du service; revalide tout ce que le serveur renvoie |
| `amana` (apps) | Binaires `amana` (CLI: arguments → requêtes de contrôle, sans logique métier) et `amanad` (daemon); `render` met les réponses en forme |

```text
amana / amanad ──► node ──► net ─────────┐         (domaine: library, community, identity,
                     │ │         │          ▼          crypto, storage — aucune entrée-sortie)
                     │ │         └──► library ──► storage ◄── store-fs (adaptateur disque)
                     │ │                  │            ▲
                     │ └──────────────────┼────────────┘   seul `node` câble les adaptateurs
                     │                    └──► identity ──► crypto
                     └──► community ──────┘
```

**Règle de dépendance** (vérifiée par `cargo metadata`, voir plus bas): les crates du domaine ne
dépendent d'aucun adaptateur. `library` ne connaît que le port `ChunkStore` (crate `storage`, sans
entrée-sortie) et jamais `store-fs`; l'adaptateur disque n'est dépendance de `library` qu'en test.
Les ports sont déclarés côté domaine (`ChunkStore`, `HeadStore`, `Clock`, `Backend`) et
implémentés par les adaptateurs; le nœud les assemble.

## Sur le disque

```text
<données>/                 0700
├─ identity.vault          graine chiffrée par la phrase secrète (Argon2id, 64 Mio, 3 passes)
├─ state/state.bin         espaces, communautés, clé de l'appareil, pairs: chiffrés
├─ chunks/ab/cd/<hash>     chunks chiffrés, un fichier chacun (les vôtres et le cache des pairs)
├─ heads/<espace>/<n>.head versions signées et chaînées, publication exclusive
├─ hosted/<membre>/        chunks et versions hébergés pour ce membre, avec son quota
├─ run/amanad.sock         socket de contrôle, dans un dossier 0700
└─ lock                    un seul processus à la fois
```

Tout est écrit de façon atomique (fichier temporaire, `fsync`, renommage) et en `0600`.
Aucun nom de fichier, d'espace ou de communauté n'apparaît en clair sur le disque.

## Tests

```sh
cargo test --workspace                       # ~5 min (les tests de résilience simulent des pannes)
cargo test --release -p amana-node --test perf -- --ignored --nocapture   # mesures de performance
```

Plusieurs centaines de scénarios servent de documentation: `crates/library/tests/e2e.rs`
(fichiers, versions, partage, rotation de clé, corruption), `crates/node/tests/persistence.rs`
(redémarrage, verrou, chiffrement au repos, récupération), `crates/node/tests/control.rs` (chaque
requête du protocole de contrôle, en processus, et sa forme JSON figée),
`crates/store-fs/tests/packs.rs` (packs: pannes, concurrence) et `apps/amana/tests/cli.rs` (les
vrais binaires `amana` et `amanad`). Les aides communes des tests du nœud sont dans
`crates/node/tests/support/`.

**Espace disque:** les compilations de test sont volumineuses (plusieurs dizaines de Go avec la
couverture); `CARGO_INCREMENTAL=0` évite l'accumulation des caches incrémentaux, `cargo clean` les
vide.

**Couverture** (lignes, mesurée avec `cargo llvm-cov --workspace`): voir « Revue de qualité » ci-dessous.

## Décisions de conception

- **Tout est un chunk.** Données et dossiers sont des objets chiffrés identifiés par le hash de
  leur contenu chiffré. Seul le `Head` (pointeur signé et chaîné) est mutable.
- **Une clé aléatoire par chunk**, rangée dans le dossier qui le référence. Pas de chiffrement
  convergent.
- **Un `Space` est l'unité de partage.** Ses clés (une par époque) sont dérivées de l'identité du
  propriétaire: les 24 mots suffisent à les retrouver (`Space::recover`).
- **La communauté ne donne aucun accès aux données**, seulement le droit d'héberger et
  d'échanger. L'accès passe par les clés (`Grant`).
- **Le fondateur est la racine de confiance** de la communauté. Les révocations sont monotones.
- **Les fichiers ne passent pas par le socket**: la CLI donne un chemin, le daemon lit ou écrit
  lui-même. Cela suppose que client et daemon partagent le système de fichiers (SSH sur le NAS).

## Limites connues

- **Perçage de NAT non validé sur de vraies box.** Sans `--relay`, on se joint par adresse directe
  (réseau local, ou redirection de port UDP 7653 avec `--advertise`). Avec un relais, le perçage
  est tenté, mais seul le mécanisme est testé localement. Le relais n'a pas de bascule de secours:
  un seul `--relay`, et le service de rendez-vous (comptes, annuaire) n'est pas encore écrit.
- Les invitations, les partages et les billets s'échangent toujours à la main (jetons). Seuls les
  chunks, les versions et l'annuaire circulent automatiquement.
- Pas de protection contre un membre qui sature un hébergeur de requêtes (le quota borne l'espace,
  pas le trafic), ni de limite par pair: le budget de débit est partagé par tout le nœud.
- Un hébergeur voit des métadonnées: tailles, nombre et dates de dépôt des chunks, identité du
  déposant. Il ne voit ni contenu, ni noms, ni arborescence.
- Un hébergeur malveillant ne peut pas falsifier vos données, mais il peut les supprimer ou
  servir une ancienne version valide: la réplication sur plusieurs hébergeurs le compense, et un
  lecteur ne recule jamais sur une version qu'il a déjà vue.
- Le plafond du cache évince le moins récemment utilisé (à 5 minutes près) mais ne vérifie pas qu'une autre copie existe.
- La confirmation interactive de l'empreinte (`community admit` sans `--fingerprint`, au
  terminal) n'est pas couverte par les tests, qui n'ont pas de terminal. Le mode avec
  `--fingerprint` l'est.
- Les partages ne désignent un destinataire que par sa clé: rien ne lie encore un membre de la
  communauté à sa clé de partage. Comparez les empreintes.
- Le format de l'état local évolue: l'ancien format est relu et migré automatiquement.
- Un seul écrivain par espace (le propriétaire).
- Retirer un lecteur protège ce qui est publié ensuite (`revoke_reader` puis `reseal_tree`).
  Ce qu'il a déjà lu lui reste acquis.
- Un administrateur compromis peut antidater des certificats. Le fondateur doit alors retirer
  les membres concernés un par un. Le fondateur ne peut pas être remplacé.
- Pas encore de nettoyage des chunks orphelins ni de fichiers pack. Un fichier est lu en mémoire
  chunk par chunk, mais l'envoi ne reprend pas après une interruption.
- Unix uniquement pour l'instant (socket Unix, droits `0600`).
- Pas de gestion de signaux dans le daemon: `amana stop` l'arrête proprement, un `kill` laisse un
  socket périmé, nettoyé au démarrage suivant.
- Le daemon garde la clé en mémoire tant qu'il tourne.
- Aucune relecture externe de la cryptographie. À faire avant tout usage réel.

## Suite prévue

1. Service de rendez-vous: comptes, liens de partage, coffre de clés (le relais existe déjà).
2. Audit des hébergeurs plus poussé (preuves sur tout un chunk par fenêtres, audit d'un hébergeur qui relaierait les défis).
3. Fichiers pack (regrouper les petits chunks).
4. Lier la clé de partage d'un membre à son certificat de communauté.
5. Interface web Vue, applications mobiles.

## Revue de qualité

Relecture faite avant d'ajouter le service de rendez-vous, l'interface web et les applications
mobiles. Quatre volets, avec ce qui a été trouvé et corrigé, et ce qui reste.

**1. Conformité à l'architecture.** Écarts trouvés et corrigés:

- `library` (domaine) dépendait de `storage`, qui contenait aussi l'adaptateur disque: le domaine
  héritait donc d'entrées-sorties. Le crate est coupé en `storage` (port + adaptateur mémoire) et
  `store-fs` (disque); seul `node` dépend de l'adaptateur.
- La CLI contenait de la logique métier (lire la politique, la modifier, la renvoyer: non atomique,
  deux modifications simultanées pouvaient s'écraser). Chaque modification est maintenant un cas
  d'usage du nœud, **sous verrou** (testé avec 12 ajouts concurrents); la CLI ne fait que traduire
  ses arguments en requêtes, et le rendu lisible est dans `amana_app::render`, testable.
- `netnode.rs` (1500 lignes) est découpé en modules (`peers`, `fetch`, `sync`, `backend`).
- Écarts **laissés tels quels**: `SystemClock` vit dans le noyau partagé (un appel à l'horloge
  système dans un crate de domaine, assumé: c'est l'adaptateur de `Clock`); le transport (iroh) est
  dans `amana-net` avec le protocole, pas dans un crate d'adaptateur séparé; les métadonnées sont en
  fichiers (JSON/postcard) et non en SQLite comme dans le plan initial.

**2. Mise en commun.** Aides d'écriture privée/atomique dupliquées dans trois crates → un module
(`amana_store_fs::private`); lecture/écriture des réglages JSON dupliquée → `config_file`; aides de
test (membres, données aléatoires, parcours de chunks, admission) copiées dans six fichiers →
`crates/node/tests/support/` et `crates/net/tests/common/`. Une recherche de blocs de 8 lignes
identiques ne trouve plus que des doublons mineurs dans les tests.

**3. Performance** (mesures, `--release`, voir `crates/node/tests/perf.rs`):

- **Défaut corrigé: la vérification relisait le répertoire à chaque pas** (coût quadratique):
  4000 chunks passaient de 3,4 s à 0,9 s. La liste des chunks est lue une fois par passe.
- **Défaut corrigé: lister ce qu'on héberge parcourait tout le stockage à chaque page.** Les pages
  suivent maintenant l'ordre des répertoires (par préfixe de hash) et lisent seulement ce qu'il faut.
- **Défaut corrigé: la réplication recalculait les chunks atteignables pour chaque hébergeur**;
  c'est fait une fois par espace.
- Lecture de 2000 petits chunks: 0,9 s isolés, 0,04 s en pack (24× plus rapide).
- Débit fichier: écriture ~80 Mio/s et lecture ~210 Mio/s sur disque, 176 et 219 Mio/s en mémoire.
  Le goulot est **XChaCha20-Poly1305 sur un seul cœur** (376 Mio/s, contre 1480 pour BLAKE3 et 2400
  pour le découpage). Paralléliser le chiffrement par chunk multiplierait le débit sur un NAS à
  plusieurs cœurs; ce n'est pas fait, car le réseau et les disques de NAS sont en dessous de ce
  plafond. À reprendre si un cœur ARM lent devient le facteur limitant.

**4. Couverture des tests** (`cargo llvm-cov --workspace`, hors fichiers de test): **94,6 % des
lignes** (91,6 % des fonctions, 93,4 % des régions), 388 tests. Par crate: community 97 %, netsim
98 %, library 97 %, crypto 97 %, store-fs 96 %, identity 96 %, node 95 %, storage 94 %, net 91 %,
apps 88 %. Ajouts de cette revue: tout le protocole de contrôle en processus et sa forme JSON, les
codes d'erreur, les arrêts et reprises du thread d'entretien, le rendu de toutes les réponses.
Ce qui n'est **pas** couvert: l'audit d'un hébergeur qui répond une mauvaise preuve (il faudrait un
faux hébergeur menteur), une partie des chemins d'erreur réseau de `link.rs`/`fetch.rs`, les saisies
interactives (phrase secrète au terminal), et le démarrage réel de `amanad`/`amana` par les tests de
la CLI (les processus lancés comptent pour la CLI mais pas toujours pour la couverture mesurée).
Pour mesurer: `cargo install cargo-llvm-cov`, puis `cargo llvm-cov --workspace`; avec un `rustc`
Homebrew, pointer `LLVM_COV` et `LLVM_PROFDATA` vers la même version de LLVM que `rustc -vV`.

## Licence

[GNU AGPL-3.0 ou ultérieure](LICENSE). Si vous faites tourner une version modifiée comme service
accessible par le réseau, vous devez en proposer le code source à ses utilisateurs.

## Publier une version

1. Mettre à jour `version` dans `Cargo.toml` (workspace et crates) et `CHANGELOG.md`.
2. `git tag vX.Y.Z && git push origin vX.Y.Z`.
3. Le workflow `Release` vérifie que l'étiquette égale la version du code, compile `amana` et
   `amanad` (Linux x86_64 et arm64, macOS arm64), et publie une release avec les archives et
   `SHA256SUMS`. Les notes sont celles de `CHANGELOG.md`.

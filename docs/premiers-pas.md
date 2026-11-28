# Premiers pas avec Amana

Ce guide vous mène de zéro à **deux nœuds qui se partagent un dossier chiffré et se sauvegardent
l'un l'autre**, en une vingtaine de minutes. Toutes les commandes ont été exécutées telles
quelles pour écrire ce guide.

> **Amana n'a pas été audité.** N'y mettez pas de données que vous ne pourriez pas perdre ou voir
> divulguées. Voir [SECURITY.md](../SECURITY.md).

## L'idée en un paragraphe

Chaque membre d'une communauté (famille, amis) fait tourner un **nœud** (`amanad`, sur un NAS, un
mini-PC, un ordinateur). Vos fichiers y sont découpés et **chiffrés avant de quitter votre
machine**. Votre nœud en confie des copies chiffrées à d'autres membres, qui les gardent **sans
pouvoir les lire**. Ceux à qui vous donnez une clé lisent vos dossiers directement chez vous, ou
chez ceux qui les hébergent si vous êtes éteint. Vous pilotez le nœud avec la commande `amana`.

Quelques mots à connaître:

| Mot | Sens |
|---|---|
| **Nœud** | un programme `amanad` qui garde vos données et parle aux autres |
| **Espace** | un dossier chiffré; l'unité de partage (vous le partagez à des personnes précises) |
| **Communauté** | le cercle de confiance: seuls ses membres peuvent héberger vos copies |
| **Hébergeur** | un membre qui garde des copies chiffrées de vos espaces |
| **Billet / jeton** | un texte `amana-…:…` à copier-coller (invitation, partage, adresse d'un nœud) |

## 1. Installer

Amana fonctionne sous **Linux et macOS** (pas Windows).

**Binaires prêts à l'emploi** (Linux x86_64 et arm64, macOS arm64): téléchargez l'archive de la
[dernière release](https://github.com/lmolinier/amana/releases), vérifiez-la, décompressez:

```sh
shasum -a 256 amana-v0.1.0-<votre-plateforme>.tar.gz   # comparez avec la ligne de SHA256SUMS
tar xzf amana-v0.1.0-<votre-plateforme>.tar.gz
sudo cp amana-v0.1.0-*/amana amana-v0.1.0-*/amanad /usr/local/bin/
```

**Ou depuis les sources** (Rust 1.91 ou plus récent):

```sh
git clone https://github.com/lmolinier/amana && cd amana
cargo install --path apps/amana --locked      # installe `amana` et `amanad`
```

Vérification: `amana --version`.

## 2. Créer votre premier nœud

```sh
amana init
```

La commande vous demande une **phrase secrète** (deux fois). Elle chiffre votre identité sur le
disque; choisissez-la longue et unique. Puis elle affiche **24 mots**:

```text
Nœud créé dans /home/vous/.amana
Identité: 21d0 0ac8 8f4c f9ce 93ac 5f36 a03e 3e7b

PHRASE DE RÉCUPÉRATION (24 mots). Notez-la sur papier et gardez-la hors ligne.
Elle ne sera plus jamais affichée. Qui la détient peut prendre votre identité.

  coin erosion genre attitude alone agent pilot weather rough vault fuel monster upon talk teach ...
```

**Ces 24 mots sont la seule façon de retrouver votre identité** si vous perdez la machine ou
oubliez la phrase secrète. Écrivez-les sur papier, gardez-les hors ligne, ne les photographiez pas.
(`amana recover` recrée un nœud depuis eux.)

Démarrez ensuite le daemon, dans un terminal qui reste ouvert (ou dans `tmux`/`screen`, voir
« Le lancer en permanence » plus bas):

```sh
amanad run
```

Il demande votre phrase secrète, déverrouille le nœud et écoute (par défaut sur le port UDP 7653):

```text
amanad: nœud 362f1dfd déverrouillé, à l'écoute sur /home/vous/.amana/run/amanad.sock
amanad: réseau actif, appareil 87a6d5d8, adresses: 192.168.1.20:7653
```

Dans un **autre terminal**:

```sh
amana status
```

```text
Membre:        362f1dfdf9bbe7d068ecf56134413e866a96c13f55c444cf3a93ede6112019dd
Empreinte:     21d0 0ac8 8f4c f9ce 93ac 5f36 a03e 3e7b
Espaces:       0
Communautés:   0
```

Votre **empreinte** (8 groupes de 4 caractères) est ce que vous annoncerez à vos proches, **par
un autre canal** (voix, message), pour qu'ils s'assurent qu'ils parlent bien à vous.

## 3. Vos premiers fichiers

```sh
amana space create docs                       # un espace s'appelle ici « docs »
echo bonjour > hello.txt
amana files add docs hello.txt
amana files ls docs
amana files get docs hello.txt copie.txt      # le relit (déchiffré, vérifié)
amana files history docs                      # chaque écriture est une version signée
```

```text
Espace « docs » créé (100210bc).
8 o, 1 bloc(s), empreinte a65461bde35b08d5
       8 o  2026-11-28 19:04:38Z  hello.txt
#0    2026-11-28 19:04:38Z  2c6b982d03fe  par 362f1dfd
```

Tout est chiffré sur le disque (dans `~/.amana`). Les noms de fichiers aussi.

## 4. Se mettre à deux: la communauté

Pour héberger les copies de quelqu'un, il faut être **membre de la même communauté**. Prenons
deux personnes, **Alice** (qui a fondé la communauté) et **Bob**. Chacun a fait les étapes 1 et 2.

> **Pour essayer seul sur une seule machine**, donnez à chaque nœud son répertoire et son port:
> `amana init --data-dir /tmp/alice`, `amanad run --data-dir /tmp/alice --listen 127.0.0.1:7701`,
> et ajoutez `--data-dir /tmp/alice` à chaque commande `amana` d'Alice (idem pour Bob avec
> `/tmp/bob` et le port 7702).

**Alice** fonde la communauté et invite Bob:

```sh
amana community create Famille
amana community invite Famille
```

La seconde commande affiche un jeton `amana-invite:…`: **à transmettre à Bob par un canal sûr**
(il ne sert qu'une fois).

**Bob** répond à l'invitation:

```sh
amana community join amana-invite:…
```

```text
Invitation enregistrée pour « Famille ». Envoyez la demande ci-dessous à l'administrateur
et annoncez-lui, par un autre canal, votre empreinte:

  c72f 4e87 5852 608d 09cd 58e8 3048 b75d
```

Bob envoie à Alice le jeton `amana-join:…` affiché, et **lui dicte son empreinte** (au téléphone,
par exemple). **Alice** l'admet:

```sh
amana community admit Famille amana-join:…
```

La commande affiche l'empreinte contenue dans la demande et **demande à Alice de confirmer
qu'elle est identique à celle que Bob vient de lui annoncer par un autre canal**. C'est ce qui
empêche un intrus qui aurait intercepté l'invitation de se faire passer pour Bob. (Pour un
script: `--fingerprint "c72f 4e87 …"`.)

Alice renvoie à Bob le jeton `amana-welcome:…`, que **Bob** accepte:

```sh
amana community accept amana-welcome:…
amana community members Famille
```

```text
362f1dfdf9bbe7d0  admin
95688448f2a0911b  member  (vous)
```

## 5. Partager un espace

Seule la **clé** donne accès à la lecture: être dans la communauté ne suffit pas. Alice partage
`docs` avec Bob, en lecture seule.

**Bob** donne son identité à Alice:

```sh
amana whoami          # affiche un jeton amana-member:…
```

**Alice** crée le partage. La commande affiche l'empreinte du destinataire: elle doit être celle
que Bob annonce.

```sh
amana space share docs amana-member:…
```

Elle transmet à Bob le jeton `amana-grant:…`, que **Bob** accepte:

```sh
amana space accept amana-grant:… --name docs-alice
```

## 6. Se connecter et lire

Les deux nœuds doivent maintenant se **joindre**. Chacun donne à l'autre son **billet**:

```sh
amana net info                    # affiche le billet amana-peer:… de ce nœud
amana net add amana-peer:…        # ajoute le nœud de l'autre
```

Faites-le **dans les deux sens**. Bob lit alors le dossier d'Alice comme s'il était local:

```sh
amana files ls docs-alice
amana files get docs-alice hello.txt recu.txt
```

Pas besoin de « synchroniser »: les chunks manquants sont récupérés à la demande, vérifiés par leur
empreinte, et resservis aux autres.

### La sauvegarde croisée

Dès qu'Alice a ajouté Bob, **son nœud copie ses espaces chez Bob** (chiffrés: Bob ne peut pas les
lire):

```sh
amana net sync       # lance la synchronisation maintenant (sinon: toutes les 60 s)
amana audit          # vérifie que Bob garde vraiment les données
```

```text
Hébergeur 95688448  espace 100210bc: 2 défi(s), 2 ok, 0 absent(s), 0 faux, 0 non vérifiable(s) — sain
Espace 100210bc: 1 copie(s) saine(s) sur 2 voulue(s)  ⚠ sous-répliqué
```

Le « sous-répliqué » est normal à deux: Amana vise **2 copies chez 2 hébergeurs différents**
(`--replication`). Ajoutez un troisième membre pour l'atteindre. Si Alice éteint son nœud, Bob
continue de lire grâce à la copie qu'il héberge.

## 7. Se joindre à travers Internet

Sur un même réseau local, les billets suffisent. Entre deux maisons, vos box bloquent les
connexions entrantes. Il y a trois façons de s'en sortir, de la plus simple à la plus complète:

1. **UPnP/NAT-PMP** (automatique, si votre box l'accepte): `amana net info` affiche `Publique:` avec
   une adresse quand ça a marché.
2. **Une redirection de port** sur l'une des box (UDP 7653 vers le NAS), puis
   `amanad run --advertise votre-ip-publique:7653` pour que votre billet contienne la bonne
   adresse.
3. **Un relais et un service de rendez-vous** hébergés sur un petit serveur public: les nœuds se
   trouvent par identité (`amana net add --member …`, plus de billet à échanger) et le relais sert
   de repli chiffré. La recette est dans [deploy/README.md](../deploy/README.md).

Détails et limites (NAT symétrique, CGNAT): section « Se connecter et partager par le réseau » du
[README](../README.md).

## 8. Le lancer en permanence

`amanad run` demande la phrase secrète au démarrage, donc il ne peut pas se lancer seul au
redémarrage de la machine sans la lui donner. Deux choix:

- **Plus sûr:** le démarrer vous-même après chaque redémarrage (`tmux new -d 'amanad run'`, puis
  `tmux attach` pour saisir la phrase).
- **Plus pratique:** `amanad run --passphrase-file /chemin/phrase` avec un fichier lisible par
  vous seul (`chmod 600`). Quiconque lit ce fichier et votre disque peut alors déverrouiller le
  nœud: c'est un compromis à assumer, pas une protection.

## 9. Au quotidien

| Je veux… | Commande |
|---|---|
| voir l'état du réseau et de mes pairs | `amana net info` |
| limiter le débit, ou le couper la journée | `amana limits set --up 500K` · `amana limits add bureau --days lun-ven --from 08:00 --to 18:00 --pause` |
| vérifier l'intégrité de tout le stockage | `amana verify --now` |
| libérer de la place (garder les 20 dernières versions) | `amana retention set --versions 20` puis `amana gc` |
| retirer quelqu'un d'un espace | `amana space revoke docs <début de son identifiant>` |
| retirer quelqu'un de la communauté | `amana community remove Famille <début de son identifiant>` |
| arrêter proprement | `amana stop` |
| tout en JSON pour un script | ajouter `--json` à n'importe quelle commande |

Le daemon vérifie lui-même l'intégrité tous les 7 jours et audite vos hébergeurs toutes les 6
heures. Ces tâches de fond ont leur propre budget de disque (`amana limits set --disk`).

**Retirer un lecteur ne lui retire pas ce qu'il a déjà lu.** `space revoke` change la clé de
l'espace pour tout ce qui sera écrit ensuite, et vous donne les nouveaux partages à remettre aux
lecteurs restants. C'est une limite de tout système sans serveur de confiance.

## Quand ça ne marche pas

| Symptôme | Cause probable |
|---|---|
| `le daemon ne répond pas` (code de sortie 3) | `amanad run` n'est pas lancé, ou pas avec le même `--data-dir` / `--socket` |
| `phrase secrète incorrecte, ou coffre corrompu` | mauvaise phrase; sans elle, `amana recover` avec les 24 mots recrée un nœud |
| `adresse déjà utilisée` au démarrage | un autre nœud écoute déjà ce port: choisissez-en un avec `--listen`, ou `--no-network` |
| `net add` échoue | l'autre nœud n'est pas démarré, pas joignable (box), ou **pas membre de votre communauté** |
| un membre est « hors ligne » | son nœud est éteint ou injoignable: ses fichiers restent lisibles s'il a des hébergeurs |
| `Publique: aucune` | votre box n'a pas accepté la redirection automatique: voir l'étape 7 |

Pour comprendre ce qui se passe: `amana net info`, `amana verify`, `amana audit`, et les messages
de `amanad` dans son terminal.

## Pour aller plus loin

- [README](../README.md): toutes les commandes, le réseau, la résilience aux pannes, les limites
  connues, le format sur disque.
- [deploy/README.md](../deploy/README.md): héberger le service de rendez-vous et le relais.
- [SECURITY.md](../SECURITY.md): signaler une vulnérabilité, ce qui n'est pas garanti.
- Le dépôt: <https://github.com/lmolinier/amana> (licence AGPL-3.0).

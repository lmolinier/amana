# Getting started with Amana

This guide takes you from zero to **two nodes that share an encrypted folder and back each other
up**, in about twenty minutes. Every command was run as shown to write this guide (two nodes on one
machine; identifiers, dates and tokens will differ on yours).

> **Amana has not been audited.** Do not put data in it that you cannot afford to lose or to see
> disclosed. See [SECURITY.md](../SECURITY.md).

## The idea in one paragraph

Each member of a community (family, friends) runs a **node** (`amanad`, on a NAS, a mini-PC, a
computer). Your files are split and **encrypted before they leave your machine**. Your node entrusts
encrypted copies to other members, who keep them **without being able to read them**. People you
give a key to read your folders directly from you, or from the members that host them if you are
offline. You drive the node with the `amana` command.

A few words to know:

| Word | Meaning |
|---|---|
| **Node** | an `amanad` program that holds your data and talks to the others |
| **Space** | an encrypted folder; the unit of sharing (you share it with specific people) |
| **Community** | the circle of trust: only its members can host your copies |
| **Host** | a member who keeps encrypted copies of your spaces |
| **Ticket / token** | an `amana-...:...` text to copy and paste (invitation, share, node address) |

## 1. Install

Amana runs on **Linux and macOS** (not Windows).

**Homebrew** (macOS arm64, Linux x86_64 and arm64):

```sh
brew tap lmolinier/amana https://github.com/lmolinier/amana
brew install amana             # installs `amana` and `amanad`
brew upgrade amana             # to update, later
```

**Linux script** (also works on macOS; verifies the checksum before installing anything):

```sh
curl -fsSL https://raw.githubusercontent.com/lmolinier/amana/main/install.sh | sh
```

It installs into `~/.local/bin` (or `/usr/local/bin` as root; `--prefix DIR` to choose). **Run the
same command again to update**: it does nothing when you are already on the latest release.
`--force` reinstalls even when the version is current (to repair a damaged install),
`--check` only says whether an update exists, `--version vX.Y.Z` picks a release, and
`--uninstall` removes the binaries, the completions and the lines it added to your shell files.

The script also **sets up shell completion**: it writes the bash, zsh and fish files and, for a
user install, adds a block delimited by `# >>> amana completions >>>` markers to `~/.zshrc` and
`~/.bashrc` (fish needs nothing) so that they are loaded. Open a new shell to use them;
`--no-completions` skips all of this. After an update, restart `amanad` so that it runs the new
version.

**By hand**: download the archive from the
[latest release](https://github.com/lmolinier/amana/releases), verify it, unpack it:

```sh
shasum -a 256 amana-v0.1.0-<your-platform>.tar.gz   # compare with the line in SHA256SUMS
tar xzf amana-v0.1.0-<your-platform>.tar.gz
sudo cp amana-v0.1.0-*/amana amana-v0.1.0-*/amanad /usr/local/bin/
```

**Or from source** (Rust 1.91 or newer):

```sh
git clone https://github.com/lmolinier/amana && cd amana
cargo install --path apps/amana --locked      # installs `amana` and `amanad`
```

Check: `amana --version`.

**Is there a newer release?** `amana update` says so and prints the command that updates *your*
copy (`brew upgrade amana`, the install script, or `cargo install`). It makes a single request to
GitHub, only when you run it; nothing is ever checked in the background.

**Shell completion.** Homebrew and `install.sh` set it up. By hand:

```sh
amana completions zsh > ~/.local/share/zsh/site-functions/_amana     # or bash, fish
amanad completions zsh > ~/.local/share/zsh/site-functions/_amanad
```

```text
amana 0.1.0
```

## 2. Create your first node

```sh
amana init
```

The command asks for a **passphrase** (twice). It encrypts your identity on disk; choose a long,
unique one. Then it prints **24 words**:

```text
Node created in /home/you/.amana
Identity: 09cb 7a22 8fa3 b950 7f77 49bc 7869 6165

RECOVERY PHRASE (24 words). Write it down on paper and keep it offline.
It will never be shown again. Whoever holds it can take over your identity.

  initial typical future project frame forget crowd path spoil crunch will radar rail woman ...

Then start the daemon with: amanad run
```

**These 24 words are the only way to get your identity back** if you lose the machine or forget the
passphrase. Write them on paper, keep them offline, do not photograph them. (`amana recover`
recreates a node from them.)

Then start the daemon, in a terminal that stays open (or in `tmux`/`screen`, see "Running it
permanently" below):

```sh
amanad run
```

It asks for your passphrase, unlocks the node and listens (on UDP port 7653 by default):

```text
amanad: node c01a2ec3 unlocked, listening on /home/you/.amana/run/amanad.sock
amanad: network active, device 29972780, addresses: 192.168.1.20:7653
amanad: to be reached, give out the ticket from `amana net info`
```

In **another terminal**:

```sh
amana status
```

```text
Member:        c01a2ec33b8a3afe5f89ae08a59b0acf24f4fa51e75c348c1353926023398ea1
Fingerprint:   09cb 7a22 8fa3 b950 7f77 49bc 7869 6165
Spaces:        0
Communities:   0
```

Your **fingerprint** (8 groups of 4 characters) is what you tell your friends and family **through
another channel** (voice, message), so they can make sure they are talking to you.

## 3. Your first files

```sh
amana space create docs                       # a space is called "docs" here
echo hello > hello.txt
amana files add docs hello.txt
amana files ls docs
amana files get docs hello.txt copy.txt       # reads it back (decrypted, verified)
amana files history docs                      # each write is a signed version
```

```text
Space "docs" created (fd12a60b).
6 B, 1 chunk(s), fingerprint 8e4c7c1b99dbfd50
       6 B  2026-11-28 19:38:55Z  hello.txt
#0    2026-11-28 19:38:55Z  e96ef31beb6c  by 1a345c9a
```

Everything is encrypted on disk (in `~/.amana`). File names too.

## 4. Pairing up: the community

To host someone's copies, you must be **a member of the same community**. Take two people,
**Alice** (who founded the community) and **Bob**. Each has done steps 1 and 2.

> **To try it alone on a single machine**, give each node its own directory and port:
> `amana init --data-dir /tmp/alice`, `amanad run --data-dir /tmp/alice --listen 127.0.0.1:7701`,
> and add `--data-dir /tmp/alice` to each of Alice's `amana` commands (same for Bob with
> `/tmp/bob` and port 7702).

**Alice** founds the community and invites Bob:

```sh
amana community create Family
amana community invite Family
```

```text
Community "Family" created (b9d1eea5).
```

The second command prints an `amana-invite:...` token: **hand it to Bob through a safe channel**
(it works only once).

**Bob** answers the invitation:

```sh
amana community join amana-invite:...
```

```text
Invitation recorded for "Family". Send the request below to the administrator
and tell them your fingerprint through another channel:

  f79f 3634 de2e 8096 446e 7207 2858 16b8
```

Bob sends Alice the `amana-join:...` token that was printed, and **dictates his fingerprint to her**
(by phone, for example). **Alice** admits him:

```sh
amana community admit Family amana-join:...
```

At a terminal, the command shows the fingerprint contained in the request and **asks Alice to
confirm that it is identical to the one Bob has just told her through another channel**
(`y` or `yes` to confirm):

```text
The applicant must tell you, through another channel (voice, message),
exactly this fingerprint:

  f79f 3634 de2e 8096 446e 7207 2858 16b8

Admit this member into "Family"? [y/N]
```

This is what prevents an intruder who intercepted the invitation from impersonating Bob. (For a
script, or without a terminal: `--fingerprint "f79f 3634 ..."`; without a terminal and without that
option the command refuses to run.)

Alice sends Bob the `amana-welcome:...` token, which **Bob** accepts:

```sh
amana community accept amana-welcome:...
amana community members Family
```

```text
1a345c9a8310b342  admin
333681546b599197  member  (you)
```

## 5. Sharing a space

Only the **key** gives read access: being in the community is not enough. Alice shares `docs` with
Bob, read-only.

**Bob** gives his identity to Alice:

```sh
amana whoami          # prints an amana-member:... token
```

```text
Member:      333681546b599197...
Fingerprint: f79f 3634 de2e 8096 446e 7207 2858 16b8

Token to hand out to receive a share (compare the fingerprint aloud):
amana-member:xdayMLz-...
```

**Alice** creates the share. The command prints the recipient's fingerprint: it must be the one Bob
announces.

```sh
amana space share docs amana-member:...
```

```text
Share created. Check that the recipient announces this fingerprint:

  f79f 3634 de2e 8096 446e 7207 2858 16b8
```

She sends Bob the `amana-grant:...` token, which **Bob** accepts:

```sh
amana space accept amana-grant:... --name docs-alice
```

```text
Space "docs-alice" created (fd12a60b).
```

## 6. Connecting and reading

The two nodes must now **reach each other**. Each gives the other its **ticket**:

```sh
amana net info                    # prints this node's amana-peer:... ticket
amana net add amana-peer:...      # adds the other's node
```

```text
Device:    68e0e28a2559367e0bb4d125781ec4a0bfefafdfb04228baa13b3820dce81b4e
Addresses: 127.0.0.1:7701
Public:    none (no port mapping obtained)
Relay:     none (direct links only)
Rendezvous: none (tickets to exchange by hand, or --rendezvous)
Peers:     none (add some with `amana net add <ticket>`)

Ticket to hand out so others can connect to this node:
amana-peer:aODiiiVZNn4LtNEleB7...
```

```text
Peer added: 33368154 (47fa47bf9aa99207), it can host your backups
```

Do this **in both directions**. Bob then reads Alice's folder as if it were local:

```sh
amana files ls docs-alice
amana files get docs-alice hello.txt received.txt
```

```text
       6 B  2026-11-28 19:38:55Z  hello.txt
6 B, 1 chunk(s), fingerprint 8e4c7c1b99dbfd50
```

There is no need to "synchronize": missing chunks are fetched on demand, verified by their hash, and
served again to others.

### Cross backup

As soon as Alice has added Bob, **her node copies her spaces to Bob** (encrypted: Bob cannot read
them):

```sh
amana net sync       # synchronize now (otherwise: every 60 s)
amana audit          # check that Bob really keeps the data
```

```text
1 peer(s) reached, 0 roster(s) updated, 0 version(s) fetched.
  host 33368154, space fd12a60b: 2 object(s), 238 B, 1 version(s)
```

```text
Host 33368154  space fd12a60b: 2 challenge(s), 2 ok, 0 missing, 0 wrong, 0 unverifiable — healthy
Space fd12a60b: 1 healthy copy/copies out of 2 wanted  ⚠ under-replicated
```

"Under-replicated" is expected with two members: Amana aims for **2 copies on 2 different hosts**
(`--replication`). Add a third member to reach it. If Alice turns her node off, Bob keeps reading
thanks to the copy he hosts.

## 7. Connecting across the Internet

On the same local network, tickets are enough. Between two homes, your routers block incoming
connections. There are three ways out, from simplest to most complete:

1. **UPnP/NAT-PMP** (automatic, if your router allows it): `amana net info` shows `Public:` with an
   address when it worked.
2. **A port forward** on one of the routers (UDP 7653 to the NAS), then
   `amanad run --advertise your-public-ip:7653` so that your ticket contains the right address.
3. **A relay and a rendezvous service** hosted on a small public server: nodes find each other by
   identity (`amana net add --member ...`, no ticket to exchange) and the relay serves as an
   encrypted fallback. The recipe is in [deploy/README.md](../deploy/README.md).

Details and limits (symmetric NAT, CGNAT): the "Connecting and sharing over the network" section of
the [README](../README.md).

## 8. Running it permanently

`amanad run` asks for the passphrase at startup, so it cannot start by itself when the machine
reboots unless you give it the passphrase. Two choices:

- **Safer:** start it yourself after each reboot (`tmux new -d 'amanad run'`, then
  `tmux attach` to type the passphrase).
- **More convenient:** give it a passphrase file readable only by you (`chmod 600`). Anyone who
  can read that file and your disk can then unlock the node: it is a trade-off you accept, not a
  protection.

For the second choice, let a service manager run it. `amana service install` sets that up: it
asks a few questions, shows what it is about to do (files, commands, nothing hidden), and does it
only once you agree.

```sh
amana service install            # the questions
amana service status             # is it running?
amana service uninstall          # remove it (your data, settings and passphrase file stay)
```

It asks, in this order, and skips what you already gave as flags:

1. **User or system service.** *User*: runs as you, no root; it starts when you log in, or at boot
   if you also enable "lingering" (Linux). *System* (Linux): starts at boot as a dedicated `amana`
   user, with the data in `/var/lib/amana` and the settings in `/etc/amana`. A system service
   needs root: you do not have to run anything with `sudo`, `amana` runs itself again through
   `sudo` (or `doas`) with the same arguments, in the same terminal, and sudo asks for your
   password. The rest of the questions are then asked by that run, and what it will write is shown
   before anything is done. If Amana is installed in your home directory (`~/.local/bin`), which
   the `amana` user cannot reach, the installer offers to copy `amana`, `amanad` and
   `amanad-service` to `/usr/local/bin`; to update that copy later, run
   `sudo sh install.sh --prefix /usr/local/bin`. On macOS only the user service exists (a launchd
   agent).
2. **Where the data lives**, and, if there is no node yet, whether to create it now (you get the
   recovery phrase).
3. **The passphrase**: typed now (stored in a file only the service's user can read), already in a
   file, or left for you to put there later. You are never asked to put it on a command line.
4. **Reaching members behind a router** (rendezvous, relay, relay token), and the hosting quota.
5. **Start now?** and, for a Linux user service, **lingering**.

For scripts, give the answers as flags and add `--yes` (`--dry-run` shows the plan and changes
nothing): `amana service install --system --yes --passphrase-file /root/amana.pass
--rendezvous-url https://rendezvous.example.org`. See `amana service install --help`.

Whatever you choose, the service starts `amanad-service`, which reads the passphrase from the file
and the options from the configuration file the installer wrote (`~/.config/amana/amanad.toml`, or
`/etc/amana/amanad.toml` for a system service). It is a TOML file whose keys are the `amanad run`
options with underscores (`relay = "..."`, `hosting_quota_gib = 120`); `packaging/amanad.example.toml`
lists them. An `AMANAD_*` variable overrides the file, and the service unit sets `AMANA_DATA_DIR`.
**Where the data lives.** Everything the daemon stores (identity, chunks, hosted data, state,
accounts) is under one directory: `$AMANA_DATA_DIR`, or the `data_dir = "/var/lib/amana"` of the
configuration file when it is in `~/.config/amana/` or `/etc/amana/` (an absolute path), or
`~/.amana`. The command line `amana` reads the same file, so it finds the daemon's socket without
an environment variable. `--data-dir` and `$AMANA_DATA_DIR` win over the file.

Services installed before this release keep working with their `amanad.env`. Edit it, then restart the service. With a system service, run the CLI as its user:
`sudo -u amana env AMANA_DATA_DIR=/var/lib/amana amana status`.

- **Homebrew** can also manage it without the installer: `brew services start amana` (put the
  passphrase in `~/.config/amana/passphrase` first); after an upgrade, `brew services restart amana`.
- `install.sh --service` installs Amana, then runs `amana service install` for you. Updating with
  `install.sh` restarts a running service itself (a system service only when `install.sh` runs as
  root: otherwise it tells you the `sudo systemctl restart amanad` to run).

Nothing is ever started without your agreement. The daemon stops cleanly on SIGTERM (what the
service managers and `docker stop` send).

**In a container** (a NAS, a server): the `amana-daemon` image holds `amanad` and `amana`.
`deploy/daemon/compose.yaml` runs it with host networking, your data in a bind mount and the
passphrase as a Docker secret; its header lists the three commands (create the node, write the
passphrase file, `docker compose up -d`). Use the native install on macOS: Docker Desktop has no
real host networking, which Amana needs for direct connections and family accounts.

## 9. Day to day

| I want to... | Command |
|---|---|
| see the state of the network and my peers | `amana net info` |
| limit the rate, or cut it during the day | `amana limits set --up 500K` · `amana limits add office --days mon-fri --from 08:00 --to 18:00 --pause` |
| check the integrity of all the storage | `amana verify --now` |
| free up space (keep the last 20 versions) | `amana retention set --versions 20` then `amana gc` |
| remove someone from a space | `amana space revoke docs <start of their id>` |
| remove someone from the community | `amana community remove Family <start of their id>` |
| see disk use and quotas | `amana usage` · `amana quota show` |
| stop cleanly | `amana stop` |
| everything as JSON for a script | add `--json` to any command |

The daemon checks integrity by itself every 7 days and audits your hosts every 6 hours. These
background tasks have their own disk budget (`amana limits set --disk`).

**Removing a reader does not take back what they have already read.** `space revoke` changes the
space key for everything written afterwards, and gives you the new shares to hand to the remaining
readers. This is a limit of any system without a trusted server.

## 10. From another machine (thin client)

Your NAS holds the node; your laptop can use it without running a node of its own.

On the laptop:

```sh
amana remote init                    # prints this laptop's key (created once, kept private)
```

On the NAS:

```sh
amana remote authorize <the key> --label laptop
amana net info                       # copy the ticket (amana-peer:...)
```

Back on the laptop, point the CLI at the NAS and use it as usual:

```sh
export AMANA_REMOTE='amana-peer:...'
amana files ls docs
amana files add docs ./holiday.jpg
amana files get docs holiday.jpg ./holiday.jpg
```

Reading is done **from every member who has the file's chunks**, not only from the NAS, and the
laptop decrypts and checks everything itself. Away from home, the NAS must be reachable (port
forwarding or your relay: add `--relay https://relay.example.org` and `--relay-token-file`).

To cut the laptop off: `amana remote revoke <start of its key>` on the NAS. Only a few commands
work remotely (`status`, `space list|create`, `files add|get|ls|rm|mkdir|mv|history`); sharing and
community management stay on the NAS.

## 11. A family on one daemon

One NAS can serve the whole family. You stay the administrator; each person gets an account that
only they can read.

On the NAS (you):

```sh
amana account create alice          # prints an amana-enroll:... token, valid 24 hours
```

Give that token to Alice. From her own computer:

```sh
amana remote enroll amana-enroll:...    # she chooses her passphrase and gets her 24 words
export AMANA_REMOTE='amana-peer:...'    # the command prints this line
amana files add photos ./holiday.jpg
```

**The 24 words are shown once, to her.** Neither you nor the daemon can give them back.

When the NAS restarts, accounts are locked until their owner unlocks them: `amana remote unlock`.

Share by name, with no token to copy:

```sh
amana family share photos --with bob       # or --with all
amana family unshare photos --from bob
```

To let you manage a space for someone, its owner entrusts it: `amana family manage photos on`.
You can then `amana account share alice photos --with carol` for them, and the space is readable
by you and recoverable. Without that, you cannot touch it.

Set limits and see what happens:

```sh
amana quota set --pool-total 1T --min-free 50G      # all accounts together
amana account quota alice --storage 200G --hosting-total 100G
amana account list                                  # accounts, usage, refusals, trend, events
amana usage                                         # the disk and this node
```

## 12. The web interface

If you would rather click than type, start the daemon with `--web 127.0.0.1:7680` (in the service
file, add the option to `amanad run`; in a container, set `AMANAD_WEB`) and open
`http://127.0.0.1:7680/`. Sign in as `admin` with the node's passphrase, or with an account name
and its passphrase. From there you register the CLI, the phone and the other devices of the same
account (paste the key each one shows), browse and edit your spaces, manage who reads them and
see whether they are replicated. The README's *Web interface* section lists everything the page
does and how it is protected.

## When it does not work

| Symptom | Likely cause |
|---|---|
| `error: the daemon is not responding` (exit code 3) | `amanad run` is not running, or not with the same `--data-dir` / `--socket` |
| `wrong passphrase, or corrupted vault` | wrong passphrase; without it, `amana recover` with the 24 words recreates a node |
| `Address already in use` at startup | another node already listens on that port: pick one with `--listen`, or use `--no-network` |
| `net add` fails | the other node is not started, not reachable (router), or **not a member of your community** |
| a member shows as `offline` | their node is off or unreachable: their files stay readable if they have hosts |
| `the node closed the connection: is this client's key authorized?` | the key was not authorized on the node (`amana remote authorize`), or was revoked |
| `this account is locked` | the NAS restarted: the owner runs `amana remote unlock` |
| `unknown or expired pairing code` | the code was used or expired (10 minutes): ask for another (`amana remote pair`, or the web page) |
| `unknown or expired enrollment code` | the token was used, expired, or replaced by a newer one: ask for another (`amana account create`) |
| `storage quota exceeded` | the account reached its quota: free space (`amana retention set`, `amana gc`) or raise it (`amana account quota`) |
| `Public: none (no port mapping obtained)` | your router did not accept the automatic port mapping: see step 7 |

To understand what is going on: `amana net info`, `amana verify`, `amana audit`, and the messages
`amanad` prints in its terminal.

## Going further

- [README](../README.md): all the commands, the network, resilience to failures, known limits, the
  on-disk format.
- [deploy/README.md](../deploy/README.md): hosting the rendezvous service and the relay.
- [SECURITY.md](../SECURITY.md): reporting a vulnerability, what is not guaranteed.
- The repository: <https://github.com/lmolinier/amana> (AGPL-3.0 license).

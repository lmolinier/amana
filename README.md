<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/logo/logo-horizontal-dark.svg">
    <img src="assets/brand/logo/logo-horizontal-light.svg" alt="Amana" width="320">
  </picture>
</p>

# Amana

[![CI](https://github.com/lmolinier/amana/actions/workflows/ci.yml/badge.svg)](https://github.com/lmolinier/amana/actions/workflows/ci.yml) | license [AGPL-3.0-or-later](LICENSE) | [changelog](CHANGELOG.md) | [security](SECURITY.md) | **[getting started](docs/getting-started.md)** | [website](https://lmolinier.github.io/amana/)

Encrypted, self-hosted file storage shared within a community (family, friends). Each member
hosts the others' encrypted backups.

> **Status: network sharing between nodes works, not audited: do not put real data in it.**
> Nodes reach each other by direct address or, behind a router, through a **relay** that helps with
> NAT hole punching and serves as a fallback (see "Crossing routers" and [deploy/README.md](deploy/README.md)).
> Accounts and share links will come with the rendezvous service.

## Install

```sh
# Homebrew (macOS arm64, Linux): `brew upgrade amana` updates it
brew tap lmolinier/amana https://github.com/lmolinier/amana && brew install amana

# Linux (and macOS): run the same line again to update
curl -fsSL https://raw.githubusercontent.com/lmolinier/amana/main/install.sh | sh
```

`amana update` tells you when a newer release exists and how to install it; `amana completions
<shell>` prints the shell completion script (Homebrew and `install.sh` install it for you).

To keep the daemon running: `amana service install` (a guided setup: user or system service with
systemd, or a launchd agent on macOS), or `brew services start amana`, or the `amana-daemon` container ([deploy/daemon/](deploy/daemon/compose.yaml)); see
"Running it permanently" in the [getting started guide](docs/getting-started.md).

The rendezvous service and the relay run as containers: see [deploy/](deploy/README.md).

## Try it

```sh
cargo build --release          # produces target/release/amana and target/release/amanad

# 1. Create the node. Write the 24 words down on paper: they will not be shown again.
amana init

# 2. Start the daemon (it asks for the passphrase and keeps the key in memory).
amanad run &

# 3. Use it.
amana space create docs
amana files add docs ~/Documents/letter.pdf --as letters/letter.pdf
amana files ls docs letters
amana files get docs letters/letter.pdf ./letter-recovered.pdf
amana files history docs
amana community create Family
amana status
amana stop
```

### Invite someone and share a space

Invitations and shares are exchanged as **tokens** to copy and paste (message, mail, QR...).
In text mode, a token goes alone to standard output and the instructions to standard error, so
`amana ... > invitation.txt` or `$(amana ...)` work. Passing `-` in place of a token reads it from
standard input.

```sh
# Alice (administrator of "Family")
amana community invite Family                  # -> amana-invite:...   (single use, 60 min)

# Bob
amana community join <invitation>              # -> amana-join:...     + his fingerprint

# Alice checks the fingerprint Bob tells her through another channel (voice, message)
amana community admit Family <request>         # asks for confirmation (y/yes); or --fingerprint "..."
                                               # -> amana-welcome:...

# Bob
amana community accept <certificate>

# Share a space read-only
amana whoami                                   # Bob: his amana-member:... token
amana space share photos <Bob's-token>         # Alice -> amana-grant:...
amana space accept <share> --name photos-alice # Bob

# Remove a reader or a member
amana space revoke photos <start-of-their-id>
amana community remove Family <start-of-their-id>   # -> an update to have imported
amana community import Family <update>
```

Admission requires the applicant's **fingerprint** (8 groups of 4 characters). Without it, a
man in the middle who replaced Bob's key during the token exchange would be admitted in his
place.

### Connect and share over the network

Each node has a network identity (its device key) and is joined from a **ticket**.

```sh
amanad run                         # listens on UDP port 7653 (change it with --listen)

amana net info                     # network identity, addresses, peers, and your amana-peer:... ticket
amana net add <Alice's-ticket>     # Bob connects to Alice (she must be trusted)
amana net add <ticket> --via <ip:port>   # same, through a given address
                                   # (port forward on the router)
amana net remove <start-of-id>
amana net sync                     # synchronize now (otherwise: every 60 s and after
                                   # each write)
amana space pull photos-alice      # full local copy of a shared space
amana hosting                      # what this node hosts for the other members
```

What the network does, with no further command:

- **Read on demand.** Bob reads `photos-alice` like a local folder: missing versions and chunks
  are fetched from peers, in parallel, verified by their hash, then kept (and served again to
  others).
- **Cross backup.** Each space you own is replicated to 2 members of the community
  (`--replication`), who host it **without being able to read it**, within a per-member quota
  (`--hosting-quota-gib`, 50 by default, or `amana quota set`). If you are off, your readers read your hosts' copy.
- **Roster.** Member revocations propagate by themselves.

A peer is accepted only if it is **a member of one of your communities**, **the owner of a space
you read**, **a reader of one of your spaces** (read-only, no hosting), or another device of
**your own identity** (your phone, for example). Rights are rechecked on every request: removing a
member also cuts their already-open connections.

Data lives in `~/.amana` (or `--data-dir`, or `$AMANA_DATA_DIR`). Every command accepts `--json`
for scripts. Exit codes: 0 success, 1 error, 2 incorrect usage, 3 daemon unreachable. The
passphrase is typed at the terminal, or given by `--passphrase-file` / `--passphrase-stdin`; it is
never passed as an argument.

Lost the device? `amana recover` recreates the identity from the 24 words and finds the spaces
whose versions are still present in the directory.

### Crossing routers (NAT hole punching and relay)

Two nodes behind different routers cannot reach each other directly. You add a **relay**
(`--relay`), then everything is automatic:

1. Each node connects to the relay, which helps it discover its public address. The ticket
   (`amana net info`) contains the relay's URL.
2. The first connection goes **through the relay** (end-to-end encrypted fallback: it only sees
   encrypted bytes, their sizes and who talks to whom).
3. Meanwhile, the two nodes attempt **NAT hole punching** (iroh's multipath QUIC). If it
   succeeds, traffic switches to the direct link with no interruption. Otherwise it stays on the
   relay. `amana net info` shows each peer's path: `direct` or `relay`.
4. If the relay goes down, an already established direct link keeps working; with no reachable
   relay at startup, the node starts anyway and direct links remain possible.

```sh
amanad run --relay https://relay.example.org
# options: --relay-quic-port <UDP address-discovery port>  --relay-token-file <file>
#          --relay-ca <PEM certificate of a private authority>
```

The relay is the official `iroh-relay` server (open source, no data or secrets: it can be hosted
by the project, by you, or by a community member):

```sh
cargo install iroh-relay --features server
iroh-relay --dev                   # local test over plain HTTP (port 3340)
iroh-relay --config-path relay.toml  # production: TLS (manual certificate or Let's Encrypt),
                                   # QUIC address-discovery UDP port, access token
```

**Automatic port mapping (UPnP, NAT-PMP, PCP).** The daemon asks the router to open its UDP
port, which iroh already does by default. If the router accepts, the public address obtained goes
into the ticket and a peer can connect directly, with no relay or hole punching. `amana net info`
shows `Public:` with an address when that is the case. `amanad run --no-portmap` disables the
request (multicast discovery that bothers a firewall, or refusing to let the daemon modify the
router). Many routers disable UPnP, and a carrier CGNAT ignores it: port mapping is therefore only
a bonus. Observed once on a real router (a mainstream French ISP box): the mapping was obtained in
under a second and the public address entered the ticket. The mechanism is therefore real, but it
is a single network; the rest (a router that refuses, CGNAT) is untested. The automated tests
disable port mapping so as not to bother the machine's router.

**What is tested and what is not.** The tests (`crates/net/tests/relay.rs`,
`crates/node/tests/relay.rs`) prove, with a real local relay: the connection between two nodes
that have no direct path (IPv4 versus IPv6), the transfer of several MiB through the relay, the
switch to direct, surviving the relay's shutdown, and starting with an unreachable relay. They do
**not** prove hole punching against real NATs: a symmetric NAT or a carrier CGNAT (common on 4G)
often prevents punching, and traffic then stays on the relay, slower and dependent on it. Validate
on real routers before relying on it.

Measured relay limits (`crates/net/tests/relay_limits.rs`, loopback, release build):
16 MiB in 0.67 s through the relay against 0.51 s direct (the relay overhead is small; on the
Internet, the relay's bandwidth is the bound). Dead direct addresses in the ticket (the case of a
NAT that opens nothing) delay the connection by only ~20 ms: it goes through the relay. If the
relay goes down mid-transfer, the relayed connection is lost ("connection lost"); once the relay
is back, reconnection resumes the chunk where it stopped.

## Rate limits and time windows

You can bound what the daemon sends and receives, permanently or by time of day (node local time,
daylight saving changes included). Changes apply **live**, including to transfers in progress
(within a second for a command, 15 s at most for a window change).

```sh
amana limits show                              # in effect, windows, volume transferred
amana limits set --up 500K --down 5M           # default, outside windows (K/M/G = 1024, per second)
amana limits set --up unlimited                # removes a limit
amana limits add office --days mon-fri --from 08:00 --to 18:00 --up 100K
amana limits add night --from 23:00 --to 06:00 --pause   # crosses midnight: ends the next day
amana limits remove office
amana limits clear
```

- **Two directions, independent.** `--up`: what the node serves to others and deposits with
  them. `--down`: what it receives. A direction not specified in a window is unlimited.
- **The first matching window wins** (the order is that of `limits show`); outside windows, the
  default limits apply. Up to 32 windows, `from`/`to` from 00:00 to 24:00. Days: `mon-fri`,
  `sat,sun`, `all` (default).
- **Pause.** Data stops flowing in the suspended direction: the peer receives "busy" and retries
  later, without counting a connection failure. If both directions are suspended, automatic
  synchronization does not even start. Rosters, versions and control messages keep flowing (they
  are small), so revocations are never delayed.
- **One budget per node**, shared fairly among all connections (no per-peer or per-space limit).
  Reads requested by the user are limited like everything else.
- Limits are stored in `state/limits.json` (in clear, mode `0600`: they contain no secret) and
  survive a restart.

**What the rate measures.** Chunk bytes (the payload). The QUIC/TLS header, retransmissions after
loss and small control messages are not counted: real traffic on the wire therefore exceeds the
limit by a few percent, more on a link that loses a lot. For a strict bound on the wire, also use
your router's rate limiting.

## Auditing hosts

A host that answers "I have it" proves nothing: its disk may have lost or damaged the file.
`amana audit` (and the daemon, every 6 h by default, `--audit-interval-hours`) randomly draws
chunks of your spaces and **challenges** each host to prove it holds them *now*:

- The challenge covers a window of at most 256 KiB of the chunk and a fresh nonce. The proof is a
  keyed BLAKE3 hash (the nonce) of the identifier, the position and the bytes: impossible to
  precompute or replay. You have the chunks locally, so you recompute the right answer.
- The host rereads the **whole** chunk and checks its hash. If it is damaged, it deletes it
  (quota recomputed) and answers "missing": a disk that degrades heals itself.
- **Repair.** What is missing is resent right away, then challenged again to confirm. Without an
  audit, synchronization would not notice: it only resends what changes.
- **Demotion.** A host caught at fault in two audits in a row is chosen only as a last resort:
  the space is then replicated to another member. A network failure during the audit is not the
  host's fault and does not count.
- `amana audit` reports, per space, how many healthy copies exist out of the number wanted.

```sh
amana audit                # all chunks up to --sample (16) per host and per space
amana audit --sample 500   # thorough audit
```

**What this guarantees, and what it does not.** A random sample quickly detects the loss of many
chunks, not of a single chunk among thousands (counting 16 out of 1000 chunks: ~1.6% chance of
hitting it per audit; repeated audits catch it over time, or use a larger `--sample`). The
challenge covers only a window of the chunk, but the host checks the whole chunk before answering,
so damage elsewhere in the chunk is also fixed. A malicious host that relayed the challenges to an
accomplice who holds the data would pass the audit: the proof establishes that *someone* can
produce the bytes, not that it is this disk. Only your own spaces are audited; you do not verify
what others entrust to you.

## Storage integrity, garbage collection and resources

A chunk is named by its hash: it can be verified without storing anything more. What was missing
was **rereading** files regularly, reporting problems and repairing them.

```sh
amana verify              # state: last pass, damaged/recovered/lost chunks, disk budget
amana verify --now        # runs a full pass and waits for it to finish
amana gc --dry-run        # how many orphan chunks, without deleting anything
amana gc                  # deletes local chunks that no version references any more
amana gc --hosted         # also asks hosts to forget your orphans
amana limits set --disk 10M     # disk rate of background tasks (default 20M, `pause` possible)
```

**Background verification** (a full pass every 7 days, `--scrub-interval-days`, 0 to turn it
off). It rereads and rehashes local storage **and** what you host for others:

- damaged local chunk: deleted then recovered from a host (the hash is authoritative);
- chunk of your spaces missing from disk: detected by walking your spaces, recovered the same way;
- damaged hosted chunk: deleted; its owner resends it at their next audit;
- what **nobody** can return is listed by `amana verify` (⚠), at every pass, until a healthy copy
  reappears;
- the pass is **resumable**: the cursor is saved (`state/maintenance.json`), a restart resumes it
  instead of rereading everything.

**Resources.** A single thread works. Each read "pays" its size to a bytes-per-second budget
(20 MiB/s by default, adjustable live, or paused): since hashing costs as much as reading, this
also bounds the CPU. Verification yields for 1 s when the network has just transferred more than
256 KiB. Measurements: at a 2 MiB/s budget, 6 MB take well over 2.5 s to verify; with no limit,
under 5 s (test). Actual CPU usage is not measured (only the rate is), and the budget does not
follow time windows (a single value).

**Garbage collection.** It never deletes when in doubt:

- it gives up, deleting nothing, if one of **your** spaces cannot be walked locally (so: a
  missing folder -> `amana verify --now` first);
- a space you read on demand has an incomplete cache by nature: it is walked "best-effort" and its
  cache is not touched;
- writes are suspended during the computation, and a chunk that arrived less than an hour ago
  (`--grace-hours`) is kept;
- `--hosted` is deliberately separate: the host cannot read your trees, you are the one telling it
  what it may forget. **If another of your devices creates a space that this node does not know
  about yet, its hosted chunks would look orphaned.** Run it only if all your spaces are known to
  this node.

### Version retention and cache cap

Each write creates a version. By default **everything is kept**; retention lets you forget the
*data* of old versions to free space:

```sh
amana retention show                              # policy, and per space: versions / kept
amana retention set --versions 20 --days 90       # keep the last 20 OR those under 90 days old
amana retention set --cache-max 20G               # cap the read cache
amana retention set --versions all                # remove a limit (`clear` removes everything)
```

- A version is kept if it is **the latest**, **or** among the last N, **or** newer than D days. The
  latest version is never forgotten.
- **The history stays whole.** Versions (dates, author, signature chain) are tiny and kept:
  `amana files history` always lists everything. What disappears is the chunks that only serve old
  versions, so **those old versions can no longer be read**.
- Copies at hosts follow: replication, audit and verification only consider the kept versions.
  Hosts forget the rest with `amana gc --hosted`.
- Enforcement is automatic: after each verification pass, the daemon runs garbage collection
  (local only) if a policy is set. A chunk is deleted only after the grace period (1 h), so the
  space from a rewrite is freed only an hour later.
- **Cache cap.** It applies only to chunks of spaces **owned by other members** (never your own
  data). Beyond the cap, the **least recently used** chunks are evicted (LRU). The usage date is
  the file's modification date, refreshed when the chunk is read or served to a peer, **within 5
  minutes** (to avoid writing on every read); a chunk used in the last hour is not evicted (grace
  period). Evicted chunks are fetched again from the owner or a host, verified by their hash.
  **Beware:** if the owner and all hosts have lost a chunk, your evicted copy may have been the
  last one.

### Pack files

One chunk per file is costly when chunks are small (folders, file tails, small files): an inode
and at least one disk block each. **Packs** group many small chunks into a single file.

```sh
amana pack --stats        # loose / packed chunks, dead bytes, local and hosted
amana pack                # group now (the daemon does it by itself after each verification)
```

- Only chunks of at most **128 KiB** that arrived **more than an hour ago** are grouped, in
  batches of about 32 MiB; a pack is written only if it holds at least 16 chunks or 1 MiB.
- **Measured** (test, 1500 chunks of 1 to 9 KiB, ext4/APFS disk with 4 KiB blocks): 6000 files
  -> 2 files and ~28% less allocated space (41 -> 30 MiB for 29 MiB of useful data). The gain
  depends on the file system; large chunks (256 KiB to 4 MiB) are not affected.
- **No visible change**: reading, verification, audit, garbage collection, quota and hosting work
  identically on a loose chunk or a packed one. Every read rechecks the chunk's hash: a damaged
  pack cannot return wrong bytes. The integrity check also rereads packs, and a damaged chunk in a
  pack is deleted then recovered from a host.
- **Format.** A pack (`packs/pk-....pack`) is **immutable**; an index (`.idx`) says which chunks
  in it are live. Index lost, unreadable or inconsistent: it is rebuilt by rereading the pack.
  Deleting a chunk does not rewrite the pack; space is returned only by **compaction** (a pack
  less than 60% live is rewritten, or deleted if empty). An index not saved before a power cut can
  bring deleted chunks back: garbage collection will delete them again.
- **Limits.** The last-use date of a packed chunk is kept only in memory (lost on restart, we fall
  back to the pack's date), so LRU cache eviction is less precise for small chunks. The grouping's
  reads and writes go through the disk budget.

## Rendezvous service

Without it, two nodes can only reach each other with a **ticket** exchanged by hand, which goes
stale as soon as an address changes. The rendezvous service is a **route directory**: each node
publishes "here are my device certificate, my relay and my addresses" there, and another member
finds it by its **identity** (its public key).

```sh
# The service (behind a reverse proxy that terminates TLS: Caddy, nginx...).
# Complete ready-to-use recipe (service + Caddy + relay): deploy/README.md
rendezvous --listen 127.0.0.1:8080 --db /var/lib/amana/rendezvous.sqlite --trust-proxy

# Each node
amanad run --rendezvous https://rendezvous.example.org
amana net add --member <member's public key, or amana-member:... token>
```

**What it keeps:** routes (device certificate signed by the member, relay URL, `ip:port`
addresses), which **expire in 15 minutes** (the node republishes every 5), and the list of members
who made themselves known (forgotten after 30 days of silence). **Nothing else**: no file, no
decryption key, no list of communities, no client IP address (rate limiting is in memory).

**What it is not:** a root of trust. It does not say *who is trustworthy*, it says *where to reach*
someone. The connection (QUIC, device key) authenticates the peer and the community certificates
decide whether it is admitted, exactly as with a ticket: a member found in the directory but
foreign to your community is refused. A malicious or hacked server can therefore refuse to answer
or give wrong addresses; it cannot pass one device off as another (the client revalidates every
certificate) or read anything.

**Authentication.** Each request is signed by the member's key (Ed25519), bound to the operation,
to a timestamp (+/-2 min) and to a fresh nonce (a replay is refused; nonces are retained only
after the signature is verified, so a stranger cannot exhaust memory). No account to create: the
identity *is* the key.

**Abuse.** Rate limiting per IP address (before even reading the body, so also for malformed
requests) and per member; body limited to 48 KiB; at most 8 devices per member and 10,000 members
(`--max-members`); searching the directory requires having made oneself known to it (no anonymous
scraping); `--allow-file` makes it a **private server** restricted to a list of members (a family,
for example). `--trust-proxy` should be enabled only if the server is reachable only through the
proxy (otherwise anyone can spoof an address and bypass the limit).

**Relay.** The service does not replace the relay (`iroh-relay`, see "Crossing routers") but
announces it: each node's relay URL is published with its route.

**Privacy, honestly.** The service sees the nodes' IP addresses (published by them, and those of
the clients that query it, in memory only), which members query each other, and how often. Any
known member can ask for the addresses of another member whose key they know: the directory is not
secret from its members. A private server (`--allow-file`), even one self-hosted by the community,
reduces this exposure.

**Not done yet** (the service is deliberately minimal): social login (OIDC) bound to the member's
key, encrypted key vault (OPAQUE), share links by URL (the sharing spaces and the reading page
served by the node are needed first), encrypted notification gateway, and automatic republishing
of a stale ticket: an already-known peer whose address changed is not looked up again on its own,
rerun `amana net add --member`.

## Finding members without a central service

The rendezvous service above is optional. Nodes can also serve the **route directory** for each
other: a node started with `--serve-directory` answers, to any node, "where is this member?" (and
"which other directory nodes do you know?"), with the same signed requests as the central service,
in memory and rate-limited. A route is published to the three directory nodes closest to the
member (by hashing, so publisher and searcher agree without coordinating) and looked up on those
first, so the loss of a node costs nothing as long as another one holds the route. Directory nodes
spread by gossip: a node needs to know **one** to learn the others.

```sh
amanad run --serve-directory                       # a node that serves the directory
amanad run --directory-node amana-peer:...         # a node that starts from one (repeatable)
amana net add --member <identity>                  # finds the member through the directory
amana net info                                     # "Directory: N node(s) known — route held by ..."
```

Without any flag, `amanad` fetches the **signed bootstrap list** of the repository
(`bootstrap/list.json`, signed by the CI, see `bootstrap/README.md`) and starts from the directory
nodes it names; the last list it accepted is kept in the data directory. `--bootstrap-url` and
`--bootstrap-key` point it to a community's own list and key, `--no-bootstrap` turns this off. The
directory only gives addresses: it never replaces the communities as the source of trust. What it
reveals is the addresses a member chose to publish, to whoever asks for that member by identity.

## Remote client (thin client)

`amana` can drive **another machine's node** instead of the local daemon, and read a file from
**every member that holds its chunks**. This is the start of a light client: no space key, no
seed and no community secret ever reaches it.

```sh
# On the client: create this machine's key (once) and print it.
amana remote init
# On the node: authorize that key (this is an explicit allow list, separate from communities).
amana remote authorize <key printed above> --label laptop
amana net info                       # the node's ticket (amana-peer:...)

# On the client:
export AMANA_REMOTE=amana-peer:...   # or --remote <ticket> on each command
amana status
amana space list
amana files add docs ./report.pdf --as 2026/report.pdf   # streams to the node, which encrypts it
amana files ls docs 2026
amana files get docs 2026/report.pdf ./report.pdf        # downloaded from the swarm
```

Available remotely: `status`, `usage`, `space list|create`, `files add|get|ls|rm|mkdir|mv|history`, and,
on a daemon with family accounts, `family share|unshare|readers|manage`. Everything else
(communities, limits, peers…) stays on the node itself.

**How a read works.** The node does not carry the file. It hands the client (1) the chunk list of
that one file, with each chunk's key, and (2) a **device certificate valid one hour**, signed by
the member, plus the list of peers it trusts. The client then connects to those peers as one more
device of the member, downloads the chunks **in parallel from whichever peers have them** (starting
at a different peer for each chunk, falling back to the next when one is missing or offline), and
decrypts each chunk and verifies the whole file (size and hash) locally. `amana files get` prints
how many chunks each peer served.

**Access control.**
- The control channel is its own protocol (`amana-ctl/1`), authenticated by the client's device key
  and accepted only if that key is on the node's allow list (`state/remote-clients.json`).
  Being a community member gives no access to it.
- The vocabulary is small and fixed (see `crates/remote`): there is no request that returns a space
  key. Reading a file reveals the keys of **that file's chunks** only.
- `amana remote revoke <start of key>` cuts the client off at its next request, even on an open
  connection.
- A revoked client keeps, for at most one hour, the certificate it already received: **peers** only
  check that certificate. It still needs the chunk list (which only the node gives) to read
  anything.
- Whoever steals the client's key file can use everything the client can, until you revoke it.
  Keep it private (`0600`, created that way).

**Reaching the node.** The ticket carries the node's addresses (and relay). From outside the local
network, the node must be reachable (port forwarding, or a relay: `--relay URL`,
`--relay-token-file`, `--relay-ca` on the client, like `amanad`).

## A family on one daemon: accounts, sharing, quotas

One `amanad` can hold the storage of **several people**. The daemon's own node is the
**administrator's account**; each family member gets an account of their own, with their own
member key, spaces and quotas. Accounts cannot read each other, and neither can the administrator:
they manage accounts, quotas and sharing, but hold none of the keys.

```sh
# Administrator, on the NAS: reserve an account. Nothing exists yet, and no secret is shown.
amana account create alice
#   -> amana-enroll:...   (single use, valid 24 h; give it to Alice through a trusted channel)

# Alice, from her own laptop: she chooses her passphrase and is the only one shown her 24 words.
amana remote enroll amana-enroll:...
export AMANA_REMOTE=amana-peer:...      # printed by the command above
amana status ; amana files add photos ./holiday.jpg

# After the daemon restarts, each account is locked until its owner unlocks it:
amana remote unlock                     # asks for the passphrase
```

Accounts are reached through the daemon's control channel (see "Remote client"): the daemon routes
each client key to the account it was enrolled for. They join the administrator's community
automatically and become peers of each other, so they back each other up like any other members.
Alternatively, `amanad run --account-passphrase-dir DIR` unlocks, at start-up, the accounts that
have a file `DIR/<name>` whose first line is their passphrase.

### Sharing

Accounts of one daemon share by name: the grant is issued and accepted in-process, so there is
nothing to copy and paste. The cryptography is unchanged (a grant is still the space key wrapped
for the recipient and signed by the owner).

```sh
amana family share photos --with bob            # or --with alice,bob  or  --with all
amana family readers photos
amana family unshare photos --from bob          # the space key rotates; the others get new keys
```

The administrator shares **their own** spaces the same way (a family space: `amana family share
recipes --with all`, run without `--remote`).

### Spaces the administrator manages

The administrator cannot share or read a member's space, **unless its owner entrusts it**:

```sh
amana family manage photos on     # Alice, with --remote: only the owner can do this
amana family manage photos off    # take it back
```

While it is on: the administrator's node receives a **full-history grant** of the space (so it can
read it and keep it recoverable), which shows in `amana family readers photos`; and the
administrator may share and unshare it for the owner:

```sh
amana account share alice photos --with carol
amana account unshare alice photos --from bob
amana account readers alice photos
```

On any space that was not entrusted these commands are refused. The administrator cannot drop their
own access to an entrusted space: only the owner can end it (`manage off`, which rotates the key).
Having read a space, the administrator keeps what they already read, as with any removed reader.

### Quotas and what is going on

```sh
amana usage                         # disk, what this node stores, what it hosts, refusals
amana quota show
amana quota set --storage 200G              # most this node stores for its own member
amana quota set --hosting-member 20G        # offered to each other member (default 50G)
amana quota set --hosting-total 500G        # most hosted for all other members together
amana quota set --pool-total 1T --min-free 50G   # all accounts together / free disk always kept
amana quota member <member id or 8+ chars> 5G    # one member's quota (`default` removes it)

amana account list                  # every account: state, stored, hosted, refusals, trend, events
amana account quota alice --storage 100G --hosting-total 50G
amana account lock alice            # stop it and forget its key
amana account remove alice --confirm alice   # deletes the account AND ALL ITS DATA
```

- **Own storage** (`storage`): a write that would go beyond it fails with `storage quota exceeded`
  (code `quota`) and leaves nothing behind. It counts the chunks on the node: your spaces, their
  versions and the read cache.
- **Hosting for others**: a quota per member (default or specific), a total for the node, and, shared
  by all the accounts of the daemon, a **pool** ceiling and a **free space** that hosting always
  leaves. An upload that would break one of them is refused like any quota error.
- `amana account list` shows each account's state (`open`, `locked`, `pending`), usage and
  refusals, the pool, the disk, a **daily trend** of the last days, and recent **events**
  (enrolments, unlock attempts, sharing, quota changes), kept across restarts. A person sees
  their own picture with `amana usage` (with `--remote`).
- The account administrator's limits (`--pool-total`, `--min-free`) apply to all accounts; an
  account's own quotas are set by the administrator with `account quota`.

## Network resilience

The network is designed for links that lose packets, are slow, unstable or drop. All of this is
**tested** with a simulator (`amana-netsim`) that degrades UDP traffic between real nodes: loss,
latency, jitter, limited bandwidth, duplicates, corruption, full outages.

What the code does:

- **Stall timeouts, not global timeouts.** A slow but alive transfer does not fail (1 MiB at
  48 KiB/s, i.e. 22 s, passes with a tolerance of 4 s); a stuck transfer fails fast (a dropped
  connection is detected in 4 to 30 s depending on settings, a server that stops answering in
  `--stall-timeout`, 60 s by default).
- **Transfers resumable in 512 KiB pieces.** After an outage, a download restarts from the byte
  where it stopped (even from another peer), and a deposit with a host resumes where that host
  is. Dubious bytes (wrong hash) are discarded.
- **Reconnection and retries** (4 rounds, growing wait) when a connection breaks mid-transfer; a
  definitive refusal (quota, rights) interrupts immediately.
- **A slow peer is not a dead peer**, and a dead peer does not delay the others: as soon as one
  peer answers, the stragglers get only a short grace period.
- **BBR by default** (`--congestion cubic` for the other choice).

Simulator measurements (median of 3, 1 MiB):

| Link | CUBIC | BBR (default) |
|---|---|---|
| local network, or lossless ADSL | 0.15 s / 1.3 s | identical |
| 2% / 5% / 10% loss (100 ms round trip) | 8 / 16 / 23 s | **1.2 / 1.4 / 2.0 s** |
| mobile (10% loss, 1 MiB/s, jitter) | 37 s | 27 s |
| 500 ms round trip, heavy jitter, no loss | 13 s | 17 to 20 s |

At the node level (BBR, short timeouts): an 8 s outage during a 6 MiB read is absorbed (26 s end to
end for 12 s of useful transfer), a one-second outage every four seconds does not prevent reading
4 MiB (9 s), a 2.4 s round trip (satellite-like) is not mistaken for a failure, and a host that is
off is reported in 4 s without hindering the others.

Limits of this resilience:

- **The floor exists.** With 10% loss *and* jitter *and* a bandwidth cap, you drop to about
  30 KiB/s (30 s per MiB), whatever the algorithm: the read succeeds, slowly.
- BBR is slightly worse than CUBIC with heavy jitter **without** loss, and **its fairness toward
  the connection's other flows (a video call during a backup) has not been measured.** If the
  backup bothers the household, switch to `--congestion cubic`.
- An outage longer than the 4 recovery rounds (on the order of 1 to 2 minutes with the default
  timeouts) makes the current operation fail; it resumes at the next synchronization, without
  retransferring anything that already went through.

To replay the measurements: `cargo test -p amana-net --test resilience -- --nocapture`, and the
full CUBIC/BBR comparison (13 min): `cargo test -p amana-net --test resilience
compare_congestion -- --ignored --nocapture`.

## Layout

| Crate | Role |
|---|---|
| `amana-shared-kernel` | `Timestamp`, `Clock`, canonical serialization (postcard) |
| `amana-crypto` | BLAKE3, XChaCha20-Poly1305, Ed25519, HPKE (RFC 9180), HKDF |
| `amana-identity` | 24-word seed, derived member keys, device certificates |
| `amana-community` | Foundation, single-use invitation, admission, revocation, peer verification |
| `amana-storage` | `ChunkStore` port (hash-addressed storage) and in-memory adapter (tests). **No I/O** |
| `amana-store-fs` | Disk adapter for the port: one file per chunk, **packs** for small chunks, private/atomic write helpers, free disk space |
| `amana-library` | Spaces, sharing (`Grant`), encrypted Merkle-tree manifest, versions |
| `amana-netsim` | Bad-network simulator (UDP proxy: loss, latency, jitter, bandwidth, outages), for resilience tests |
| `amana-net` | Transport (iroh, QUIC), certificate handshake, access rights, chunk exchange protocol, versions, roster and hosting |
| `amana-node` | Application layer: passphrase vault (Argon2id), state encrypted at rest, on-disk heads, `Node` facade, network (read on demand, replication, synchronization), audit, verification and garbage collection, limits, retention, **quotas**, **family accounts** (registry, enrollment, routing, sharing, usage history), control protocol |
| `amana-rendezvous-proto` | Rendezvous service protocol: signed requests (member key), routes, checks. No I/O |
| `amana-rendezvous` | Rendezvous service: policy core (authentication, replay, quotas, admission), then, behind the `server` feature, SQLite storage and HTTP (axum). The node embeds the core only, for the distributed directory |
| `amana-rendezvous-client` | Synchronous client of the service; revalidates everything the server returns |
| `amana-bootstrap` | The signed bootstrap list (directory nodes, relays): format, signature check (key pinned in the binary), cache, fetch. The node refreshes it |
| `amana-remote` | Wire API of the remote control channel (requests, replies, shared transfer objects). No I/O |
| `amana-client` | Thin client: control calls, upload, and **multi-peer download** with local decryption and verification |
| `amana-faces` | The face index of a space as the apps read it: records, vectors, grouping into persons. No model, no image decoding (small enough for a phone) |
| `amana-photos` | Thumbnails, metadata and face index of the pictures: a node `Hook` (holds the models) |
| `amana-plugins` | External plugins: programs the daemon starts and talks to in JSON lines, see [docs/plugins.md](docs/plugins.md) |
| `amana-web` | Web interface served by `amanad --web`, on top of the `Node` facade |
| `amana-ffi` | Swift bindings (UniFFI) of the client, for the macOS Finder integration |
| `amana` (apps) | `amana` binaries (CLI: arguments -> control requests, no business logic) and `amanad` (daemon: composition root, see below); `render` formats the replies |

```text
amana / amanad ──► node ──► net ─────────┐         (domain: library, community, identity,
                     │ │         │          ▼          crypto, storage — no I/O)
                     │ │         └──► library ──► storage ◄── store-fs (disk adapter)
                     │ │                  │            ▲
                     │ └──────────────────┼────────────┘   only `node` wires the adapters
                     │                    └──► identity ──► crypto
                     └──► community ──────┘
```

**Dependency rule** (checked on the real graph by `apps/amana/tests/architecture.rs`, which runs `cargo metadata`): domain crates depend on no adapter.
`library` knows only the `ChunkStore` port (`storage` crate, no I/O) and never `store-fs`; the disk
adapter is a dependency of `library` only in tests. Ports are declared on the domain side
(`ChunkStore`, `HeadStore`, `Clock`, `Backend`) and implemented by the adapters; the node
assembles them.

**The daemon is the composition root.** `amanad` reads the settings (command line, `AMANAD_*`
variables, `amanad.toml`, in that order of precedence), builds the `Node`, and hands it the
adapters and hooks (`NetOptions`, `amana-photos`, `amana-plugins`); it runs the control socket and
the web interface and ends everything cleanly on a signal. It holds no policy: the periodic work
(synchronization, audits, scrub, bootstrap refresh) belongs to the node, which stops it with the
network. The tests of the layers above also check that the layers below do not know them (the
node knows neither `web`, `photos` nor `plugins`).

## On disk

```text
<data>/                    0700
├─ identity.vault          seed encrypted by the passphrase (Argon2id, 64 MiB, 3 passes)
├─ state/state.bin         spaces, communities, device key, peers: encrypted
├─ chunks/ab/cd/<hash>     encrypted chunks, one file each (yours and the peer cache)
├─ heads/<space>/<n>.head  signed, chained versions, exclusive publication
├─ hosted/<member>/        chunks and versions hosted for this member, with their quota
├─ accounts/<name>/        one complete node per family account (same layout as this one)
├─ state/quotas.json       quotas · accounts.json (registry) · usage-history.jsonl · account-events.jsonl
├─ run/amanad.sock         control socket, in a 0700 folder
└─ lock                    a single process at a time
```

Everything is written atomically (temporary file, `fsync`, rename) and with mode `0600`.
No file, space or community name appears in clear on disk.

## Tests

```sh
cargo test --workspace                       # ~5 min (the resilience tests simulate failures)
cargo test --release -p amana-node --test perf -- --ignored --nocapture   # performance measurements
```

Several hundred scenarios serve as documentation: `crates/library/tests/e2e.rs`
(files, versions, sharing, key rotation, corruption), `crates/node/tests/persistence.rs`
(restart, lock, encryption at rest, recovery), `crates/node/tests/control.rs` (every
control protocol request, in process, and its frozen JSON shape),
`crates/store-fs/tests/packs.rs` (packs: failures, concurrency) and `apps/amana/tests/cli.rs` (the
real `amana` and `amanad` binaries). The node tests' shared helpers are in
`crates/node/tests/support/`.

**Disk space:** test builds are large (several tens of GB with coverage); `CARGO_INCREMENTAL=0`
avoids accumulating incremental caches, `cargo clean` empties them.

**Coverage** (lines, measured with `cargo llvm-cov --workspace`): see "Quality review" below.

## Design decisions

- **Everything is a chunk.** Data and folders are encrypted objects identified by the hash of
  their encrypted content. Only the `Head` (signed, chained pointer) is mutable.
- **One random key per chunk**, stored in the folder that references it. No convergent
  encryption.
- **A `Space` is the unit of sharing.** Its keys (one per epoch) are derived from the owner's
  identity: the 24 words are enough to recover them (`Space::recover`).
- **The community grants no access to data**, only the right to host and exchange. Access goes
  through keys (`Grant`).
- **The founder is the community's root of trust.** Revocations are monotonic.
- **Files do not go through the socket**: the CLI gives a path, the daemon reads or writes
  itself. This assumes client and daemon share the file system (SSH on the NAS).

## Known limits

- **NAT hole punching not validated on real routers.** Without `--relay`, nodes reach each other
  by direct address (local network, or UDP port 7653 forward with `--advertise`). With a relay,
  punching is attempted, but only the mechanism is tested locally. The relay has no failover:
  a single `--relay`, and the rendezvous service (accounts, directory) is not written yet.
- Invitations, shares and tickets are still exchanged by hand (tokens). Only chunks, versions and
  the roster flow automatically.
- No protection against a member who floods a host with requests (the quota bounds space, not
  traffic), nor a per-peer limit: the rate budget is shared by the whole node.
- A host sees metadata: sizes, number and deposit dates of chunks, the depositor's identity. It
  sees neither content, nor names, nor tree structure.
- A malicious host cannot forge your data, but it can delete it or serve an older valid version:
  replication across several hosts compensates, and a reader never goes back to a version they
  have already seen.
- The cache cap evicts the least recently used (within 5 minutes) but does not check that another
  copy exists.
- The interactive fingerprint confirmation (`community admit` without `--fingerprint`, at a
  terminal) is not covered by tests, which have no terminal. The `--fingerprint` mode is.
- Shares designate a recipient only by their key: nothing yet ties a community member to their
  sharing key. Compare fingerprints.
- The local state format evolves: the old format is read and migrated automatically.
- A single writer per space (the owner).
- Removing a reader protects what is published afterwards (`revoke_reader` then `reseal_tree`).
  What they have already read remains theirs.
- A compromised administrator can backdate certificates. The founder must then remove the
  affected members one by one. The founder cannot be replaced.
- A file is read into memory one chunk at a time, never in one piece, but a single chunk (up to 4 MiB)
  is held in memory while it is processed.
- The thin client reads from peers it can reach directly or through a relay; it does not use the
  rendezvous service itself (the node vouches for its peers). It has no write path to the swarm:
  uploads go through the node, which is the only writer of its spaces.
- A remote client cannot read a space that is only reachable through a share it does not hold:
  it reads whatever the node can read, and only through the node's authorization.
- Family accounts are separate nodes in one process: they do not protect against whoever holds
  a shell on the NAS and can read the daemon's memory (the keys of unlocked accounts live there).
  For strong isolation each person runs their own node, which remains fully supported.
- Each family account listens on its own UDP port (chosen by the system), so a router that needs a
  port forward needs one per account, unless a relay or automatic port mapping is used.
- Sharing by account name needs the recipient's account to be unlocked; `--with all` skips locked
  accounts and says so. The administrator's administration commands are local only (no
  `--remote`) for now.
- Unix only for now (Unix socket, `0600` permissions).
- No signal handling in the daemon: `amana stop` stops it cleanly, a `kill` leaves a stale
  socket, cleaned up at the next start.
- The daemon keeps the key in memory as long as it runs.
- No external review of the cryptography. To be done before any real use.

## Roadmap

1. Rendezvous service, remaining pieces: social login bound to the member key, encrypted key vault
   (OPAQUE), share links by URL (they need share spaces and a read page served by the node), and
   the encrypted notification gateway.
2. Automatic refresh of a stale ticket (a known peer whose address changed is not looked up again
   by itself).
3. Deeper host auditing (proofs over a whole chunk by windows, auditing a host that relays the
   challenges).
4. Tie a member's sharing key to their community certificate.
5. Parallel encryption of chunks (the single-core XChaCha20-Poly1305 speed is the throughput
   ceiling).
6. Vue web interface, mobile applications.

## Quality review

A review done before adding the rendezvous service, the web interface and the mobile
applications. Four parts, with what was found and fixed, and what remains.

**1. Architecture conformance.** Deviations found and fixed:

- `library` (domain) depended on `storage`, which also contained the disk adapter: the domain
  therefore inherited I/O. The crate is split into `storage` (port + in-memory adapter) and
  `store-fs` (disk); only `node` depends on the adapter.
- The CLI contained business logic (read the policy, modify it, send it back: not atomic, two
  simultaneous changes could overwrite each other). Each change is now a node use case, **under
  lock** (tested with 12 concurrent additions); the CLI only translates its arguments into
  requests, and the readable rendering is in `amana_app::render`, which is testable.
- `netnode.rs` (1500 lines) is split into modules (`peers`, `fetch`, `sync`, `backend`).
- Deviations **left as they are**: `SystemClock` lives in the shared kernel (a system clock call in
  a domain crate, accepted: it is the `Clock` adapter); the transport (iroh) is in `amana-net`
  with the protocol, not in a separate adapter crate; the node embeds the policy core of
  `amana-rendezvous` (without its HTTP and SQLite `server` feature, checked by the architecture
  test) to serve the distributed directory, rather than having it in a crate of its own; metadata is in files (JSON/postcard) and not
  in SQLite as in the initial plan.

**2. Sharing code.** Private/atomic write helpers duplicated in three crates -> one module
(`amana_store_fs::private`); JSON settings read/write duplicated -> `config_file`; test helpers
(members, random data, chunk walks, admission) copied into six files ->
`crates/node/tests/support/` and `crates/net/tests/common/`. A search for identical 8-line blocks
now finds only minor duplicates in tests.

**3. Performance** (measurements, `--release`, see `crates/node/tests/perf.rs`):

- **Defect fixed: verification reread the directory at every step** (quadratic cost):
  4000 chunks went from 3.4 s to 0.9 s. The chunk list is read once per pass.
- **Defect fixed: listing what is hosted walked all the storage on every page.** Pages now
  follow directory order (by hash prefix) and read only what is needed.
- **Defect fixed: replication recomputed the reachable chunks for each host**; it is now done once
  per space.
- Reading 2000 small chunks: 0.9 s loose, 0.04 s in a pack (24x faster).
- File throughput: write ~80 MiB/s and read ~210 MiB/s on disk, 176 and 219 MiB/s in memory.
  The bottleneck is **XChaCha20-Poly1305 on a single core** (376 MiB/s, against 1480 for BLAKE3
  and 2400 for chunking). Parallelizing per-chunk encryption would multiply throughput on a
  multi-core NAS; it is not done, because NAS networks and disks are below this ceiling. To
  revisit if a slow ARM core becomes the limiting factor.

**4. Test coverage** (`cargo llvm-cov --workspace`, excluding test files): **94.6% of
lines** (91.6% of functions, 93.4% of regions, measured at 388 tests; the suite now has 426). Per crate: community 97%, netsim
98%, library 97%, crypto 97%, store-fs 96%, identity 96%, node 95%, storage 94%, net 91%,
apps 88%. Additions in this review: the whole control protocol in process and its JSON shape, the
error codes, the maintenance thread's stops and resumes, the rendering of all replies.
What is **not** covered: auditing a host that answers a wrong proof (a lying fake host would be
needed), some of the network error paths in `link.rs`/`fetch.rs`, interactive input (passphrase
at the terminal), and the real startup of `amanad`/`amana` by the CLI tests (the spawned processes
count for the CLI but not always for the measured coverage).
To measure: `cargo install cargo-llvm-cov`, then `cargo llvm-cov --workspace`; with a Homebrew
`rustc`, point `LLVM_COV` and `LLVM_PROFDATA` at the same LLVM version as `rustc -vV`.

## License

[GNU AGPL-3.0 or later](LICENSE). If you run a modified version as a network-accessible service,
you must offer its source code to its users.

Data that ships with the code, or that the apps use:

- Place names: [GeoNames](https://www.geonames.org/) (cities of 15000 people and more), CC BY 4.0,
  in `crates/node/data/geo.tsv` (see `make-geo.py` next to it).
- World map in the Android app, and the names of the countries: [Natural Earth](https://www.naturalearthdata.com/),
  public domain.
- Map tiles of the places screen: © [OpenStreetMap](https://www.openstreetmap.org/copyright)
  contributors (ODbL), downloaded by the app as it needs them, following their
  [tile usage policy](https://operations.osmfoundation.org/policies/tiles/).

## Publishing a release

1. Update `version` in `Cargo.toml` (workspace and crates) and in `CHANGELOG.md`.
2. `git tag vX.Y.Z && git push origin vX.Y.Z`.
3. The `Release` workflow checks that the tag equals the code's version, builds `amana` and
   `amanad` (Linux x86_64 and arm64, macOS arm64), and publishes a release with the archives and
   `SHA256SUMS`. The notes are those of `CHANGELOG.md`. It then regenerates the Homebrew formula
   (`Formula/amana.rb`, committed to `main` by the workflow).
4. The `Images` workflow, on the same tag, publishes the container images of the services
   (`ghcr.io/lmolinier/amana-rendezvous` and `amana-relay`, linux/amd64 and arm64, tagged
   `X.Y.Z`, `X.Y` and `latest`). To publish the images of an existing tag, run it by hand
   (`gh workflow run images.yml -f tag=vX.Y.Z`).

## Brand

Logo, icons, colours and usage rules: [assets/brand/](assets/brand/README.md). The applications use
copies of the files they need (Android `res/`, the macOS asset catalog, the web interface's
`ui/public`); the kit is the source, so update it first and copy from it.

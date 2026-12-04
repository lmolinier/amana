# Hosting the rendezvous service and the relay

A recipe for a community (family, friends): **one small server with a public address** runs the
rendezvous service (route directory) and the NAT traversal relay. Everyone's nodes stay at home,
behind their router: they only have to call this server outbound.

> The service sees **no data and no decryption key**: only addresses and device certificates that
> expire in 15 minutes. See "Rendezvous service" in the [README](../README.md) for what it does
> and does not see.

## What you need

- A Linux server with a **public IP address** and Docker (a VPS at a few euros a month is plenty:
  the service is tiny, the relay only carries encrypted traffic).
- **Two domain names** (or subdomains) pointing to that address, for example
  `rendezvous.example.org` and `relay.example.org` (A records, and AAAA if IPv6).
- The following ports open in the server's firewall:

  | Port | Role |
  |---|---|
  | 80/tcp, 443/tcp (and 443/udp) | Caddy: Let's Encrypt certificates and the rendezvous service over HTTPS |
  | 8443/tcp | Relay (HTTPS) |
  | 7842/udp | Relay: QUIC address discovery (essential for NAT hole punching) |

## Installation

```sh
git clone https://github.com/lmolinier/amana && cd amana/deploy
cp .env.example .env            # edit: domains, e-mail, relay token
docker compose up -d            # pulls the published images (ghcr.io/lmolinier/amana-*)
docker compose ps               # the three services must be "running" ("healthy")
```

Generate the relay token with `openssl rand -hex 24` and put it in `RELAY_TOKEN`. **Without a
token, anyone on the Internet could use your relay**: the service refuses to start without one.

On first start, Caddy obtains the certificates (the domain names must already point to the
server); the relay waits for its own (up to 3 minutes), then starts. Check:

```sh
curl https://rendezvous.example.org/healthz          # -> ok
curl -i https://relay.example.org:8443/relay         # -> refused (401/403): no token
```

## Configuring the nodes

On **each member's** NAS:

```sh
echo -n 'the-relay-token' > ~/.amana-relay-token && chmod 600 ~/.amana-relay-token

amanad run \
  --rendezvous https://rendezvous.example.org \
  --relay https://relay.example.org:8443 \
  --relay-quic-port 7842 \
  --relay-token-file ~/.amana-relay-token
```

(With a Let's Encrypt certificate, nothing else is needed. For a relay with a self-signed
certificate or one from a private authority, add `--relay-ca /path/ca.pem`.)

Then, to add a peer without exchanging a ticket: `amana net add --member <member's identity>`
(their public key, or their `amana-member:...` token, which `amana whoami` prints).

The relay token is shared like a family password: through a trusted channel, never in a
repository or a public message.

## One name for the relay and the web interface

To serve the relay and the web interface of a node under the same name, with the proxy
terminating TLS: [Caddyfile.one-name](Caddyfile.one-name), or [nginx.one-name.conf](nginx.one-name.conf) for nginx (the relay's `/relay`, `/ping` and
`/generate_204`, the rest to `amanad --web 127.0.0.1:7680`) and
[relay-behind-proxy.toml](relay-behind-proxy.toml) (the relay in plain HTTP, no UDP port). Only
443/tcp (and 80/tcp for the certificate) are open for them; the nodes' own UDP port (7653) stays
forwarded for the directory. Clients use `https://amana.example.org` as the relay URL: no port, no
`--relay-ca`, no `--relay-quic-port`.

With nginx, keep `proxy_set_header Host $host` on the web interface (it refuses a request whose
`Origin` differs from `Host`), `X-Forwarded-Proto` (the session cookie is `Secure`) and
`X-Forwarded-For $proxy_add_x_forwarded_for` (the limits on failed sign-ins and enrollment codes
are per client address: without it they would apply to the proxy's address, that is to everybody;
the web interface reads the header only from a proxy on the same machine, and takes the last
address, the one the proxy added). The relay
and `--web` ports (8081, 7680) must not be reachable from the Internet. Check with
`curl -i https://amana.example.org/ping` (200).

## Private server (recommended)

By default, any holder of a key can register (with quotas). To restrict the directory to your
community, create `deploy/allow.txt` with **one member public key per line** (`amana whoami`
prints it; `#` for comments), then uncomment the line `./allow.txt:/config/allow.txt:ro` in
`compose.yaml` and rerun `docker compose up -d`. Adding a member = adding a line and running
`docker compose restart rendezvous`.

## Operations

- **Update:** `docker compose pull && docker compose up -d` (set `AMANA_VERSION` in `.env` to
  pin a release, e.g. `0.3.0`; the default follows `latest`). To build from your checkout instead
  of pulling: `git pull && docker compose up -d --build`.
- **Images:** `ghcr.io/lmolinier/amana-rendezvous` and `ghcr.io/lmolinier/amana-relay`, for
  linux/amd64 and linux/arm64, published by the `Images` workflow on every release tag.
- **Backup:** pointless in practice. The database only holds routes that expire in 15 minutes: if
  it is lost, each node republishes within 5 minutes. Only the certificates (volume `caddy-data`)
  are worth keeping, to avoid asking Let's Encrypt again (rate limits).
- **Logs:** `docker compose logs -f rendezvous relay caddy`.
- **Certificate renewal:** automatic. Caddy renews, the relay rereads the file (checked every few
  minutes); no restart.
- **If the server goes down:** nothing breaks. Nodes keep their connections and tickets; only
  discovery by identity and the relay fallback are unavailable until it comes back.

## What this server sees

The IP addresses of the nodes that connect to it, which members query each other, and how often;
for the relay, **end-to-end encrypted** traffic (volumes and timing, not the content). It does not
record client addresses (rate limiting is in memory). If you host it with a third party (a VPS),
that third party can see the same network metadata.

## Deployment security

- The rendezvous service is **not** published directly to the Internet: only Caddy talks to it,
  on Docker's internal network. This is what makes `--trust-proxy` safe (the service trusts the
  address Caddy gives it). **Do not publish its port 8080.**
- The containers run unprivileged (`cap_drop: ALL`, `no-new-privileges`), the service with a
  read-only file system (except `/data`).
- The relay has access to Caddy's certificates as **read-only** only.

## Testing the recipe without a domain or Internet

`deploy/test/` contains a complete local test: same images, shifted ports, certificates from a
Caddy internal authority. A single script runs it:

```sh
deploy/test/e2e.sh        # Docker and Rust required; ~2 minutes once the images are built
```

It builds and starts the stack, then checks:

- the rendezvous service over **HTTPS through Caddy**, and that an invalid request is refused;
- that the **per-address limit** applies even if a client spoofs `X-Forwarded-For` (Caddy adds the
  real address, which the service alone trusts);
- that the **service's internal port is not published** on the host;
- with **real clients** (`crates/net/tests/relay_deployed.rs`): the relay, whose certificate comes
  from Caddy, accepts the right token and relays a 2 MiB transfer, and refuses a wrong token as
  well as a missing token.

What this test **does not prove**: obtaining a real Let's Encrypt certificate (a real domain name
and Internet are needed), nor real NAT hole punching (everything is on the same machine).
`--relay-ca` (see "Configuring the nodes") is useful only for this kind of test or for a private authority.

## Limits

- A single server: no high availability (the service restarts quickly and holds no precious
  state, so this is rarely a problem).
- Certificates come from Let's Encrypt via Caddy: the server must be reachable from the Internet
  on ports 80 and 443 at least on first start and at renewals.
- The relay requires a token shared by all members (no per-member token).

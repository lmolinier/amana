# Bootstrap list

`nodes.json` is the hand-edited source: the always-on **directory nodes** (`<device id>@<host>:<port>`: the
`Device` of `amana net info` on a node started with `--serve-directory`, and its public DNS name
and UDP port, looked up again by every node each day; an `amana-peer:` ticket works too, but
fixes IP addresses) and the **relays** a new node
starts from. The CI signs it (`.github/workflows/bootstrap.yml`) into `list.json`, which nodes
fetch (`amanad --bootstrap-url`, default: this file on `main`) and verify against the public key
compiled into the binary (`PINNED_KEY` in `crates/bootstrap/src/lib.rs`).

```json
{
  "directory_nodes": ["<device id, 64 hexadecimal characters>@directory.example.org:7653"],
  "relays": [
    { "url": "https://relay.example.org", "kind": "community" },
    { "url": "https://relay.public.example", "kind": "public" }
  ]
}
```

`community` relays are run by the Amana community and preferred; `public` ones are third parties'
services, a last resort. A node must not trust the list for anything but **hints**: trust in a peer
comes from the communities, and the connection authenticates it.

## The signing key

Generated once with `cargo run -p amana-bootstrap -- keygen`. The **secret** goes in the
repository secret `BOOTSTRAP_SIGNING_KEY` (and nowhere else); the **public** key is `PINNED_KEY`.
To rotate it, ship a release with the new `PINNED_KEY` first, then switch the secret: nodes that
have not updated yet refuse lists signed by the new key and keep their cached one until it
expires (60 days).

A list is refused if its signature is wrong, if it has expired, or if its serial is lower than
the one a node already holds (rollback). `amana-bootstrap verify bootstrap/list.json` checks a
file by hand.

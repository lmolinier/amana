# NAT traversal relay: the official `iroh-relay` server (open source), version pinned to the
# one Amana uses.
FROM rust:1-bookworm AS build
RUN cargo install iroh-relay --version 1.5.0 --locked --features server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10002 --no-create-home relay
COPY --from=build /usr/local/cargo/bin/iroh-relay /usr/local/bin/iroh-relay
COPY deploy/relay-entrypoint.sh /usr/local/bin/entrypoint.sh
USER relay
EXPOSE 8443/tcp 7842/udp
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]

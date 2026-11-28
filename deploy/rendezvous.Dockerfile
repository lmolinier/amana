# Service de rendez-vous d'Amana. Contexte de construction: la racine du dépôt.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p amana-rendezvous-server

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --no-create-home amana \
 && mkdir /data /config && chown amana /data
COPY --from=build /src/target/release/rendezvous /usr/local/bin/rendezvous
COPY deploy/rendezvous-entrypoint.sh /usr/local/bin/entrypoint.sh
USER amana
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s \
  CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/8080 && printf "GET /healthz HTTP/1.0\r\n\r\n" >&3 && grep -q ok <&3'
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]

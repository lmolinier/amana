# Amana node: the daemon (`amanad`) and the command line (`amana`, for `docker exec`).
# Build context: the repository root.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p amana

FROM debian:bookworm-slim
# ffmpeg makes the thumbnails of videos, and of HEIC, AVIF and TIFF pictures when its version is
# recent enough (see docs/plugins.md).
RUN apt-get update \
 && apt-get install -y --no-install-recommends ffmpeg \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10003 --no-create-home amana \
 && mkdir /data && chown amana /data
COPY --from=build /src/target/release/amana /src/target/release/amanad /usr/local/bin/
# The node's data, and its passphrase as a (Docker) secret: see deploy/daemon/compose.yaml.
ENV AMANA_DATA_DIR=/data \
    AMANAD_PASSPHRASE_FILE=/run/secrets/amana_passphrase
USER amana
VOLUME /data
EXPOSE 7653/udp
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s CMD ["amana", "status"]
ENTRYPOINT ["amanad"]
CMD ["run"]

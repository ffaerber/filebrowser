# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS build
WORKDIR /src

# Build dependencies alone first so this layer is cached until Cargo.toml or
# Cargo.lock change.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src frontend \
 && echo 'fn main() {}' > src/main.rs \
 && touch src/lib.rs \
 && cargo build --release --locked \
 && rm -rf src frontend

COPY src ./src
COPY frontend ./frontend
# COPY keeps the files' old timestamps; make sure cargo rebuilds our crate.
RUN touch src/main.rs src/lib.rs \
 && cargo build --release --locked \
 && mkdir -p /out/data /out/srv \
 && cp target/release/filebrowser /out/

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/filebrowser /usr/local/bin/filebrowser
# Owned by the nonroot user (65532) so fresh named volumes are writable.
COPY --from=build --chown=65532:65532 /out/data /data
COPY --from=build --chown=65532:65532 /out/srv /srv

ENV FB_ROOT=/srv \
    FB_DATABASE=/data/filebrowser.json \
    FB_ADDRESS=0.0.0.0 \
    FB_PORT=8080
VOLUME ["/srv", "/data"]
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/filebrowser", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/filebrowser"]

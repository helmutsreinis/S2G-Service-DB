FROM node:22-bookworm-slim AS console
WORKDIR /ui
COPY ui/management/package*.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY ui/management/ ./
RUN npm run build

FROM rust:1.100.1-bookworm AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY src/ src/
COPY benches/ benches/
COPY --from=console /ui/dist/ ui/management/dist/
COPY ui/management/index.html ui/management/style.css ui/management/
RUN cargo build --locked --release --features ui --bin pulsedb --bin pulsedb-cli

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && install -d -o 10001 -g 10001 -m 0700 /var/lib/pulsedb
COPY --from=build /build/target/release/pulsedb /build/target/release/pulsedb-cli /usr/local/bin/
USER 10001:10001
WORKDIR /var/lib/pulsedb
VOLUME ["/var/lib/pulsedb"]
STOPSIGNAL SIGINT
HEALTHCHECK --interval=10s --timeout=3s --start-period=15s CMD curl --fail --silent http://127.0.0.1:8080/health || exit 1
ENTRYPOINT ["pulsedb"]
CMD ["serve", "store", "7580", "8080"]

# syntax=docker/dockerfile:1

FROM node:22-alpine AS web-builder
WORKDIR /app/web
RUN corepack enable
COPY web/package.json web/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY web/ ./
RUN pnpm build

FROM rust:bookworm AS rust-builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
COPY --from=web-builder /app/web/dist ./web/dist
RUN cargo build --release --locked --bin shlink-rs

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --shell /usr/sbin/nologin shlink
WORKDIR /home/shlink
COPY --from=rust-builder /app/target/release/shlink-rs /usr/local/bin/shlink-rs
RUN mkdir -p /home/shlink/data && chown -R shlink:shlink /home/shlink
USER shlink
EXPOSE 8080
ENV HOST=0.0.0.0 PORT=8080
ENTRYPOINT ["/usr/local/bin/shlink-rs"]
CMD ["serve"]

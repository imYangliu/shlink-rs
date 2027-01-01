# syntax=docker/dockerfile:1

FROM rust:bookworm AS rust-builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
ARG CARGO_FEATURES=""
RUN if [ -n "$CARGO_FEATURES" ]; then \
      cargo build --release --locked --bin shlink-rs --features "$CARGO_FEATURES"; \
    else \
      cargo build --release --locked --bin shlink-rs; \
    fi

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

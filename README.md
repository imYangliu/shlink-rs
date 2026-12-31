# Shlink-RS

**English** | [简体中文](./README.zh-CN.md)

A Rust reimplementation of [Shlink](https://github.com/shlinkio/shlink) featuring:

- **Shlink REST API v1/v2/v3** targeting the official `shlink-web-client`
- **Embedded lightweight Admin Web UI** (`web/`, bundled into the single binary at `/admin`)
- **All 5 Shlink database engines**: SQLite, PostgreSQL, MySQL, MariaDB (via `sqlx`), and MSSQL (via `tiberius` + `bb8`)
- **Single-binary CLI + HTTP server** (`shlink-rs`) with prebuilt Linux `x86_64` and `aarch64` (ARM64) releases

## Performance vs Official PHP Shlink

Measured head-to-head on the same **2 vCPU (`AMD EPYC-Genoa`) / 2 GiB RAM / Linux 6.12** host comparing `shlinkio/shlink:stable` (`v5.2.1`, RoadRunner default config) vs `shlink-rs` (`v0.1.0`, `--release`), using `oha` (2s warm-up + 10s run, 100% expected HTTP status codes, `AUTO_RESOLVE_TITLES=false`). See [BENCHMARKS.md](./BENCHMARKS.md) ([简体中文](./BENCHMARKS.zh-CN.md)) for full methodology, percentiles, and caveats.

| Benchmark | Official Shlink v5.2.1 (PHP) | Shlink-RS v0.1.0 (Rust) | Difference |
| :--- | ---: | ---: | ---: |
| **Cold Boot (PostgreSQL 16)** | 2,107 ms | **94 ms** | **22.4× faster** |
| **Idle Memory (PostgreSQL 16)** | 108.5 MiB | **2.17 MiB** | **50× less RAM** |
| **Peak Load Memory (PostgreSQL 16)** | 141.5 MiB | **8.98 MiB** | **15.8× less RAM** |
| **Docker Image Size** | 464 MB | **179 MB** (`38 MB` binary) | **2.6× smaller** |
| `GET /{code}` (302, PG16, tracking ON, c=64) | 42.1 req/s (p99 2,515 ms) | **370.8 req/s (p99 259 ms)** | **8.8× RPS** · 9.7× lower p99 |
| `GET /{code}` (302, PG16, `DISABLE_TRACKING=true`, c=64) | 51.3 req/s (p99 1,877 ms) | **1,013.5 req/s (p99 105 ms)** | **19.8× RPS** · 17.9× lower p99 |
| `GET /rest/v3/short-urls` (PG16, 100 rows, c=32) | 26.8 req/s (p99 2,272 ms) | **649.9 req/s (p99 93 ms)** | **24.2× RPS** · 24.4× lower p99 |
| `POST /rest/v3/short-urls` (PG16, c=16) | 45.7 req/s (p99 722 ms) | **1,071.9 req/s (p99 38 ms)** | **23.5× RPS** · 18.9× lower p99 |
| `GET /rest/health` (PG16, c=64) | 84.9 req/s (p99 1,079 ms) | **5,701.9 req/s (p99 22 ms)** | **67.2× RPS** · 48.7× lower p99 |
| `GET /{code}` (302, SQLite, `DISABLE_TRACKING=true`, c=64) | 315.1 req/s (p99 585 ms) | **2,632.1 req/s (p99 54 ms)** | **8.4× RPS** · 10.9× lower p99 |
| `GET /rest/v3/short-urls` (SQLite, 100 rows, c=32) | 145.8 req/s (p99 694 ms) | **1,097.9 req/s (p99 62 ms)** | **7.5× RPS** · 11.2× lower p99 |

## Quick Start (Prebuilt Linux Releases / Docker)

### Prebuilt Linux Binaries (`x86_64` & `aarch64`)

Download the archive for your architecture from [GitHub Releases](https://github.com/imYangliu/shlink-rs/releases):

- `shlink-rs-<version>-linux-x86_64.tar.gz` (x64 / amd64, glibc 2.36+)
- `shlink-rs-<version>-linux-aarch64.tar.gz` (ARM64 / aarch64, glibc 2.36+)

```bash
tar -xzf shlink-rs-v0.1.0-linux-x86_64.tar.gz
./shlink-rs db:migrate
./shlink-rs api-key:generate
./shlink-rs serve
```

### Multi-arch Docker (`linux/amd64` & `linux/arm64`)

```bash
docker run -d --name shlink-rs \
  -p 8080:8080 \
  -e DEFAULT_DOMAIN=localhost:8080 \
  -e IS_HTTPS_ENABLED=false \
  -e INITIAL_API_KEY=your-secret-api-key \
  ghcr.io/imyangliu/shlink-rs:latest
```

Then visit:
- Health check: `http://127.0.0.1:8080/rest/health`
- Embedded Admin UI: `http://127.0.0.1:8080/admin`

## Workspace Layout

- `crates/shlink-core` — Domain models, configuration, short-code generation, redirect rules, GeoLite2, QR codes
- `crates/shlink-db` — Multi-dialect SQL (`sea-query`) + 5-database pool (`sqlx` + `tiberius`) + migrations & repositories
- `crates/shlink-integrations` — Redis, Mercure, RabbitMQ, Matomo, Webhooks, URL importers
- `crates/shlink-rest` — Axum HTTP server, Shlink v1/v2/v3 REST API, redirect/track handlers, embedded Web UI
- `crates/shlink-cli` — `clap` CLI mirroring Shlink's `bin/cli`
- `crates/shlink-server` — Single binary entrypoint (`shlink-rs`)
- `web/` — React + Vite + TypeScript embedded admin UI

## Local Development (macOS / Linux without Docker)

Use Rust 1.95 or newer. Rebuild the web bundle before compiling the server.

```bash
cp .env.example .env
pnpm --dir web install
pnpm --dir web build
cargo test --workspace
cargo run --bin shlink-rs -- serve
```

## Remote Dev Machine Testing (All 5 Databases + Integrations)

On a remote Linux machine with Docker + Rust installed:

```bash
REMOTE_HOST=<your-ssh-alias> REMOTE_DIR=~/shlink-rs ./scripts/sync-and-test.sh
```

The sync script copies build inputs and the built UI. It leaves remote-only files in place and excludes local environment files. Use a dedicated test directory. On the Docker host, the equivalent test command after bootstrap is:

```bash
SHLINK_E2E_ALL_DBS=1 SHLINK_TEST_DB_HOST=127.0.0.1 \
SHLINK_E2E_INTEGRATIONS=1 INTEGRATIONS_HOST=127.0.0.1 cargo test --workspace
```

The matrix uses the Compose ports unless overridden by `SHLINK_TEST_POSTGRES_URL`, `SHLINK_TEST_MYSQL_URL`, `SHLINK_TEST_MARIADB_URL` or `SHLINK_TEST_MSSQL_URL`. Supply test-only accounts with permission to create and drop databases. The URL path is ignored. Each network driver creates a private `shlink_e2e_<uuid>` database and drops it after successful assertions. Failed runs can leave that specific database for diagnosis. The integration flag requires a nonempty `INTEGRATIONS_HOST`. Local defaults exercise SQLite and mocks.

Run `cargo build --bin shlink-rs` followed by `node scripts/admin-browser.cjs` with the Playwright Node package and Chromium available to test the embedded React login, session, redirect-rule error, QR, and logout flows. This starts a loopback server with a temporary in-memory database.

## Upgrade and Operational Notes

- Rotate previously seeded keys. Startup migration redacts historical key names that exactly match their own credential hash. It cannot revoke leaked copies. Remove `INITIAL_API_KEY` after provisioning. The admin UI clears its legacy saved credentials and keeps profiles in memory until logout or reload.
- Migration `0003_import_visits` stores a fingerprint for each newly imported visit. Older imports lack checkpoints. Replaying pre-upgrade exports can duplicate historical data. Preserve a backup and compare import totals before switching over. Imports require dated visits.
- Use `DB_USE_ENCRYPTION=true` for verified database TLS and optionally supply a PEM path in `DB_TLS_CA`. The local Compose fixtures use unverified development connections.
- Forwarded authority, scheme and client IP require a trusted socket peer. Set `TRUSTED_PROXIES` to a comma-separated address/CIDR list or a fixed positive proxy count. Only use counts behind a fixed, isolated proxy chain. Have the edge proxy overwrite untrusted forwarding headers.
- Automatic HTML title requests are limited to public HTTP(S) destinations and check each redirect. Apply outbound network controls as defense in depth.
- Final short codes must fit 255 UTF-16 units and avoid reserved resource paths. Resolve pre-existing case collisions before enabling loose mode. Rename ambiguous legacy paths before managing them via REST.
- The API follows PHP commit `010f4595f4ea` for URL-form problem types and omitted `findIfExists` filters. Mercure returns both `token` and `jwt`. Updates are private. Restricted keys receive the feature-unavailable 501 response because global feeds cannot enforce their scope. Rotate the hub signing secret to invalidate previously issued wildcard tokens before enabling restricted accounts.
- `CORS_ALLOW_ORIGIN=<origin>` reflects origins. Use an explicit list for known clients or `<authority_whitelist>` for registered authorities. Redis Sentinel settings are rejected. Use direct Redis servers.
- Notification delivery is best effort. The server bounds concurrent dispatches at 128 and logs drops or timeouts. Graceful shutdown waits up to 31 seconds for dispatch. A durable delivery guarantee requires additional infrastructure.

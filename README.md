# Shlink-RS

[![CI](https://img.shields.io/github/actions/workflow/status/imYangliu/shlink-rs/ci.yml?branch=main&logo=github&label=CI&style=flat-square)](https://github.com/imYangliu/shlink-rs/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/imYangliu/shlink-rs?logo=github&style=flat-square)](https://github.com/imYangliu/shlink-rs/releases/latest)
[![Docker](https://img.shields.io/badge/GHCR-linux%2Famd64%20%7C%20arm64-2496ED?style=flat-square&logo=docker&logoColor=white)](https://github.com/imYangliu/shlink-rs/pkgs/container/shlink-rs)
[![Rust](https://img.shields.io/badge/Rust-1.95%2B%20(2024)-000000?style=flat-square&logo=rust)](./Cargo.toml)
[![License](https://img.shields.io/github/license/imYangliu/shlink-rs?style=flat-square)](./LICENSE)

**English** | [简体中文](./README.zh-CN.md)

**Shlink-RS** is a high-performance, ultra-low-footprint Rust reimplementation of [Shlink](https://github.com/shlinkio/shlink), the self-hosted URL shortener. It ships as a **decoupled ~38 MB binary** combining a drop-in Shlink REST API (`v1`/`v2`/`v3`) server and a 34-command CLI across all 5 Shlink database engines, paired with a standalone Geist-themed **Admin Web UI** (`shlink-rs-web-<tag>.tar.gz`, also mountable via `WEB_UI_DIR` or optionally embedded via `--features shlink-server/embedded-ui`) — idling at **~2–4 MiB RAM**.

## Table of Contents

- [Features](#features)
- [Benchmarks](#benchmarks)
- [Quick Start](#quick-start)
  - [Docker](#docker)
  - [Docker Compose (SQLite Production)](#docker-compose-sqlite-production)
  - [Docker Compose](#docker-compose)
  - [Prebuilt Linux Binaries](#prebuilt-linux-binaries)
  - [Build from Source](#build-from-source)
  - [Migrate from PHP Shlink](#migrate-from-php-shlink)
- [Usage](#usage)
  - [Admin Web UI (Decoupled by Default)](#admin-web-ui-decoupled-by-default)
  - [Official Shlink Web Client and REST API](#official-shlink-web-client-and-rest-api)
  - [Public Endpoints](#public-endpoints)
  - [CLI Commands](#cli-commands)
- [Configuration](#configuration)
- [Project Structure](#project-structure)
- [Development](#development)
- [Production and Upgrade Notes](#production-and-upgrade-notes)
- [License](#license)

## Features

- **Drop-in Shlink REST API (`v1` / `v2` / `v3`)**: Compatible with the official [Shlink Web Client](https://app.shlink.io) and existing Shlink SDKs and automations, including RFC 7807 Problem Details errors and role-scoped API keys (`AUTHORED_SHORT_URLS`, `DOMAIN_SPECIFIC`, `NO_ORPHAN_VISITS`, expiration dates).
- **Decoupled Geist Admin Web UI (`shlink-rs-web`)**: Minimalist neutral React + TypeScript SPA with Light / Dark / System themes, code-split routes/modals, and zero API key persistence in `localStorage`. **Disabled and decoupled by default** so `/admin` stays off public short-link domains; deploy standalone on any private host, mount via `WEB_UI_DIR`, or opt into single-binary embedding with `--features shlink-server/embedded-ui`.
- **All 5 Shlink Database Engines**: SQLite (zero-config default with WAL mode), PostgreSQL, MySQL, MariaDB (`sqlx`), and Microsoft SQL Server / MSSQL (`tiberius` + `bb8`), with automatic schema migrations on server startup.
- **Rich Shortening & Routing**: Custom slugs, multi-segment slugs, path prefixes, `validSince` / `validUntil`, `maxVisits`, multi-domain hosting with per-domain not-found redirects (`base_url`, `regular_404`, `invalid_short_url`), 11 dynamic redirect condition types (`device`, `browser`, `language`, `query-param`, `any-value-query-param`, `valueless-query-param`, `ip-address`, `geolocation-country-code`, `geolocation-city-name`, `before-date`, `after-date`), built-in QR code generation (`PNG`, `SVG`, `WebP`), 1×1 GIF tracking pixel, dynamic `/robots.txt`, and SSRF-guarded HTML `<title>` auto-resolution.
- **Privacy-Aware Analytics & GeoIP**: Non-orphan and orphan visit tracking, MaxMind GeoLite2-City auto-download and IP geolocation (`visit:download-db` / `visit:locate`), IP anonymization (`ANONYMIZE_REMOTE_ADDR=true` by default), and granular tracking opt-outs.
- **Integrations and imports** include Redis Pub/Sub and GeoLite2 distributed locks, Mercure, RabbitMQ, Matomo and optionally HMAC-signed webhooks. Import Shlink via its live REST API or JSON. The `bitly`, `yourls` and `csv` adapters parse exports from files or URLs only. Kutt is unsupported.
- **Single-Binary CLI + Server**: 34 subcommands mirroring Shlink's `bin/cli`, plus `<KEY>_FILE` secret file support for every configuration variable.

## Benchmarks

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

## Quick Start

### Docker

Run a single multi-arch container (`linux/amd64` & `linux/arm64`) with a persistent SQLite volume:

```bash
docker run -d --name shlink-rs \
  -p 8080:8080 \
  -v shlink_data:/home/shlink/data \
  -e DEFAULT_DOMAIN=localhost:8080 \
  -e IS_HTTPS_ENABLED=false \
  -e INITIAL_API_KEY=replace-with-a-strong-api-key \
  ghcr.io/imyangliu/shlink-rs:latest
```

Once started:

- Health check: `http://localhost:8080/rest/health`
- Admin UI: disabled by default (see [Admin Web UI (Decoupled by Default)](#admin-web-ui-decoupled-by-default) to deploy `shlink-rs-web` separately or mount via `WEB_UI_DIR`)

`shlink-rs` automatically runs pending database migrations on startup and seeds `INITIAL_API_KEY` if no API keys exist yet. You can generate additional keys anytime with:

```bash
docker exec -it shlink-rs shlink-rs api-key:generate
```

### Docker Compose (SQLite Production)

For single-node production deployments, use the bundled [docker-compose.sqlite.yml](./docker-compose.sqlite.yml) — no separate database container required. SQLite is automatically tuned for production (`WAL` mode, `synchronous=NORMAL`, `temp_store=MEMORY`, 16 MiB cache, 128 MiB mmap, 15s `busy_timeout`, 64 MiB WAL size limit, composite visit indexes, and automatic `PRAGMA wal_checkpoint(TRUNCATE)` on graceful `SIGTERM` shutdown):

```bash
mkdir -p data && chown 1000:1000 data
SHLINK_DOMAIN=s.example.com docker compose -f docker-compose.sqlite.yml up -d
docker exec -it shlink-rs shlink-rs api-key:generate
```

### Docker Compose

Production-style deployment backed by PostgreSQL 16:

```yaml
services:
  postgres:
    image: postgres:16-alpine
    restart: unless-stopped
    environment:
      POSTGRES_USER: shlink
      POSTGRES_PASSWORD: change-me-strong-password
      POSTGRES_DB: shlink
    volumes:
      - postgres_data:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U shlink -d shlink"]
      interval: 5s
      timeout: 5s
      retries: 10

  shlink-rs:
    image: ghcr.io/imyangliu/shlink-rs:latest
    restart: unless-stopped
    depends_on:
      postgres:
        condition: service_healthy
    ports:
      - "8080:8080"
    environment:
      DEFAULT_DOMAIN: s.example.com
      IS_HTTPS_ENABLED: "true"
      DB_DRIVER: postgres
      DB_HOST: postgres
      DB_PORT: "5432"
      DB_USER: shlink
      DB_PASSWORD: change-me-strong-password
      DB_NAME: shlink
      INITIAL_API_KEY: replace-with-a-strong-api-key
      TRUSTED_PROXIES: 127.0.0.1,::1
    volumes:
      - shlink_data:/home/shlink/data

volumes:
  postgres_data:
  shlink_data:
```

### Prebuilt Linux Binaries

Download the archive for your architecture from [GitHub Releases](https://github.com/imYangliu/shlink-rs/releases):

- `shlink-rs-<version>-linux-x86_64.tar.gz` (x64 / amd64, glibc 2.36+)
- `shlink-rs-<version>-linux-aarch64.tar.gz` (ARM64 / aarch64, glibc 2.36+)

```bash
# Optional: verify checksum against SHA256SUMS.txt from the release
sha256sum -c --ignore-missing SHA256SUMS.txt

tar -xzf shlink-rs-v0.1.0-linux-x86_64.tar.gz
./shlink-rs db:migrate
./shlink-rs api-key:generate
./shlink-rs serve
```

> `shlink-rs serve` also applies pending migrations automatically on startup and seeds `INITIAL_API_KEY` if no API keys exist yet.

### Build from Source

**Prerequisites**: Rust `1.95+` (Edition 2024), Node.js `22+`, and `pnpm` `10+`.

Rebuild the embedded web bundle before compiling the server binary:

```bash
pnpm --dir web install --frozen-lockfile
# Default decoupled server binary (does not require Node.js or web/dist)
cargo build --release --locked --bin shlink-rs
./target/release/shlink-rs --help

# Optional: build standalone Web UI bundle
pnpm --dir web install --frozen-lockfile && pnpm --dir web build

# Optional: single-binary mode with Web UI embedded via rust-embed
cargo build --release --locked --bin shlink-rs --features shlink-server/embedded-ui
```

### Migrate from PHP Shlink

`shlink-rs` can migrate directly from a live PHP Shlink REST API (v3/v4/v5) into SQLite or any other supported database without exporting intermediate files:

```bash
# 1. Initialize schema
shlink-rs db:migrate

# 2. (Optional) Preserve existing API keys verbatim or via their SHA-256 hash
shlink-rs api-key:generate --name legacy-client --key "your-existing-api-key"
shlink-rs api-key:generate --name legacy-hashed --key-hash "<64-char-sha256-hex>"

# 3. Stream domains, short URLs (including crawlable/forwardQuery flags),
#    conditional redirect rules, short-URL visits, and orphan visits
shlink-rs short-url:import shlink \
  --url https://old-shlink.example.com \
  --api-key "old-admin-api-key" \
  --import-short-codes \
  --import-visits \
  --import-orphan-visits
```

The live importer paginates automatically, writes visits in chunked idempotent transactions (500 rows/tx) in chronological order, and skips already-imported records on re-run.

## Usage

### Admin Web UI (Decoupled by Default)

Starting in `v0.3.0`, the Admin Web UI is **decoupled from the `shlink-rs` binary and disabled by default** so `/admin` is not exposed on your public short-link domain. Choose any of three deployment modes:

1. **Standalone SPA (recommended)**: Download `shlink-rs-web-<tag>.tar.gz` from GitHub Releases (or build `web/dist` with `pnpm --dir web build`) and host it on a private domain, Nginx, Cloudflare Pages, or Vercel. Enter your **Server URL** (e.g., `https://s.example.com`) and `X-Api-Key` to connect cross-origin.
2. **External Static Directory (`WEB_UI_DIR`)**: Mount the extracted `web/dist` directory into your container/host and set `WEB_UI_DIR=/path/to/web/dist`. This serves the UI at `/admin` (or `<BASE_PATH>/admin`) and updates independently of the Rust binary. Toggle anytime with `WEB_UI_ENABLED=true|false`.
3. **Optional Single-Binary Mode (`--features shlink-server/embedded-ui`)**: Compile with `--features shlink-server/embedded-ui` and start with `WEB_UI_ENABLED=true` to bundle `web/dist` inside the binary.

Keys are held strictly in memory (never written to `localStorage`). Features include:

- **Overview**: Human/bot split KPIs, inline quick-shorten bar, recent short URLs, and top tags
- **Short URLs**: Search (`/` shortcut), filters, conditional redirect rules, and QR code preview/download
- **Visits**: High-density non-orphan/orphan analytics with top locations & requested paths
- **Tags & Domains**: Usage stats, rename/delete tags, and per-domain not-found redirects
- **API Keys & Server**: Session scope diagnostics, interactive CLI key builder (`--key` / `--key-hash`), health & Mercure status

### Official Shlink Web Client and REST API

Because `shlink-rs` implements the Shlink REST API (`v1`/`v2`/`v3`), you can also connect the official [Shlink Web Client](https://app.shlink.io) (or a self-hosted instance) directly to your server URL and API key.

```bash
# Check server health
curl http://localhost:8080/rest/health

# Create a short URL via REST API v3
curl -X POST http://localhost:8080/rest/v3/short-urls \
  -H "X-Api-Key: your-api-key" \
  -H "Content-Type: application/json" \
  -d '{"longUrl": "https://example.com", "tags": ["demo"]}'
```

### Public Endpoints

| Endpoint | Description |
| :--- | :--- |
| `GET /{shortCode}` | Redirect (`301`/`302`/`307`/`308`) with conditional rule evaluation, query forwarding, and visit tracking |
| `GET /{shortCode}/qr-code` | Render QR code (`size=50..1000`, `margin=0..50`, `format=png\|svg\|webp`, `errorCorrection=L\|M\|Q\|H`, `roundBlockSize`, `color`, `bgColor`) |
| `GET /{shortCode}/track` | Serve a 1×1 transparent GIF tracking pixel |
| `GET /robots.txt` | Dynamic crawler directives for crawlable short URLs |
| `GET /rest/health` | Health check (also mounted at `/rest/v{1,2,3}/health`) |

### CLI Commands

Run `shlink-rs --help` or `shlink-rs <command> --help` for full flags. Running `shlink-rs` with no subcommand starts the HTTP server (`serve`).

| Category | Commands |
| :--- | :--- |
| **Server & Database** | `serve`, `db:ping`, `db:create`, `db:migrate` |
| **API Keys** | `api-key:generate`, `api-key:initial`, `api-key:list`, `api-key:disable`, `api-key:rename`, `api-key:delete` |
| **Short URLs** | `short-url:create`, `short-url:edit`, `short-url:resolve`, `short-url:list`, `short-url:delete`, `short-url:delete-expired`, `short-url:visits`, `short-url:visits-delete`, `short-url:manage-rules`, `short-url:import` (`csv` \| `shlink` \| `bitly` \| `yourls`) |
| **Tags** | `tag:list`, `tag:rename`, `tag:delete`, `tag:visits` |
| **Domains** | `domain:list`, `domain:redirects`, `domain:visits` |
| **Visits & GeoIP** | `visit:orphan`, `visit:non-orphan`, `visit:orphan-delete`, `visit:download-db`, `visit:locate` |
| **Integrations & Config** | `integration:matomo:send-visits`, `env-var:read` |

## Configuration

`shlink-rs` loads configuration from environment variables (and a local `.env` file if present). **Every variable also supports a `<KEY>_FILE` secret file fallback** (e.g., `DB_PASSWORD_FILE=/run/secrets/db_password`, `INITIAL_API_KEY_FILE`, `GEOLITE_LICENSE_KEY_FILE`). See [.env.example](./.env.example) for a starter template.

### Server and Reverse Proxy

| Variable | Default | Description |
| :--- | :--- | :--- |
| `HOST` | `0.0.0.0` | Listen address |
| `PORT` | `8080` | Listen port |
| `DEFAULT_DOMAIN` | `localhost:<PORT>` | Default short URL authority |
| `IS_HTTPS_ENABLED` | `true` | Emit `https://` URLs by default |
| `BASE_PATH` | `""` | Optional URL path prefix (e.g. `/shlink`) |
| `WEB_UI_ENABLED` | `false` (`true` if `WEB_UI_DIR` is set) | Serve the Admin UI at `/admin` (legacy alias: `EMBEDDED_WEB_UI_ENABLED`) |
| `WEB_UI_DIR` | — | Path to a built `web/dist` static directory served at `/admin` |
| `INITIAL_API_KEY` | — | Seed an initial API key on startup if no keys exist |
| `TIMEZONE` | `UTC` | IANA zone for REST and CLI dates and date rules without offsets. Explicit offsets take precedence. Supply an offset for ambiguous or nonexistent local times at DST transitions. |
| `LOGS_FORMAT` | `console` | Log format (`console` or `json`) |
| `RUST_LOG` | `info,shlink_rs=debug,shlink_rest=debug` | Log level filter (`warn` for non-`serve` CLI commands) |
| `TRUSTED_PROXIES` | — | Trusted proxy IP/CIDR CSV list or fixed positive proxy hop count |

### Database

| Variable | Default | Description |
| :--- | :--- | :--- |
| `DB_DRIVER` | `sqlite` | Database engine (`sqlite`, `postgres`, `mysql`, `maria`, `mssql`) |
| `DB_NAME` | `data/shlink.sqlite` / `shlink` | File path for SQLite, or database name for network engines |
| `DB_HOST` | `127.0.0.1` | Database host (defaults to `DB_UNIX_SOCKET` when set) |
| `DB_PORT` | `5432` / `3306` / `1433` | Port by driver (unused for SQLite) |
| `DB_USER` | `postgres` / `root` / `sa` | Database username (empty for SQLite) |
| `DB_PASSWORD` | `""` | Database password |
| `DB_UNIX_SOCKET` | — | Optional Unix socket path |
| `DB_USE_ENCRYPTION` | `false` | Enable verified TLS for network database connections |
| `DB_TLS_CA` | — | Optional path to a custom PEM CA certificate |

### URL Shortener, Redirects and Deletion

| Variable | Default | Description |
| :--- | :--- | :--- |
| `DEFAULT_SHORT_CODES_LENGTH` | `5` | Generated short-code length (minimum `4`) |
| `SHORT_URL_MODE` | `strict` | Case matching mode (`strict` or `loose`) |
| `AUTO_RESOLVE_TITLES` | `true` | Fetch `<title>` from target HTML pages automatically |
| `MULTI_SEGMENT_SLUGS_ENABLED` | `false` | Allow slashes in custom slugs (alias: `MULTI_SEGMENT_CUSTOM_SLUGS_ENABLED`) |
| `SHORT_URL_TRAILING_SLASH` | `false` | Allow trailing slashes on short URLs (alias: `TRAILING_SLASH_ENABLED`) |
| `REDIRECT_EXTRA_PATH_MODE` | `default` | Extra path handling (`default`, `append`, `ignore`) |
| `REDIRECT_STATUS_CODE` | `302` | 301/302 accept GET and HEAD. 307/308 allow other methods too. Pixel, QR and robots.txt remain GET/HEAD only. |
| `REDIRECT_CACHE_LIFETIME` | `30` | Cache lifetime in seconds for redirects |
| `REDIRECT_CACHE_VISIBILITY` | `private` | Cache-Control visibility (`private` or `public`) |
| `DEFAULT_BASE_URL_REDIRECT` | — | Default redirect for `/` |
| `DEFAULT_REGULAR_404_REDIRECT` | — | Default redirect for regular 404 responses |
| `DEFAULT_INVALID_SHORT_URL_REDIRECT` | — | Default redirect for invalid short codes |
| `DELETE_SHORT_URL_THRESHOLD` | — | Off when unset. An integer blocks deletion at or above the threshold. Empty, `false`, `null`, `none` and `disabled` turn it off. |

### Tracking, GeoLite2, CORS and Robots

| Variable | Default | Description |
| :--- | :--- | :--- |
| `DISABLE_TRACKING` | `false` | Disable all visit tracking |
| `ANONYMIZE_REMOTE_ADDR` | `true` | Anonymize visitor IP addresses |
| `TRACK_ORPHAN_VISITS` | `true` | Track visits to base URL, invalid codes, and 404s |
| `DISABLE_TRACK_PARAM` | — | Query parameter name that disables tracking per request |
| `DISABLE_IP_TRACKING` | `false` | Do not persist visitor IP addresses |
| `DISABLE_REFERRER_TRACKING` | `false` | Do not persist HTTP `Referer` |
| `DISABLE_UA_TRACKING` | `false` | Do not persist `User-Agent` |
| `DISABLE_TRACKING_FROM` | — | CSV list of IPs/CIDRs/wildcards excluded from tracking |
| `GEOLOCATION_STRATEGIES` | `geolite2` | Ordered fallback, e.g. `cloudflare,geolite2`. CF headers require a trusted peer in `TRUSTED_PROXIES`. Unknown strategies fail startup. |
| `GEOLITE_LICENSE_KEY` | — | MaxMind license key for GeoLite2-City downloads |
| `GEOLITE_DB_PATH` | `data/GeoLite2-City.mmdb` | Path to local GeoLite2 `.mmdb` database |
| `SKIP_INITIAL_GEOLITE_DOWNLOAD` | `false` | Skip both startup and daily automatic downloads. |
| `CORS_ALLOW_ORIGIN` | `*` | `*`, `<origin>`, `<authority_whitelist>`, or CSV origins |
| `CORS_ALLOW_CREDENTIALS` | `false` | Emit `Access-Control-Allow-Credentials: true` |
| `CORS_MAX_AGE` | `3600` | Preflight cache duration in seconds |
| `ROBOTS_ALLOW_ALL_SHORT_URLS` | `false` | Allow crawling all short URLs in `/robots.txt` |
| `ROBOTS_USER_AGENTS` | `*` | CSV list of `User-agent` entries for `/robots.txt` |

### Integrations and Real-Time Updates

| Variable | Default | Description |
| :--- | :--- | :--- |
| `REDIS_SERVERS` | — | CSV list of direct Redis server URIs |
| `REDIS_SERVERS_USER` / `REDIS_SERVERS_PASSWORD` | — | Optional Redis credentials |
| `REDIS_PUB_SUB_ENABLED` | `false` | Enable Redis Pub/Sub real-time updates |
| `CACHE_NAMESPACE` | `Shlink` | Redis key prefix |
| `MERCURE_ENABLED` | `true` if hub URL set | Enable Mercure hub publishing |
| `MERCURE_PUBLIC_HUB_URL` | — | Public Mercure hub URL returned to clients |
| `MERCURE_INTERNAL_HUB_URL` | `MERCURE_PUBLIC_HUB_URL` | Internal hub URL used by server publisher |
| `MERCURE_JWT_SECRET` | — | Signing secret for Mercure JWTs |
| `MERCURE_VERSION` | `legacy` | Mercure payload format (`legacy` or `stable`) |
| `RABBITMQ_ENABLED` | `false` | Enable RabbitMQ publishing |
| `RABBITMQ_HOST` / `RABBITMQ_PORT` | `127.0.0.1` / `5672` | RabbitMQ broker host and port |
| `RABBITMQ_USER` / `RABBITMQ_PASSWORD` | `""` | RabbitMQ credentials |
| `RABBITMQ_VHOST` / `RABBITMQ_USE_SSL` | `/` / `false` | RabbitMQ virtual host and TLS toggle |
| `MATOMO_ENABLED` | `false` | Enable Matomo analytics integration |
| `MATOMO_BASE_URL` / `MATOMO_SITE_ID` / `MATOMO_API_TOKEN` | — | Matomo endpoint, site ID, and API token |
| `MATOMO_VISIT_TYPE_DIMENSION_ID` | — | Optional Matomo custom dimension ID for visit type |
| `MATOMO_IS_ORPHAN_DIMENSION_ID` | — | Optional Matomo custom dimension ID for orphan flag |
| `MATOMO_VISIT_DOMAIN_DIMENSION_ID` | — | Optional Matomo custom dimension ID for domain |
| `WEBHOOKS` | — | CSV URLs or JSON array (`[{"url":"...","secret":"..."}]`) |
| `REAL_TIME_UPDATES_TOPICS` | all 4 topics | CSV subset of `NEW_VISIT`, `NEW_SHORT_URL_VISIT`, `NEW_ORPHAN_VISIT`, `NEW_SHORT_URL` |

## Project Structure

- `crates/shlink-core` — Domain models, configuration, short-code generation, conditional redirect rules, user-agent and IP matching
- `crates/shlink-db` — Multi-dialect SQL (`sea-query`), 5-database connection pools (`sqlx` + `tiberius`/`bb8`), migrations, and repositories
- `crates/shlink-integrations` — GeoLite2 (`maxminddb`), QR rendering, HTML title resolver, Redis, Mercure, RabbitMQ, Matomo, Webhooks, and URL importers
- `crates/shlink-rest` — Axum HTTP router, Shlink `v1`/`v2`/`v3` REST handlers, public redirect/QR/pixel/robots endpoints, and `rust-embed` Web UI serving
- `crates/shlink-cli` — `clap` CLI implementing all 34 Shlink management subcommands
- `crates/shlink-server` — Single-binary entrypoint (`shlink-rs`)
- `crates/shlink-e2e` — Cross-database and external integration end-to-end test suite
- `web/` — Embedded React + Vite + TypeScript Admin Web UI

## Development

### Local Workflow (SQLite + Mock Integrations)

Requires Rust `1.95+`, Node.js `22+`, and `pnpm` `10+`:

```bash
cp .env.example .env
make web-install
make build
make test
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo run --bin shlink-rs -- serve
```

### Full 5-Database and Integrations E2E Suite

Start the test stack defined in `docker-compose.test.yml` and run the full matrix:

```bash
make db-up
SHLINK_E2E_ALL_DBS=1 SHLINK_TEST_DB_HOST=127.0.0.1 \
SHLINK_E2E_INTEGRATIONS=1 INTEGRATIONS_HOST=127.0.0.1 cargo test --workspace
make db-down
```

- Compose ports are used by default; override them with `SHLINK_TEST_POSTGRES_URL`, `SHLINK_TEST_MYSQL_URL`, `SHLINK_TEST_MARIADB_URL`, or `SHLINK_TEST_MSSQL_URL`.
- Supply test-only accounts allowed to create and drop databases. Each network driver creates an isolated `shlink_e2e_<uuid>` database and drops it after passing assertions (failed runs keep that database for inspection).
- `SHLINK_E2E_INTEGRATIONS=1` requires a non-empty `INTEGRATIONS_HOST`.
- For remote Docker hosts, use `REMOTE_HOST=<ssh-alias> REMOTE_DIR=~/shlink-rs ./scripts/sync-and-test.sh` (excludes local `.env` files).
- For browser smoke tests of the embedded Admin UI, build the binary (`cargo build --bin shlink-rs`) and run `node scripts/admin-browser.cjs` with Playwright and Chromium installed.

## Production and Upgrade Notes

- **Before upgrading** explicitly set `IS_HTTPS_ENABLED=false` for plain HTTP and `DELETE_SHORT_URL_THRESHOLD=15` to keep the previous deletion guard. A limit of `maxVisits=0` disables a link immediately. Set it to `null` to clear the limit.
- **Location and privacy** When GeoLite2 is selected, licensed and IP tracking is active, the server checks the database at startup and every 24 hours. Missing files and files modified over 30 days ago trigger a download, hot reload and backfill of unlocated visits. Disabling tracking or IP tracking also disables location-based routing. Have trusted proxies overwrite incoming CF headers. IPv6 defaults to /48 anonymization. Matomo receives only addresses processed by the tracking policy.
- **Compatibility** Custom domain ports are preserved. Reserved routes include `admin`, `rest` and `robots.txt`. Webhooks and `GET /{shortCode}/qr-code` remain available. Restricted keys receive `501 mercure-not-configured` on the Mercure info endpoint.
- **Messaging and caching** Direct Redis connections provide Pub/Sub and GeoLite2 distributed locking only. There is no general query cache, Sentinel or Cluster support. RabbitMQ uses durable direct exchanges and same-name queues with an empty routing key and raw JSON payloads. Migrate old fanout exchanges and update consumers expecting a wrapper before upgrading.
- **Repeat imports** Shlink imports replace rules on previously imported links, including clearing rules. Domain redirects fill empty destination fields only.

- **API Key Hygiene**: Rotate previously seeded/exposed keys and remove `INITIAL_API_KEY` after initial bootstrap. Startup migration redacts legacy key names that exactly match their own credential hash, but cannot revoke leaked copies. The embedded Admin UI clears legacy saved credentials and keeps profiles in memory only until logout or reload.
- **Database TLS**: Set `DB_USE_ENCRYPTION=true` for verified TLS on network database connections, and optionally supply a PEM CA certificate via `DB_TLS_CA`.
- **Reverse Proxy and `TRUSTED_PROXIES`**: Forwarded authority, scheme, and client IP headers are honored only when the socket peer matches `TRUSTED_PROXIES` (comma-separated IP/CIDR list, or a fixed positive proxy hop count behind an isolated proxy chain). Configure your edge proxy to overwrite untrusted forwarding headers.
- **SSRF and Outbound Network Controls**: Automatic HTML title fetching (`AUTO_RESOLVE_TITLES=true`) is restricted to public HTTP(S) destinations and re-validates every redirect hop. Apply outbound network egress rules as defense in depth.
- **Short-Code Constraints and Loose Mode**: Final short codes must fit within 255 UTF-16 code units and avoid reserved resource paths. Resolve pre-existing case collisions before enabling `SHORT_URL_MODE=loose`, and rename ambiguous legacy paths before managing them via REST.
- **Import Deduplication**: Migration `0003_import_visits` stores a fingerprint for each newly imported visit. Pre-upgrade imports lack checkpoints, so replaying older exports can duplicate historical visits; back up and compare totals before switching over. Imports require dated visits.
- **API Compatibility, Mercure, CORS and Redis**: Problem Details URL types and omitted `findIfExists` filters align with upstream PHP Shlink commit `010f4595f4ea`. Mercure returns both `token` and `jwt` with private updates, and returns `501` for restricted API keys because global feeds cannot enforce role scope (rotate the hub JWT secret before introducing restricted keys). `CORS_ALLOW_ORIGIN=<origin>` reflects request origins — use an explicit origin list or `<authority_whitelist>` when tighter control is required. Redis Sentinel is unsupported and explicitly rejected; connect directly to Redis servers.
- **Async Notification Backpressure**: Webhook, Mercure, RabbitMQ, and Matomo deliveries are best effort, bounded to 128 concurrent dispatches with drops/timeouts logged. Graceful shutdown waits up to 31 seconds to drain in-flight dispatches.

## License

Licensed under the [MIT License](./LICENSE).

Thanks to [Shlink](https://github.com/shlinkio/shlink) for the REST API specification and CLI design.

> This product includes GeoLite2 data created by MaxMind, available from [https://www.maxmind.com](https://www.maxmind.com)

# Benchmarks: Shlink-RS vs Official PHP Shlink

**English** | [简体中文](./BENCHMARKS.zh-CN.md)

This document reports reproducible, head-to-head benchmarks comparing **Shlink-RS v0.1.0** against the official **Shlink v5.2.1** Docker image (`shlinkio/shlink:stable`, running RoadRunner).

## Test Environment & Methodology

- **Host hardware**: 2 vCPU (`AMD EPYC-Genoa Processor`), 2.0 GiB RAM, `Linux 6.12.118+deb13-amd64` (typical 2C2G self-hosted VPS)
- **Subjects compared** (run sequentially one at a time so neither competes for CPU/RAM):
  - **Official Shlink**: `shlinkio/shlink:stable` (`v5.2.1`, RoadRunner default production config)
  - **Shlink-RS**: `v0.1.0` (`cargo build --release --locked --bin shlink-rs`, packaged on `debian:bookworm-slim`, `RUST_LOG=warn`)
- **Database engines**:
  - **PostgreSQL 16**: `postgres:16.3-alpine` running on an isolated Docker bridge network (`bench-net`), with separate freshly initialized databases (`bench_php` and `bench_rs`)
  - **SQLite**: Container-local SQLite database file for each server
- **Common settings**:
  - `IS_HTTPS_ENABLED=false`
  - `AUTO_RESOLVE_TITLES=false` (so `POST /rest/v3/short-urls` measures server/DB performance instead of outbound HTTP fetches)
  - `GEOLITE_LICENSE_KEY=""` (no MaxMind background downloads)
  - Dataset: 100 pre-seeded short URLs (`bench00` + `seed1`..`seed99`) before read/redirect tests
- **Load generator**: `ghcr.io/hatoo/oha:latest` running inside the same Docker bridge network (`--network bench-net`)
  - **Warm-up**: 2 seconds per scenario before recording
  - **Measurement window**: 10 seconds per scenario
  - **Success verification**: Every reported scenario achieved **100.00% expected HTTP status codes** (`302` for redirects, `200` for health/list/create) with **0 errors**.

---

## 1. Resource Footprint & Startup Time

| Metric | Official Shlink v5.2.1 (PHP / RoadRunner) | Shlink-RS v0.1.0 (Rust) | Improvement |
| :--- | ---: | ---: | ---: |
| **Docker Image Size** | 464 MB | **179 MB** (`38 MB` binary) | **2.6× smaller** (−61%) |
| **First Boot (Fresh PG16 Migration)** | 2,896 ms | **359 ms** | **8.1× faster** |
| **Cold Boot (Existing PG16 DB)** | 2,107 ms | **94 ms** | **22.4× faster** |
| **Idle Memory (PostgreSQL 16)** | 108.5 MiB | **2.17 MiB** | **50.0× less RAM** (−98%) |
| **Peak Load Memory (PostgreSQL 16)** | 141.5 MiB | **8.98 MiB** | **15.8× less RAM** (−94%) |
| **Idle Memory (SQLite)** | 136.7 MiB | **3.58 MiB** | **38.2× less RAM** (−97%) |
| **Peak Load Memory (SQLite)** | 143.2 MiB | **12.93 MiB** | **11.1× less RAM** (−91%) |

---

## 2. Throughput & Latency — PostgreSQL 16

| Workload | Concurrency | Official Shlink v5.2.1 (RPS / avg / p50 / p95 / p99) | Shlink-RS v0.1.0 (RPS / avg / p50 / p95 / p99) | Throughput | p99 Latency |
| :--- | :---: | :--- | :--- | ---: | ---: |
| `GET /rest/health` | 64 | 84.9 req/s · 784.4 / 770.2 / 1,052.9 / 1,079.1 ms | **5,701.9 req/s** · 11.2 / 10.7 / 16.2 / **22.2 ms** | **67.2×** | **48.7× lower** |
| `GET /{code}` (302, tracking ON) | 64 | 42.1 req/s · 1,656.6 / 1,621.2 / 2,188.6 / 2,515.2 ms | **370.8 req/s** · 173.8 / 167.5 / 235.7 / **259.3 ms** | **8.8×** | **9.7× lower** |
| `GET /{code}` (302, `DISABLE_TRACKING=true`) | 64 | 51.3 req/s · 1,335.7 / 1,238.5 / 1,823.8 / 1,876.9 ms | **1,013.5 req/s** · 63.3 / 60.7 / 87.8 / **104.9 ms** | **19.8×** | **17.9× lower** |
| `GET /rest/v3/short-urls?itemsPerPage=20` (100 rows) | 32 | 26.8 req/s · 1,276.3 / 1,211.8 / 1,950.9 / 2,272.2 ms | **649.9 req/s** · 49.3 / 46.9 / 69.8 / **93.3 ms** | **24.2×** | **24.4× lower** |
| `POST /rest/v3/short-urls` (`AUTO_RESOLVE_TITLES=false`) | 16 | 45.7 req/s · 356.3 / 340.9 / 531.5 / 721.9 ms | **1,071.9 req/s** · 14.9 / 13.9 / 23.8 / **38.3 ms** | **23.5×** | **18.9× lower** |

---

## 3. Throughput & Latency — SQLite

| Workload | Concurrency | Official Shlink v5.2.1 (RPS / avg / p50 / p95 / p99) | Shlink-RS v0.1.0 (RPS / avg / p50 / p95 / p99) | Throughput | p99 Latency |
| :--- | :---: | :--- | :--- | ---: | ---: |
| `GET /{code}` (302, `DISABLE_TRACKING=true`) | 64 | 315.1 req/s · 205.4 / 154.1 / 560.5 / 585.1 ms | **2,632.1 req/s** · 24.3 / 22.2 / 38.6 / **53.7 ms** | **8.4×** | **10.9× lower** |
| `GET /rest/v3/short-urls?itemsPerPage=20` (100 rows) | 32 | 145.8 req/s · 222.3 / 199.6 / 282.7 / 693.5 ms | **1,097.9 req/s** · 29.2 / 27.4 / 41.3 / **62.2 ms** | **7.5×** | **11.2× lower** |

---

## Notes & Caveats

1. **Out-of-the-box defaults**: Official Shlink was tested using its standard official container configuration on 2 vCPU (RoadRunner auto worker count, Doctrine ORM, no external PgBouncer or Redis cache layer). Tuning RoadRunner `WEB_WORKER_NUM` or adding PgBouncer/Redis can improve PHP Shlink's PostgreSQL throughput, though at proportionally higher per-worker memory usage.
2. **Why the PostgreSQL gap is larger than SQLite**: Under concurrent PostgreSQL load on 2 vCPU, Shlink-RS shares an async `sqlx` connection pool across Tokio tasks with minimal per-request overhead, whereas PHP RoadRunner workers incur higher per-request ORM and TCP database round-trip overhead. On SQLite (local file I/O, no network hops), both engines are faster, and Shlink-RS still leads by **7.5×–8.4×** throughput with **11× lower p99 latency** and **11×–38× lower memory**.
3. **Visit tracking under heavy write load**: On `GET /{code}` with tracking enabled against PostgreSQL (`370.8 req/s` vs `42.1 req/s`), throughput is dominated by transactional PostgreSQL visit writes (`visits` insert + `short_urls` counter update) on 2 vCPU; even there, Shlink-RS achieves **8.8× higher RPS** and **9.7× lower p99 latency**.
4. **No external HTTP / GeoIP overhead**: `AUTO_RESOLVE_TITLES=false` and empty GeoLite2 config were set identically for both servers so measurements isolate application + database performance.

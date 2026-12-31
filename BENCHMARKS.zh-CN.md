# 性能基准测试：Shlink-RS vs 官方 PHP 版 Shlink

[English](./BENCHMARKS.md) | **简体中文**

本文记录 **Shlink-RS v0.1.0** 与官方 **Shlink v5.2.1** Docker 镜像（`shlinkio/shlink:stable`，RoadRunner 生产模式）在完全相同硬件与配置条件下的可复现同口径性能对比。

## 测试环境与方法

- **宿主机配置**：2 vCPU（`AMD EPYC-Genoa Processor`）、2.0 GiB 内存、`Linux 6.12.118+deb13-amd64`（典型 2C2G 自托管 VPS）
- **对比对象**（严格分时独占运行，互不争抢 CPU / 内存）：
  - **官方 Shlink**：`shlinkio/shlink:stable`（`v5.2.1`，RoadRunner 官方默认生产配置）
  - **Shlink-RS**：`v0.1.0`（`cargo build --release --locked --bin shlink-rs`，打包于 `debian:bookworm-slim`，`RUST_LOG=warn`）
- **数据库引擎**：
  - **PostgreSQL 16**：同一独立 Docker 内网（`bench-net`）内的 `postgres:16.3-alpine`，分别使用全新空库 `bench_php` 与 `bench_rs`
  - **SQLite**：各自容器本地的 SQLite 数据库文件
- **统一配置**：
  - `IS_HTTPS_ENABLED=false`
  - `AUTO_RESOLVE_TITLES=false`（确保 `POST /rest/v3/short-urls` 测试的是服务端与数据库写入性能，而非外部网页抓取耗时）
  - `GEOLITE_LICENSE_KEY=""`（关闭后台 GeoLite2 下载干扰）
  - 预置数据：读取与重定向测试前均写入 100 条短链（`bench00` + `seed1`..`seed99`）
- **压测工具**：同一 Docker 内网内的 `ghcr.io/hatoo/oha:latest`（`--network bench-net`）
  - **预热时长**：每项场景先预热 2 秒
  - **统计时长**：每项场景连续压测 10 秒
  - **正确性校验**：下列全部结果均满足 **100.00% 预期 HTTP 状态码**（跳转为 `302`，健康检查/列表/创建为 `200`），**0 报错**。

---

## 1. 资源占用与启动耗时

| 指标 | 官方 Shlink v5.2.1 (PHP / RoadRunner) | Shlink-RS v0.1.0 (Rust) | 对比提升 |
| :--- | ---: | ---: | ---: |
| **Docker 镜像体积** | 464 MB | **179 MB**（单二进制 `38 MB`） | **小 2.6×**（−61%） |
| **首次启动（PostgreSQL 16 全量迁移）** | 2,896 ms | **359 ms** | **快 8.1×** |
| **冷启动（PostgreSQL 16 已有库）** | 2,107 ms | **94 ms** | **快 22.4×** |
| **空闲内存（PostgreSQL 16）** | 108.5 MiB | **2.17 MiB** | **省 50.0× 内存**（−98%） |
| **压测峰值内存（PostgreSQL 16）** | 141.5 MiB | **8.98 MiB** | **省 15.8× 内存**（−94%） |
| **空闲内存（SQLite）** | 136.7 MiB | **3.58 MiB** | **省 38.2× 内存**（−97%） |
| **压测峰值内存（SQLite）** | 143.2 MiB | **12.93 MiB** | **省 11.1× 内存**（−91%） |

---

## 2. 吞吐与延迟 — PostgreSQL 16

| 测试场景 | 并发 | 官方 Shlink v5.2.1（RPS / avg / p50 / p95 / p99） | Shlink-RS v0.1.0（RPS / avg / p50 / p95 / p99） | 吞吐倍率 | p99 延迟降幅 |
| :--- | :---: | :--- | :--- | ---: | ---: |
| `GET /rest/health` | 64 | 84.9 req/s · 784.4 / 770.2 / 1,052.9 / 1,079.1 ms | **5,701.9 req/s** · 11.2 / 10.7 / 16.2 / **22.2 ms** | **67.2×** | **降 48.7×** |
| `GET /{code}`（302，开启访问追踪） | 64 | 42.1 req/s · 1,656.6 / 1,621.2 / 2,188.6 / 2,515.2 ms | **370.8 req/s** · 173.8 / 167.5 / 235.7 / **259.3 ms** | **8.8×** | **降 9.7×** |
| `GET /{code}`（302，`DISABLE_TRACKING=true`） | 64 | 51.3 req/s · 1,335.7 / 1,238.5 / 1,823.8 / 1,876.9 ms | **1,013.5 req/s** · 63.3 / 60.7 / 87.8 / **104.9 ms** | **19.8×** | **降 17.9×** |
| `GET /rest/v3/short-urls?itemsPerPage=20`（100 条） | 32 | 26.8 req/s · 1,276.3 / 1,211.8 / 1,950.9 / 2,272.2 ms | **649.9 req/s** · 49.3 / 46.9 / 69.8 / **93.3 ms** | **24.2×** | **降 24.4×** |
| `POST /rest/v3/short-urls`（`AUTO_RESOLVE_TITLES=false`） | 16 | 45.7 req/s · 356.3 / 340.9 / 531.5 / 721.9 ms | **1,071.9 req/s** · 14.9 / 13.9 / 23.8 / **38.3 ms** | **23.5×** | **降 18.9×** |

---

## 3. 吞吐与延迟 — SQLite

| 测试场景 | 并发 | 官方 Shlink v5.2.1（RPS / avg / p50 / p95 / p99） | Shlink-RS v0.1.0（RPS / avg / p50 / p95 / p99） | 吞吐倍率 | p99 延迟降幅 |
| :--- | :---: | :--- | :--- | ---: | ---: |
| `GET /{code}`（302，`DISABLE_TRACKING=true`） | 64 | 315.1 req/s · 205.4 / 154.1 / 560.5 / 585.1 ms | **2,632.1 req/s** · 24.3 / 22.2 / 38.6 / **53.7 ms** | **8.4×** | **降 10.9×** |
| `GET /rest/v3/short-urls?itemsPerPage=20`（100 条） | 32 | 145.8 req/s · 222.3 / 199.6 / 282.7 / 693.5 ms | **1,097.9 req/s** · 29.2 / 27.4 / 41.3 / **62.2 ms** | **7.5×** | **降 11.2×** |

---

## 口径说明与客观备注

1. **开箱即用默认配置**：官方 Shlink 采用官方镜像在 2 vCPU 下的默认配置（RoadRunner 自动 worker 数 + Doctrine ORM，未额外部署 PgBouncer 或 Redis 缓存层）。调大 RoadRunner `WEB_WORKER_NUM` 或外挂 PgBouncer/Redis 可以提升 PHP 版在 PostgreSQL 下的吞吐，但同时会按 worker 数量线性增加内存占用。
2. **为什么 PostgreSQL 场景的差距比 SQLite 更大**：在 2 vCPU 并发访问 PostgreSQL 时，Shlink-RS 通过 Tokio 异步任务共享 `sqlx` 连接池，单请求额外开销极低；而 PHP RoadRunner worker 在每次请求上存在更高的 ORM 与 TCP 数据库往返开销。在 SQLite（本地文件 I/O，无网络跳数）下两者都会更快，Shlink-RS 依然保持 **7.5×–8.4×** 吞吐优势、**11× 更低 p99 延迟** 以及 **11×–38× 更低内存占用**。
3. **高并发写入访问记录场景**：开启追踪的 `GET /{code}` 在 PostgreSQL 下（`370.8 req/s` vs `42.1 req/s`）主要受 2 vCPU 上事务型访问写入（插入 `visits` + 更新 `short_urls` 计数）制约，即便如此 Shlink-RS 仍达到 **8.8× QPS** 与 **9.7× 更低 p99 延迟**。
4. **排除外部网络抖动**：双方均统一设置 `AUTO_RESOLVE_TITLES=false` 且未配置 GeoLite2，确保测得的是纯粹的短链服务端与数据库处理能力。

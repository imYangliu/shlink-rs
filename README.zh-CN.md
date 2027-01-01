# Shlink-RS

[![CI](https://img.shields.io/github/actions/workflow/status/imYangliu/shlink-rs/ci.yml?branch=main&logo=github&label=CI&style=flat-square)](https://github.com/imYangliu/shlink-rs/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/imYangliu/shlink-rs?logo=github&style=flat-square)](https://github.com/imYangliu/shlink-rs/releases/latest)
[![Docker](https://img.shields.io/badge/GHCR-linux%2Famd64%20%7C%20arm64-2496ED?style=flat-square&logo=docker&logoColor=white)](https://github.com/imYangliu/shlink-rs/pkgs/container/shlink-rs)
[![Rust](https://img.shields.io/badge/Rust-1.95%2B%20(2024)-000000?style=flat-square&logo=rust)](./Cargo.toml)
[![License](https://img.shields.io/github/license/imYangliu/shlink-rs?style=flat-square)](./LICENSE)

[English](./README.md) | **简体中文**

**Shlink-RS** 是自托管短链服务 [Shlink](https://github.com/shlinkio/shlink) 的高性能、超低占用 Rust 复刻实现。项目默认以**前后端解耦的 ~38 MB 二进制文件**交付，集成了兼容官方协议的 Shlink REST API（`v1`/`v2`/`v3`）与涵盖全部 5 种数据库的 34 个 CLI 子命令，并配套独立发布的 Geist 极简风**管理后台**（`shlink-rs-web-<tag>.tar.gz`，支持 `WEB_UI_DIR` 外置挂载或 `--features shlink-server/embedded-ui` 可选内嵌），空闲内存仅 **~2–4 MiB**。

## 目录

- [核心特性](#核心特性)
- [性能对比](#性能对比)
- [快速开始](#快速开始)
  - [Docker 部署](#docker-部署)
  - [Docker Compose SQLite 生产部署](#docker-compose-sqlite-生产部署)
  - [Docker Compose 生产部署](#docker-compose-生产部署)
  - [Linux 预编译二进制](#linux-预编译二进制)
  - [从源码构建](#从源码构建)
  - [从官方 PHP Shlink 平滑迁移](#从官方-php-shlink-平滑迁移)
- [使用指南](#使用指南)
  - [管理后台（默认解耦）](#管理后台默认解耦)
  - [官方 Web 客户端与 REST API](#官方-web-客户端与-rest-api)
  - [公开访问端点](#公开访问端点)
  - [CLI 命令行工具](#cli-命令行工具)
- [配置参考](#配置参考)
- [项目结构](#项目结构)
- [本地开发与测试](#本地开发与测试)
- [生产运维与升级说明](#生产运维与升级说明)
- [开源协议与致谢](#开源协议与致谢)

## 核心特性

- **无缝兼容 Shlink REST API（`v1` / `v2` / `v3`）**：可直接对接官方 [Shlink Web Client](https://app.shlink.io) 与现有 SDK/自动化脚本，完整支持 RFC 7807 Problem Details 错误响应与细粒度权限 API Key（`AUTHORED_SHORT_URLS`、`DOMAIN_SPECIFIC`、`NO_ORPHAN_VISITS` 及过期时间）。
- **默认解耦的 Geist 管理后台（`shlink-rs-web`）**：基于 React + TypeScript 构建的 Vercel / Geist 极简中性风 SPA，支持浅色 / 深色 / 跟随系统主题、路由与弹窗按需分包加载，API Key 仅保存在内存中。**默认与二进制拆分且关闭 `/admin`**，避免将管理入口暴露在公网短链域名下；可独立部署到私有域名，也可通过 `WEB_UI_DIR` 外置挂载，或通过 `--features shlink-server/embedded-ui` 编译为单二进制。
- **完整支持 5 种数据库**：SQLite（默认零配置，自动启用 WAL 模式）、PostgreSQL、MySQL、MariaDB（`sqlx`）与 Microsoft SQL Server / MSSQL（`tiberius` + `bb8`），服务启动时自动执行数据库迁移。
- **丰富的短链与路由能力**：自定义短码、多段路径短码、路径前缀、`validSince` / `validUntil`、`maxVisits`、多域名独立未命中跳转（`base_url`、`regular_404`、`invalid_short_url`）、11 种动态重定向条件（`device`、`browser`、`language`、`query-param`、`any-value-query-param`、`valueless-query-param`、`ip-address`、`geolocation-country-code`、`geolocation-city-name`、`before-date`、`after-date`）、内置二维码生成（`PNG`、`SVG`、`WebP`）、1×1 GIF 追踪像素、动态 `/robots.txt` 以及带 SSRF 防护的 HTML `<title>` 自动抓取。
- **隐私友好统计与 GeoIP**：区分正常访问与孤儿访问，支持 MaxMind GeoLite2-City 自动下载与 IP 定位（`visit:download-db` / `visit:locate`），默认开启 IP 匿名化（`ANONYMIZE_REMOTE_ADDR=true`）并提供细粒度追踪禁用选项。
- **生态集成与数据导入** 支持 Redis Pub/Sub 和 GeoLite2 分布式锁、Mercure、RabbitMQ、Matomo 及可选 HMAC 签名的 Webhooks。Shlink 可从在线 REST API 或 JSON 导入。`bitly`、`yourls`、`csv` 仅解析本地或 URL 提供的导出文件。暂不支持 Kutt。
- **单二进制 CLI + 服务一体**：内置 34 个对齐原版 `bin/cli` 的子命令，全部环境变量均支持 `<KEY>_FILE` 密钥文件回退机制。

## 性能对比

在完全相同的 **2 vCPU（`AMD EPYC-Genoa`）/ 2 GiB 内存 / Linux 6.12** 宿主机上分时独占实测，对比官方 `shlinkio/shlink:stable`（`v5.2.1`，RoadRunner 默认生产配置）与 `shlink-rs`（`v0.1.0`，`--release`），使用 `oha`（预热 2s + 压测 10s，所有场景均为 100% 预期状态码，`AUTO_RESOLVE_TITLES=false`）。完整测试方法、全部分位延迟与注意事项见 [BENCHMARKS.zh-CN.md](./BENCHMARKS.zh-CN.md)（[English](./BENCHMARKS.md)）。

| 测试项 | 官方 Shlink v5.2.1 (PHP) | Shlink-RS v0.1.0 (Rust) | 对比提升 |
| :--- | ---: | ---: | ---: |
| **冷启动（PostgreSQL 16，已有库）** | 2,107 ms | **94 ms** | **快 22.4×** |
| **空闲内存（PostgreSQL 16）** | 108.5 MiB | **2.17 MiB** | **省 50× 内存** |
| **压测峰值内存（PostgreSQL 16）** | 141.5 MiB | **8.98 MiB** | **省 15.8× 内存** |
| **Docker 镜像体积** | 464 MB | **179 MB**（单二进制 38 MB） | **小 2.6×** |
| `GET /{code}`（302，PG16，开启追踪，64 并发） | 42.1 req/s（p99 2,515 ms） | **370.8 req/s（p99 259 ms）** | **8.8× QPS** · p99 降 9.7× |
| `GET /{code}`（302，PG16，`DISABLE_TRACKING=true`，64 并发） | 51.3 req/s（p99 1,877 ms） | **1,013.5 req/s（p99 105 ms）** | **19.8× QPS** · p99 降 17.9× |
| `GET /rest/v3/short-urls`（PG16，100 条，32 并发） | 26.8 req/s（p99 2,272 ms） | **649.9 req/s（p99 93 ms）** | **24.2× QPS** · p99 降 24.4× |
| `POST /rest/v3/short-urls`（PG16，16 并发） | 45.7 req/s（p99 722 ms） | **1,071.9 req/s（p99 38 ms）** | **23.5× QPS** · p99 降 18.9× |
| `GET /rest/health`（PG16，64 并发） | 84.9 req/s（p99 1,079 ms） | **5,701.9 req/s（p99 22 ms）** | **67.2× QPS** · p99 降 48.7× |
| `GET /{code}`（302，SQLite，`DISABLE_TRACKING=true`，64 并发） | 315.1 req/s（p99 585 ms） | **2,632.1 req/s（p99 54 ms）** | **8.4× QPS** · p99 降 10.9× |
| `GET /rest/v3/short-urls`（SQLite，100 条，32 并发） | 145.8 req/s（p99 694 ms） | **1,097.9 req/s（p99 62 ms）** | **7.5× QPS** · p99 降 11.2× |

## 快速开始

### Docker 部署

使用多架构镜像（`linux/amd64` 与 `linux/arm64`）并挂载持久化 SQLite 数据卷即可启动：

```bash
docker run -d --name shlink-rs \
  -p 8080:8080 \
  -v shlink_data:/home/shlink/data \
  -e DEFAULT_DOMAIN=localhost:8080 \
  -e IS_HTTPS_ENABLED=false \
  -e INITIAL_API_KEY=replace-with-a-strong-api-key \
  ghcr.io/imyangliu/shlink-rs:latest
```

启动后访问：

- 健康检查：`http://localhost:8080/rest/health`
- 管理后台：默认关闭（见[管理后台（默认解耦）](#管理后台默认解耦)了解独立部署 `shlink-rs-web` 或通过 `WEB_UI_DIR` 挂载的方法）

`shlink-rs` 在启动时会自动执行待处理的数据库迁移，并在尚未存在任何 API Key 时自动初始化 `INITIAL_API_KEY`。之后可随时通过以下命令创建新密钥：

```bash
docker exec -it shlink-rs shlink-rs api-key:generate
```

### Docker Compose SQLite 生产部署

单机生产环境推荐直接使用内置的 [docker-compose.sqlite.yml](./docker-compose.sqlite.yml)，无需单独维护数据库容器。SQLite 启动时自动应用生产级调优（`WAL` 模式、`synchronous=NORMAL`、`temp_store=MEMORY`、16 MiB 页缓存、128 MiB mmap、15s `busy_timeout`、64 MiB WAL 体积上限、访问表复合索引，并在 `SIGTERM` 优雅停机时自动执行 `PRAGMA wal_checkpoint(TRUNCATE)`）：

```bash
mkdir -p data && chown 1000:1000 data
SHLINK_DOMAIN=s.example.com docker compose -f docker-compose.sqlite.yml up -d
docker exec -it shlink-rs shlink-rs api-key:generate
```

### Docker Compose 生产部署

搭配 PostgreSQL 16 的推荐部署配置：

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

### Linux 预编译二进制

从 [GitHub Releases](https://github.com/imYangliu/shlink-rs/releases) 下载对应架构的压缩包：

- `shlink-rs-<version>-linux-x86_64.tar.gz`（x64 / amd64，glibc 2.36+）
- `shlink-rs-<version>-linux-aarch64.tar.gz`（ARM64 / aarch64，glibc 2.36+）

```bash
# 可选：使用 Release 附带的 SHA256SUMS.txt 校验压缩包
sha256sum -c --ignore-missing SHA256SUMS.txt

tar -xzf shlink-rs-v0.1.0-linux-x86_64.tar.gz
./shlink-rs db:migrate
./shlink-rs api-key:generate
./shlink-rs serve
```

> 直接执行 `./shlink-rs serve` 同样会自动完成数据库迁移，并在无已有密钥时写入 `INITIAL_API_KEY`。

### 从源码构建

**环境要求**：Rust `1.95+`（Edition 2024）、Node.js `22+` 与 `pnpm` `10+`。

编译服务端前请先构建内置前端产物：

```bash
pnpm --dir web install --frozen-lockfile
# 默认前后端解耦构建（无需 Node.js 或 web/dist）
cargo build --release --locked --bin shlink-rs
./target/release/shlink-rs --help

# 可选：单独构建静态前端产物
pnpm --dir web install --frozen-lockfile && pnpm --dir web build

# 可选：通过 rust-embed 将前端打包进单个二进制
cargo build --release --locked --bin shlink-rs --features shlink-server/embedded-ui
```

### 从官方 PHP Shlink 平滑迁移

`shlink-rs` 支持直接通过旧版 PHP Shlink 的 REST API（v3/v4/v5）流式迁移到 SQLite 或任意其他受支持的数据库，无需手工导出中转 JSON 文件：

```bash
# 1. 初始化目标库表结构
shlink-rs db:migrate

# 2. （可选）原样导入既有 API Key 明文或 SHA-256 哈希
shlink-rs api-key:generate --name legacy-client --key "your-existing-api-key"
shlink-rs api-key:generate --name legacy-hashed --key-hash "<64-char-sha256-hex>"

# 3. 分页流式迁移域名跳转、短链（含 crawlable/forwardQuery 标志）、
#    条件重定向规则、短链访问与孤儿访问
shlink-rs short-url:import shlink \
  --url https://old-shlink.example.com \
  --api-key "old-admin-api-key" \
  --import-short-codes \
  --import-visits \
  --import-orphan-visits
```

实时迁移会自动分页拉取、按时间顺序以每 500 条一个事务批量幂等写入，支持安全重跑不重复。

## 使用指南

### 管理后台（默认解耦）

从 `v0.3.0` 起，管理后台默认**与 `shlink-rs` 二进制拆分且关闭 `/admin`**，防止公网短链域名暴露后台入口。支持三种灵活部署模式：

1. **独立静态前端（推荐）**：从 GitHub Releases 下载 `shlink-rs-web-<tag>.tar.gz`（或执行 `pnpm --dir web build` 生成 `web/dist`），部署到私有域名、Nginx、Cloudflare Pages 或 Vercel，登录时填入 **Server URL**（如 `https://s.example.com`）与 `X-Api-Key` 即可跨域管理。
2. **外置静态目录（`WEB_UI_DIR`）**：将解压后的 `web/dist` 挂载到宿主机/容器并设置 `WEB_UI_DIR=/path/to/web/dist`，无需重新编译 Rust 即可在 `/admin`（或 `<BASE_PATH>/admin`）提供管理后台，并可随时通过 `WEB_UI_ENABLED=true|false` 启停。
3. **可选单二进制内嵌（`--features shlink-server/embedded-ui`）**：编译时加上 `--features shlink-server/embedded-ui`，运行时设置 `WEB_UI_ENABLED=true` 即可启用单二进制内嵌模式。

所有 API Key 均仅保存在内存中（绝不写入 `localStorage`）。核心功能：

- **概览（Overview）**：人机流量占比 KPI、快捷创建短链栏、最近短链与热门标签
- **短链管理（Short URLs）**：支持 `/` 快捷键搜索、多维筛选、条件重定向规则与二维码预览/下载
- **访问分析（Visits）**：高密度正常/孤儿访问列表，附带当前页热门地区与请求路径汇总
- **标签与域名（Tags & Domains）**：标签用量统计、重命名/删除与多域名未命中跳转配置
- **API 密钥与服务（API Keys & Server）**：权限范围诊断、支持 `--key` / `--key-hash` 的交互式 CLI 命令生成器、健康状态与 Mercure 状态

### 官方 Web 客户端与 REST API

由于完整实现了 Shlink REST API（`v1`/`v2`/`v3`），你也可以直接使用官方 [Shlink Web Client](https://app.shlink.io)（或自托管版本），填入服务地址与 API Key 即可连接。

```bash
# 健康检查
curl http://localhost:8080/rest/health

# 通过 REST API v3 创建短链
curl -X POST http://localhost:8080/rest/v3/short-urls \
  -H "X-Api-Key: your-api-key" \
  -H "Content-Type: application/json" \
  -d '{"longUrl": "https://example.com", "tags": ["demo"]}'
```

### 公开访问端点

| 端点 | 说明 |
| :--- | :--- |
| `GET /{shortCode}` | 短链重定向（`301`/`302`/`307`/`308`），支持条件规则匹配、查询参数透传与访问追踪 |
| `GET /{shortCode}/qr-code` | 二维码生成（`size=50..1000`、`margin=0..50`、`format=png\|svg\|webp`、`errorCorrection=L\|M\|Q\|H`、`roundBlockSize`、`color`、`bgColor`） |
| `GET /{shortCode}/track` | 返回 1×1 透明 GIF 追踪像素 |
| `GET /robots.txt` | 根据允许抓取的短链动态生成爬虫规则 |
| `GET /rest/health` | 健康检查（同时挂载在 `/rest/v{1,2,3}/health`） |

### CLI 命令行工具

执行 `shlink-rs --help` 或 `shlink-rs <command> --help` 查看完整参数说明；不带子命令直接运行 `shlink-rs` 时默认启动 HTTP 服务（`serve`）。

| 分类 | 子命令 |
| :--- | :--- |
| **服务与数据库** | `serve`、`db:ping`、`db:create`、`db:migrate` |
| **API 密钥** | `api-key:generate`、`api-key:initial`、`api-key:list`、`api-key:disable`、`api-key:rename`、`api-key:delete` |
| **短链管理** | `short-url:create`、`short-url:edit`、`short-url:resolve`、`short-url:list`、`short-url:delete`、`short-url:delete-expired`、`short-url:visits`、`short-url:visits-delete`、`short-url:manage-rules`、`short-url:import`（`csv` \| `shlink` \| `bitly` \| `yourls`） |
| **标签管理** | `tag:list`、`tag:rename`、`tag:delete`、`tag:visits` |
| **域名管理** | `domain:list`、`domain:redirects`、`domain:visits` |
| **访问与 GeoIP** | `visit:orphan`、`visit:non-orphan`、`visit:orphan-delete`、`visit:download-db`、`visit:locate` |
| **集成与配置** | `integration:matomo:send-visits`、`env-var:read` |

## 配置参考

`shlink-rs` 从环境变量（以及当前目录 `.env` 文件，如存在）加载配置。**所有变量均支持 `<KEY>_FILE` 密钥文件回退**（例如 `DB_PASSWORD_FILE=/run/secrets/db_password`、`INITIAL_API_KEY_FILE`、`GEOLITE_LICENSE_KEY_FILE`）。完整模板见 [.env.example](./.env.example)。

### 服务与反向代理

| 变量 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `HOST` | `0.0.0.0` | 监听地址 |
| `PORT` | `8080` | 监听端口 |
| `DEFAULT_DOMAIN` | `localhost:<PORT>` | 默认短链域名（含端口） |
| `IS_HTTPS_ENABLED` | `true` | 默认生成的短链是否使用 `https://` |
| `BASE_PATH` | `""` | 可选子路径前缀（例如 `/shlink`） |
| `WEB_UI_ENABLED` | `false`（设置了 `WEB_UI_DIR` 时为 `true`） | 是否在 `/admin` 启用管理后台（兼容旧别名 `EMBEDDED_WEB_UI_ENABLED`） |
| `WEB_UI_DIR` | — | 外置 `web/dist` 静态目录路径（在 `/admin` 下托管） |
| `INITIAL_API_KEY` | — | 若数据库无任何密钥，启动时自动创建的初始 API Key |
| `TIMEZONE` | `UTC` | IANA 时区，用于无偏移的 REST、CLI 日期及日期规则。显式偏移优先。夏令时重复或缺失的本地时间需写明偏移。 |
| `LOGS_FORMAT` | `console` | 日志格式（`console` 或 `json`） |
| `RUST_LOG` | `info,shlink_rs=debug,shlink_rest=debug` | 日志级别过滤（非 `serve` 子命令默认为 `warn`） |
| `TRUSTED_PROXIES` | — | 可信代理 IP/CIDR 逗号分隔列表，或固定正整数代理跳数 |

### 数据库连接

| 变量 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `DB_DRIVER` | `sqlite` | 数据库驱动（`sqlite`、`postgres`、`mysql`、`maria`、`mssql`） |
| `DB_NAME` | `data/shlink.sqlite` / `shlink` | SQLite 文件路径，或网络数据库的库名 |
| `DB_HOST` | `127.0.0.1` | 数据库主机（设置了 `DB_UNIX_SOCKET` 时默认使用其值） |
| `DB_PORT` | `5432` / `3306` / `1433` | 对应数据库默认端口（SQLite 不使用） |
| `DB_USER` | `postgres` / `root` / `sa` | 数据库用户名（SQLite 为空） |
| `DB_PASSWORD` | `""` | 数据库密码 |
| `DB_UNIX_SOCKET` | — | 可选 Unix Socket 路径 |
| `DB_USE_ENCRYPTION` | `false` | 为网络数据库连接启用经校验的 TLS |
| `DB_TLS_CA` | — | 可选自定义 PEM CA 证书路径 |

### 短链、重定向与删除策略

| 变量 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `DEFAULT_SHORT_CODES_LENGTH` | `5` | 随机短码长度（最小为 `4`） |
| `SHORT_URL_MODE` | `strict` | 大小写匹配模式（`strict` 或 `loose`） |
| `AUTO_RESOLVE_TITLES` | `true` | 是否自动抓取目标网页 `<title>` |
| `MULTI_SEGMENT_SLUGS_ENABLED` | `false` | 允许自定义短码包含 `/`（别名：`MULTI_SEGMENT_CUSTOM_SLUGS_ENABLED`） |
| `SHORT_URL_TRAILING_SLASH` | `false` | 允许短链带末尾斜杠（别名：`TRAILING_SLASH_ENABLED`） |
| `REDIRECT_EXTRA_PATH_MODE` | `default` | 附加路径处理模式（`default`、`append`、`ignore`） |
| `REDIRECT_STATUS_CODE` | `302` | 301/302 仅允许 GET、HEAD。307/308 支持保留请求方法。像素、二维码与 robots.txt 仅允许 GET、HEAD。 |
| `REDIRECT_CACHE_LIFETIME` | `30` | 重定向缓存时长（秒） |
| `REDIRECT_CACHE_VISIBILITY` | `private` | `Cache-Control` 可见性（`private` 或 `public`） |
| `DEFAULT_BASE_URL_REDIRECT` | — | 访问 `/` 时的默认跳转地址 |
| `DEFAULT_REGULAR_404_REDIRECT` | — | 常规 404 的默认跳转地址 |
| `DEFAULT_INVALID_SHORT_URL_REDIRECT` | — | 无效短码的默认跳转地址 |
| `DELETE_SHORT_URL_THRESHOLD` | — | 默认不检查。显式设置整数后，访问量达到阈值时阻止删除。空值、`false`、`null`、`none`、`disabled` 均禁用检查。 |

### 访问追踪、GeoLite2、CORS 与 Robots

| 变量 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `DISABLE_TRACKING` | `false` | 禁用全部访问追踪 |
| `ANONYMIZE_REMOTE_ADDR` | `true` | 对访客 IP 进行匿名化处理 |
| `TRACK_ORPHAN_VISITS` | `true` | 追踪根路径、无效短码及 404 等孤儿访问 |
| `DISABLE_TRACK_PARAM` | — | 请求携带该查询参数时跳过本次追踪 |
| `DISABLE_IP_TRACKING` | `false` | 不记录访客 IP 地址 |
| `DISABLE_REFERRER_TRACKING` | `false` | 不记录 HTTP `Referer` |
| `DISABLE_UA_TRACKING` | `false` | 不记录 `User-Agent` |
| `DISABLE_TRACKING_FROM` | — | 排除追踪的 IP/CIDR/通配符逗号分隔列表 |
| `GEOLOCATION_STRATEGIES` | `geolite2` | 按顺序尝试，例如 `cloudflare,geolite2`。仅信任来自 `TRUSTED_PROXIES` 的 CF 头。未知策略会阻止启动。 |
| `GEOLITE_LICENSE_KEY` | — | 用于下载 GeoLite2-City 的 MaxMind 许可证密钥 |
| `GEOLITE_DB_PATH` | `data/GeoLite2-City.mmdb` | 本地 GeoLite2 `.mmdb` 文件路径 |
| `SKIP_INITIAL_GEOLITE_DOWNLOAD` | `false` | 跳过启动及每日自动下载。 |
| `CORS_ALLOW_ORIGIN` | `*` | `*`、`<origin>`、`<authority_whitelist>` 或逗号分隔来源列表 |
| `CORS_ALLOW_CREDENTIALS` | `false` | 是否返回 `Access-Control-Allow-Credentials: true` |
| `CORS_MAX_AGE` | `3600` | 预检请求缓存时间（秒） |
| `ROBOTS_ALLOW_ALL_SHORT_URLS` | `false` | 在 `/robots.txt` 中放行全部短链 |
| `ROBOTS_USER_AGENTS` | `*` | `/robots.txt` 的 `User-agent` 列表（逗号分隔） |

### 外部集成与实时推送

| 变量 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `REDIS_SERVERS` | — | 直连 Redis 实例 URI 列表（逗号分隔） |
| `REDIS_SERVERS_USER` / `REDIS_SERVERS_PASSWORD` | — | 可选 Redis 认证凭据 |
| `REDIS_PUB_SUB_ENABLED` | `false` | 启用 Redis Pub/Sub 实时更新 |
| `CACHE_NAMESPACE` | `Shlink` | Redis 键前缀 |
| `MERCURE_ENABLED` | 配置了 Hub URL 时为 `true` | 启用 Mercure Hub 推送 |
| `MERCURE_PUBLIC_HUB_URL` | — | 返回给客户端的公网 Mercure Hub 地址 |
| `MERCURE_INTERNAL_HUB_URL` | `MERCURE_PUBLIC_HUB_URL` | 服务端推送使用的内网 Hub 地址 |
| `MERCURE_JWT_SECRET` | — | Mercure JWT 签名密钥 |
| `MERCURE_VERSION` | `legacy` | Mercure 协议版本（`legacy` 或 `stable`） |
| `RABBITMQ_ENABLED` | `false` | 启用 RabbitMQ 消息发布 |
| `RABBITMQ_HOST` / `RABBITMQ_PORT` | `127.0.0.1` / `5672` | RabbitMQ 地址与端口 |
| `RABBITMQ_USER` / `RABBITMQ_PASSWORD` | `""` | RabbitMQ 认证凭据 |
| `RABBITMQ_VHOST` / `RABBITMQ_USE_SSL` | `/` / `false` | RabbitMQ 虚拟主机与 TLS 开关 |
| `MATOMO_ENABLED` | `false` | 启用 Matomo 统计集成 |
| `MATOMO_BASE_URL` / `MATOMO_SITE_ID` / `MATOMO_API_TOKEN` | — | Matomo 地址、站点 ID 与 API Token |
| `MATOMO_VISIT_TYPE_DIMENSION_ID` | — | 可选：访问类型自定义维度 ID |
| `MATOMO_IS_ORPHAN_DIMENSION_ID` | — | 可选：是否孤儿访问自定义维度 ID |
| `MATOMO_VISIT_DOMAIN_DIMENSION_ID` | — | 可选：域名自定义维度 ID |
| `WEBHOOKS` | — | 逗号分隔 URL 列表或 JSON 数组（`[{"url":"...","secret":"..."}]`） |
| `REAL_TIME_UPDATES_TOPICS` | 全部 4 个主题 | `NEW_VISIT`、`NEW_SHORT_URL_VISIT`、`NEW_ORPHAN_VISIT`、`NEW_SHORT_URL` 的子集 |

## 项目结构

- `crates/shlink-core` — 领域模型、配置解析、短码生成、条件重定向规则、UA 与 IP 匹配
- `crates/shlink-db` — 多方言 SQL（`sea-query`）、5 数据库连接池（`sqlx` + `tiberius`/`bb8`）、迁移与仓储层
- `crates/shlink-integrations` — GeoLite2（`maxminddb`）、二维码渲染、HTML 标题抓取、Redis、Mercure、RabbitMQ、Matomo、Webhooks 与 URL 导入器
- `crates/shlink-rest` — Axum HTTP 路由、Shlink `v1`/`v2`/`v3` REST 处理器、公开跳转/二维码/像素/robots 端点及 `rust-embed` 内嵌 Web UI
- `crates/shlink-cli` — 对齐原版 `bin/cli` 的 34 个 `clap` 管理子命令
- `crates/shlink-server` — 统一单二进制入口（`shlink-rs`）
- `crates/shlink-e2e` — 跨数据库与外部集成的端到端测试套件
- `web/` — 内置 React + Vite + TypeScript 管理前端

## 本地开发与测试

### 本地开发（SQLite + Mock 集成）

需要 Rust `1.95+`、Node.js `22+` 与 `pnpm` `10+`：

```bash
cp .env.example .env
make web-install
make build
make test
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo run --bin shlink-rs -- serve
```

### 全量 5 数据库与外部集成测试

启动 `docker-compose.test.yml` 定义的测试环境并执行全矩阵测试：

```bash
make db-up
SHLINK_E2E_ALL_DBS=1 SHLINK_TEST_DB_HOST=127.0.0.1 \
SHLINK_E2E_INTEGRATIONS=1 INTEGRATIONS_HOST=127.0.0.1 cargo test --workspace
make db-down
```

- 默认使用 Compose 暴露端口，也可通过 `SHLINK_TEST_POSTGRES_URL`、`SHLINK_TEST_MYSQL_URL`、`SHLINK_TEST_MARIADB_URL` 或 `SHLINK_TEST_MSSQL_URL` 覆盖。
- 请提供具备创建与删除数据库权限的**测试专用账号**；每个网络驱动会创建独立的 `shlink_e2e_<uuid>` 临时库并在断言通过后自动清理（失败时保留该临时库以便排查）。
- 开启 `SHLINK_E2E_INTEGRATIONS=1` 时必须显式提供非空 `INTEGRATIONS_HOST`。
- 远端 Docker 测试机可使用 `REMOTE_HOST=<ssh-alias> REMOTE_DIR=~/shlink-rs ./scripts/sync-and-test.sh`（脚本会自动排除本地 `.env` 文件）。
- 若安装了 Playwright 与 Chromium，可先执行 `cargo build --bin shlink-rs`，再运行 `node scripts/admin-browser.cjs` 对内置管理后台执行真实浏览器冒烟测试。

## 生产运维与升级说明

- **升级前检查** 默认生成 HTTPS 短链。纯 HTTP 部署需显式设置 `IS_HTTPS_ENABLED=false`。要保留原有的删除保护，请显式设置 `DELETE_SHORT_URL_THRESHOLD=15`。`maxVisits=0` 会立即停用短链，设为 `null` 可清除限制。
- **定位与隐私** 使用 GeoLite2、配置许可证且允许 IP 追踪时，服务启动和每 24 小时检查一次文件，缺失或修改时间超过 30 天就下载，热替换后回填未定位访问。禁用追踪或 IP 追踪后，定位不参与重定向。边缘代理必须覆盖客户端提供的 CF 头。IPv6 默认匿名化到 /48，Matomo 仅接收经过追踪策略处理的地址。
- **兼容性** 保留自定义域名端口，保护 `admin`、`rest`、`robots.txt` 等保留路径。保留 Webhooks 和 `GET /{shortCode}/qr-code`。受限密钥请求 Mercure 信息返回 `501 mercure-not-configured`。
- **消息与缓存** Redis 仅支持直连的 Pub/Sub 和 GeoLite2 分布式锁，无通用查询缓存、Sentinel 或 Cluster。RabbitMQ 使用同名持久化 direct exchange 和队列、空路由键以及原始 JSON 载荷。升级前请迁移旧 fanout exchange，并调整依赖外层包装的消费者。
- **重复导入** Shlink 导入将替换已有导入短链的规则，包括清空规则。域名重定向仅补齐目标端的空字段。

- **API 密钥安全**：初始化完成后请移除 `INITIAL_API_KEY`，并轮换历史上可能泄露或曾用于初始种子的密钥。启动迁移会自动脱敏历史上与自身哈希一致的明文 Key 名称，但无法吊销已泄露的副本；内置管理后台会清理旧版持久化存储，默认仅在内存中保存会话凭据，登出或刷新即清空。
- **数据库 TLS 校验**：生产环境建议为网络数据库开启 `DB_USE_ENCRYPTION=true` 以启用经校验的 TLS，并可通过 `DB_TLS_CA` 指定 PEM CA 证书路径。
- **反向代理与 `TRUSTED_PROXIES`**：仅当连接来源匹配 `TRUSTED_PROXIES`（逗号分隔 IP/CIDR 列表或固定正整数代理跳数）时，服务才会采信 `Forwarded` / `X-Forwarded-*` 头；请确保边缘代理覆盖客户端传入的不可信转发头。
- **SSRF 与出站防护**：自动抓取 HTML 标题（`AUTO_RESOLVE_TITLES=true`）仅允许访问公网 HTTP(S) 目标，并在每次重定向时复检目标地址；生产环境建议配合出站防火墙策略实现纵深防御。
- **短码规范与宽松模式**：最终短码长度不可超过 255 个 UTF-16 单元，且禁止使用保留资源后缀。启用大小写不敏感模式（`SHORT_URL_MODE=loose`）前请先清理已有大小写冲突，并通过 REST 管理前重命名历史歧义路径。
- **导入幂等去重**：迁移 `0003_import_visits` 会为新导入的访问记录保存指纹以实现幂等去重；升级前的历史导入不含该指纹，重放旧导出文件可能产生重复记录，切换前请先备份数据库并核对总数。导入要求访问记录包含时间戳。
- **API 兼容、Mercure、CORS 与 Redis**：Problem Details URL 类型与省略 `findIfExists` 过滤语义对齐原版 PHP Shlink 提交 `010f4595f4ea`。Mercure 同时返回 `token` 与 `jwt`，推送标记为私有；受限 API Key 请求 Mercure 将返回 `501`（因为全局订阅无法施加角色隔离），启用受限账号前请轮换 Hub JWT 密钥。`CORS_ALLOW_ORIGIN=<origin>` 会反射请求来源，严格场景请配置显式域名列表或 `<authority_whitelist>`。当前不支持 Redis Sentinel 并会显式报错，请直连 Redis 实例。
- **异步通知背压**：Webhook、Mercure、RabbitMQ 与 Matomo 通知为尽力投递，并发上限为 128 并记录丢弃或超时日志；优雅停机最长等待 31 秒排空在途任务。

## 开源协议与致谢

本项目基于 [MIT License](./LICENSE) 开源。

感谢原版 [Shlink](https://github.com/shlinkio/shlink) 提供的 REST API 规范与 CLI 设计参考。

> 本产品包含由 MaxMind 创建的 GeoLite2 数据，详情见 [https://www.maxmind.com](https://www.maxmind.com)

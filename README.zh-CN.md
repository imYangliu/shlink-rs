# Shlink-RS

[English](./README.md) | **简体中文**

使用 Rust 完整复刻的自托管短链服务 [Shlink](https://github.com/shlinkio/shlink)，核心特性包括：

- **兼容 Shlink REST API v1/v2/v3**：对齐官方 `shlink-web-client` 协议
- **内置轻量管理后台**：`web/`（React + Vite + TypeScript）直接打包进单个二进制，访问 `/admin` 即用
- **完整支持 5 种数据库**：SQLite、PostgreSQL、MySQL、MariaDB（`sqlx`）与 MSSQL（`tiberius` + `bb8`）
- **单二进制交付（CLI + HTTP 服务一体）**：提供 Linux `x86_64` 与 `aarch64`（ARM64）预编译 Release 与多架构 Docker 镜像

## 性能对比（相对官方 PHP 版 Shlink）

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

## 快速开始（Linux 预编译包 / Docker）

### 下载 Linux 预编译二进制（`x86_64` 与 `aarch64`）

从 [GitHub Releases](https://github.com/imYangliu/shlink-rs/releases) 下载对应架构的压缩包：

- `shlink-rs-<version>-linux-x86_64.tar.gz`（x64 / amd64，glibc 2.36+）
- `shlink-rs-<version>-linux-aarch64.tar.gz`（ARM64 / aarch64，glibc 2.36+）

```bash
tar -xzf shlink-rs-v0.1.0-linux-x86_64.tar.gz
./shlink-rs db:migrate
./shlink-rs api-key:generate
./shlink-rs serve
```

### 多架构 Docker 镜像（`linux/amd64` & `linux/arm64`）

```bash
docker run -d --name shlink-rs \
  -p 8080:8080 \
  -e DEFAULT_DOMAIN=localhost:8080 \
  -e IS_HTTPS_ENABLED=false \
  -e INITIAL_API_KEY=your-secret-api-key \
  ghcr.io/imyangliu/shlink-rs:latest
```

启动后访问：
- 健康检查：`http://127.0.0.1:8080/rest/health`
- 内置管理后台：`http://127.0.0.1:8080/admin`

## 工程结构

- `crates/shlink-core` — 领域模型、配置解析、短码生成、动态重定向规则、GeoLite2、二维码
- `crates/shlink-db` — 多方言 SQL（`sea-query`）+ 5 数据库连接池（`sqlx` + `tiberius`）+ 迁移与仓储层
- `crates/shlink-integrations` — Redis、Mercure、RabbitMQ、Matomo、Webhooks、URL 导入器
- `crates/shlink-rest` — Axum HTTP 服务、Shlink v1/v2/v3 REST API、跳转与像素追踪、内嵌 Web UI
- `crates/shlink-cli` — 对齐原版 `bin/cli` 的 `clap` 命令行子命令集
- `crates/shlink-server` — 统一单二进制入口（`shlink-rs`）
- `web/` — React + Vite + TypeScript 内置管理前端

## 本地开发（macOS / Linux，无需 Docker）

需要 Rust 1.95 及以上版本。编译服务端前需先构建前端产物：

```bash
cp .env.example .env
pnpm --dir web install
pnpm --dir web build
cargo test --workspace
cargo run --bin shlink-rs -- serve
```

## 远端测试机全栈验证（5 种数据库 + 外部集成）

在装有 Docker 与 Rust 的远端 Linux 开发机上运行：

```bash
REMOTE_HOST=<your-ssh-alias> REMOTE_DIR=~/shlink-rs ./scripts/sync-and-test.sh
```

同步脚本仅同步构建/测试所需文件与已构建前端，保留远端独有文件并自动排除本地 `.env` 与密钥文件。请使用专用测试目录。在 Docker 宿主机完成初始化后，对应的测试命令为：

```bash
SHLINK_E2E_ALL_DBS=1 SHLINK_TEST_DB_HOST=127.0.0.1 \
SHLINK_E2E_INTEGRATIONS=1 INTEGRATIONS_HOST=127.0.0.1 cargo test --workspace
```

测试矩阵默认使用 Compose 端口，也可通过 `SHLINK_TEST_POSTGRES_URL`、`SHLINK_TEST_MYSQL_URL`、`SHLINK_TEST_MARIADB_URL` 或 `SHLINK_TEST_MSSQL_URL` 覆盖。请提供具备创建与删除数据库权限的**测试专用账号**；每个网络数据库驱动会独占创建 `shlink_e2e_<uuid>` 临时库并在测试通过后自动清理（失败时保留该临时库以便排查）。开启 `SHLINK_E2E_INTEGRATIONS=1` 时必须显式提供非空 `INTEGRATIONS_HOST`；本地默认仅运行 SQLite 与 Mock 测试。

若安装了 Playwright 与 Chromium，可先执行 `cargo build --bin shlink-rs`，再运行 `node scripts/admin-browser.cjs` 对内置 React 前端的登录、会话管理、重定向规则加载失败保护、自定义域名二维码与登出流程进行真实浏览器测试。

## 升级与运维注意事项

- **轮换历史初始密钥**：启动迁移会自动脱敏历史上与自身哈希一致的明文 Key 名称，但无法吊销已泄露的副本；初始化完成后请移除 `INITIAL_API_KEY`。内置管理端会自动清除旧版持久化存储，默认仅在内存中保存会话凭据，登出或刷新页面即清空。
- **导入断点迁移**：`0003_import_visits` 会为新导入的访问记录保存指纹以实现幂等去重；升级前的历史导入不含该指纹，重放旧导出文件可能产生重复记录，切换前请先备份数据库并核对数量。导入要求访问记录包含时间戳。
- **数据库 TLS 校验**：生产环境建议设置 `DB_USE_ENCRYPTION=true` 启用经校验的数据库 TLS，并可通过 `DB_TLS_CA` 指定 PEM CA 证书路径（本地 Compose 测试配置使用非校验开发环境连接）。
- **反向代理可信配置**：解析 `X-Forwarded-*` 主机名、协议与客户端 IP 要求连接来源位于 `TRUSTED_PROXIES`（支持逗号分隔 IP/CIDR 列表，或固定正整数代理跳数；仅在固定且隔离的代理链路中使用跳数模式，并确保边缘代理覆盖不可信的转发头）。
- **标题自动抓取安全策略**：自动抓取 HTML 标题仅允许访问公网 HTTP(S) 目标，并在每次重定向时复检目标地址；生产环境仍建议配合出站网络策略做纵深防御。
- **短码规范**：最终短码长度不可超过 255 个 UTF-16 单元，且禁止使用保留资源后缀；启用大小写不敏感（loose）模式前请先清理已有大小写冲突；管理历史歧义路径前请先重命名。
- **API 兼容细节**：Problem Details URL 类型与省略 `findIfExists` 过滤语义对齐原版 PHP 提交 `010f4595f4ea`。Mercure 同时返回 `token` 与 `jwt`，推送标记为私有；受限 API Key 请求 Mercure 将返回 `501`（因为全局订阅无法施加角色隔离）。启用受限账号前请轮换 Mercure Hub 签名密钥以作废历史通配符令牌。
- **CORS 与 Redis**：`CORS_ALLOW_ORIGIN=<origin>` 按原版语义反射请求来源；如需严格白名单，请显式列出允许来源或使用 `<authority_whitelist>`。当前不支持 Redis Sentinel，检测到 Sentinel 配置时会显式报错，请直连 Redis 实例。
- **异步通知背压**：外部通知（Webhook/Mercure/RabbitMQ/Matomo）为尽力投递，并发上限为 128 并记录丢弃或超时日志；优雅停机最长等待 31 秒排空在途通知。如需强持久化投递保证，请引入额外消息基础设施。

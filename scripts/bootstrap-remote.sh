#!/usr/bin/env bash
# Run this on the remote Linux dev machine (e.g., campus server) to prepare
# the 5-database + integrations test environment.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

echo "==> Checking toolchain on $(hostname)..."
for cmd in cargo rustc docker; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "ERROR: '$cmd' is not installed on this machine." >&2
    exit 1
  fi
done

echo "==> Starting 5-DB + Redis/RabbitMQ/Mercure test stack..."
cd "$ROOT_DIR"
docker compose -f docker-compose.test.yml up -d --wait

echo "==> Ensuring 'shlink' database exists in MSSQL..."
docker compose -f docker-compose.test.yml exec -T mssql \
  /opt/mssql-tools18/bin/sqlcmd -S localhost -U sa -P 'Passw0rd!' -C \
  -Q "IF DB_ID('shlink') IS NULL CREATE DATABASE [shlink];"

echo "==> Verifying database connectivity via shlink-rs db:ping..."
DB_DRIVER=sqlite DB_NAME=":memory:" cargo run --bin shlink-rs -- db:ping
DB_DRIVER=postgres DB_HOST=127.0.0.1 DB_PORT=5434 DB_USER=postgres DB_PASSWORD=root DB_NAME=shlink cargo run --bin shlink-rs -- db:ping
DB_DRIVER=mysql DB_HOST=127.0.0.1 DB_PORT=3307 DB_USER=root DB_PASSWORD=root DB_NAME=shlink cargo run --bin shlink-rs -- db:ping
DB_DRIVER=maria DB_HOST=127.0.0.1 DB_PORT=3308 DB_USER=root DB_PASSWORD=root DB_NAME=shlink cargo run --bin shlink-rs -- db:ping
DB_DRIVER=mssql DB_HOST=127.0.0.1 DB_PORT=1433 DB_USER=sa DB_PASSWORD='Passw0rd!' DB_NAME=shlink cargo run --bin shlink-rs -- db:ping

echo "==> All 5 databases are ready!"

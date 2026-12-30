.PHONY: web-install web-build web-dev build check test fmt clippy db-up db-down remote-test

web-install:
	pnpm --dir web install

web-build:
	pnpm --dir web build

web-dev:
	pnpm --dir web dev

build: web-build
	cargo build --workspace

check:
	cargo check --workspace --all-targets

test:
	cargo test --workspace

fmt:
	cargo fmt --all

clippy:
	cargo clippy --workspace --all-targets -- -D warnings

db-up:
	docker compose -f docker-compose.test.yml up -d --wait

db-down:
	docker compose -f docker-compose.test.yml down

# Example: make remote-test REMOTE_HOST=campus-dev REMOTE_DIR=~/shlink-rs
remote-test:
	REMOTE_HOST=$(REMOTE_HOST) REMOTE_DIR=$(REMOTE_DIR) ./scripts/sync-and-test.sh

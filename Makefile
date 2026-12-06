ROOT := $(CURDIR)
WEB := "$(ROOT)/web"

.PHONY: web check build

web:
	cd $(WEB) && bun install --frozen-lockfile && bun run build

check: web
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --features ob-core/testkit -- -D warnings
	cargo test --workspace --features ob-core/testkit
	cd $(WEB) && bun run typecheck
	cd $(WEB) && bun run lint
	cd $(WEB) && bun run test

build: web
	cargo build --release -p onebridge --features webui

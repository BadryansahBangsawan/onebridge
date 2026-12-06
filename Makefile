ROOT := $(CURDIR)
WEB := "$(ROOT)/web"
TAG ?=

.PHONY: web check build release deploy-bbserver deploy-mac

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

# Pushing a v* tag runs .github/workflows/release.yml, which builds the three
# native artifacts and attaches them plus SHA256SUMS to a GitHub release.
release:
	version=$$(sed -n 's/^version = "\(.*\)"$$/\1/p' Cargo.toml | head -n 1); \
	[ -n "$$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }; \
	git diff-index --quiet HEAD -- || { echo "working tree is dirty; commit first" >&2; exit 1; }; \
	git rev-parse -q --verify "refs/tags/v$$version" >/dev/null && { echo "tag v$$version already exists" >&2; exit 1; }; \
	git tag -a "v$$version" -m "onebridge v$$version" && git push origin "v$$version"

deploy-bbserver:
	./deploy/deploy.sh bbserver $(TAG)

deploy-mac:
	./deploy/deploy.sh mac $(TAG)

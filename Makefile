# The e2e stacks, each under e2e/.
E2E_STACKS = envoy-proxy envoy-gateway apigee

.PHONY: build test test-py fmt fmt-py fmt-md fmt-vectors lint lint-py lint-md lint-vectors check coverage coverage-vectors proto notices $(E2E_STACKS:%=e2e-%-images) $(E2E_STACKS:%=e2e-%) e2e-down

build:
	cargo build --locked

test:
	cargo test --locked

# In the binding's uv environment.
PY = cd crates/rail-model-py && uv run --locked
# --only-dev, so ruff runs without building the wheel; on the e2e's Python too, each under its own config.
RUFF = $(PY) --only-dev ruff
PY_SOURCES = . ../../e2e

# Rebuilds the wheel, which uv would otherwise reuse from its cache.
test-py:
	$(PY) --reinstall-package datrail-model pytest

fmt:
	cargo fmt

fmt-py:
	$(RUFF) check --fix $(PY_SOURCES)
	$(RUFF) format $(PY_SOURCES)

# Pinned, so every run formats the same; needs npx.
PRETTIER = npx --yes prettier@3.6.2

fmt-md:
	$(PRETTIER) --write "**/*.md"

# Prettier keeps keys in order, strings as written, and each number's value and integer-or-double spelling.
fmt-vectors:
	$(PRETTIER) --write "vectors/**/*.json"

# rail-model alone too, so a seam outside the conformance feature shows as dead code.
lint:
	cargo fmt --check
	cargo clippy --locked --workspace --all-targets -- -D warnings
	cargo clippy --locked -p rail-model --lib -- -D warnings

lint-py:
	$(RUFF) format --check $(PY_SOURCES)
	$(RUFF) check $(PY_SOURCES)

lint-md:
	$(PRETTIER) --check "**/*.md"

lint-vectors:
	$(PRETTIER) --check "vectors/**/*.json"

check: lint lint-py test test-py

# Needs `cargo install cargo-llvm-cov` and `rustup component add llvm-tools`.
coverage:
	cargo llvm-cov --html
	cargo llvm-cov report
	@echo "Report: target/llvm-cov/html/index.html"

# What rail-model's vectors alone cover.
coverage-vectors:
	cargo llvm-cov -p rail-model --test rail-model --html -- vectors::
	@echo "Report: target/llvm-cov/html/index.html"

# Regenerates apigee-callout-proto's committed code, after its .proto changes.
proto:
	cargo run --locked --manifest-path crates/apigee-callout-proto/codegen/Cargo.toml --target-dir target/codegen

# Each image's and the wheel's third-party licences, from its dependencies; needs cargo-about.
notices:
	for crate in rail-apigee rail-envoy rail-model-py; do \
		cargo about generate --frozen --fail -m crates/$$crate/Cargo.toml -c .notices/about.toml -o crates/$$crate/THIRD-PARTY-NOTICES .notices/about.hbs || exit 1; \
	done

# The stack e2e-down removes.
STACK = envoy-proxy

# Builds the stack's images and pulls the others, so the run finds them ready.
$(E2E_STACKS:%=e2e-%-images): e2e-%-images:
	docker compose -f e2e/$*/compose.yml build
	docker compose -f e2e/$*/compose.yml pull --ignore-buildable

# The result is the driver's exit code.
$(E2E_STACKS:%=e2e-%): e2e-%:
	docker compose -f e2e/$*/compose.yml up --build --force-recreate --abort-on-container-exit --exit-code-from driver

e2e-down:
	docker compose -f e2e/$(STACK)/compose.yml down --volumes --remove-orphans

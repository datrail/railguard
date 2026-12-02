.PHONY: build test test-py fmt fmt-py fmt-md fmt-vectors lint lint-py lint-md lint-vectors check coverage coverage-vectors proto notices e2e-envoy-proxy-images e2e-envoy-proxy e2e-envoy-gateway-images e2e-envoy-gateway e2e-apigee-images e2e-apigee e2e-down

build:
	cargo build --locked

test:
	cargo test --locked

test-py:
	$(MAKE) -C crates/rail-model-py test

fmt:
	cargo fmt

# The wheel's ruff, on the e2e's Python too.
E2E_RUFF = cd crates/rail-model-py && uv run --locked --only-dev ruff

fmt-py:
	$(MAKE) -C crates/rail-model-py fmt
	$(E2E_RUFF) check --fix ../../e2e
	$(E2E_RUFF) format ../../e2e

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
	cargo clippy --locked --all-targets -- -D warnings
	cargo clippy --locked -p rail-model-py -- -D warnings
	cargo clippy --locked -p rail-model --lib -- -D warnings

lint-py:
	$(MAKE) -C crates/rail-model-py lint
	$(E2E_RUFF) format --check ../../e2e
	$(E2E_RUFF) check ../../e2e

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
e2e-envoy-proxy-images:
	docker compose -f e2e/envoy-proxy/compose.yml build
	docker compose -f e2e/envoy-proxy/compose.yml pull --ignore-buildable

# The result is the driver's exit code.
e2e-envoy-proxy:
	docker compose -f e2e/envoy-proxy/compose.yml up --build --force-recreate --abort-on-container-exit --exit-code-from driver

e2e-envoy-gateway-images:
	docker compose -f e2e/envoy-gateway/compose.yml build
	docker compose -f e2e/envoy-gateway/compose.yml pull --ignore-buildable

e2e-envoy-gateway:
	docker compose -f e2e/envoy-gateway/compose.yml up --build --force-recreate --abort-on-container-exit --exit-code-from driver

e2e-apigee-images:
	docker compose -f e2e/apigee/compose.yml build
	docker compose -f e2e/apigee/compose.yml pull --ignore-buildable

e2e-apigee:
	docker compose -f e2e/apigee/compose.yml up --build --force-recreate --abort-on-container-exit --exit-code-from driver

e2e-down:
	docker compose -f e2e/$(STACK)/compose.yml down --volumes --remove-orphans

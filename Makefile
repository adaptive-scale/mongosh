BINARY      := mongo-sh
VERSION     := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
TAG         ?= v$(VERSION)
DIST_DIR    := dist
BUILD_IMAGE := mongo-sh-build
PLATFORMS   := linux/amd64 linux/arm64 darwin/amd64 darwin/arm64 windows/amd64 windows/arm64

# Runtime image (see Dockerfile). image-push publishes $(TAG) to every registry,
# and latest only to IMAGE_LATEST_REGISTRIES: registry.industric.ai has
# immutable tags, so a moving tag can be pushed there only once.
IMAGE_NAME              ?= mongo-sh
IMAGE_PLATFORMS         ?= linux/amd64,linux/arm64
IMAGE_REGISTRIES        ?= registry.industric.ai public.ecr.aws/c8d4o2c1
IMAGE_LATEST_REGISTRIES ?= public.ecr.aws/c8d4o2c1
IMAGE_TAGS              := $(foreach r,$(IMAGE_REGISTRIES),-t $(r)/$(IMAGE_NAME):$(TAG)) \
                           $(foreach r,$(IMAGE_LATEST_REGISTRIES),-t $(r)/$(IMAGE_NAME):latest)
# Alpine variant for Adaptive endpoint pods (Dockerfile target alpine): pushed
# as $(TAG)-alpine to every registry, no moving tag.
IMAGE_ALPINE_TAG        := $(TAG)-alpine
IMAGE_ALPINE_TAGS       := $(foreach r,$(IMAGE_REGISTRIES),-t $(r)/$(IMAGE_NAME):$(IMAGE_ALPINE_TAG))

# Reference MongoDB + mongosh used by the parity suite.
PARITY_CONTAINER ?= mongo-sh-parity
PARITY_PORT      ?= 27717
PARITY_IMAGE     ?= mongo:8.0.32
# replica, failpoint, standalone, secondary or sharded
PARITY_DEPLOYMENT ?= replica

.PHONY: help build install vendor verify test lint vendor-check parity parity-record parity-server parity-server-stop \
        build-image release release-dry gh-release image image-push image-alpine image-alpine-push clean

## help: Show this help message
help:
	@echo "Usage: make [target]"
	@echo ""
	@echo "Targets:"
	@echo "  build               Build $(BINARY) for the current platform (target/release/$(BINARY))"
	@echo "  install             Install $(BINARY) into ~/.cargo/bin"
	@echo "  verify              Build the shell and run every check below (Docker)"
	@echo "  test                Run the unit tests"
	@echo "  lint                Check formatting and run Clippy"
	@echo "  vendor              Download and patch the libraries in vendor/ (build, test and release do this too)"
	@echo "  vendor-check        Check that vendor/ matches the patches"
	@echo "  parity              Compare $(BINARY) with the recorded output of the real mongosh"
	@echo "  parity-record       Re-record that output from the real mongosh (Docker)"
	@echo "  parity-server       Start the MongoDB + mongosh container the parity suite uses"
	@echo "  parity-server-stop  Remove that container"
	@echo "  release             Cross-compile every platform in Docker and package archives into $(DIST_DIR)/"
	@echo "                      (limit with PLATFORMS='linux/amd64 darwin/arm64')"
	@echo "  release-dry         List the archives 'release' produces"
	@echo "  gh-release          Create GitHub release $(TAG) from $(DIST_DIR)/ (requires gh CLI)"
	@echo "  image               Build the runtime image $(IMAGE_NAME):$(TAG) for $(IMAGE_PLATFORMS)"
	@echo "  image-push          Build it and push $(TAG) to: $(IMAGE_REGISTRIES)"
	@echo "                      and latest to: $(IMAGE_LATEST_REGISTRIES)"
	@echo "  image-alpine        Build the Alpine image for Adaptive endpoint pods, $(IMAGE_NAME):$(IMAGE_ALPINE_TAG)"
	@echo "  image-alpine-push   Build it and push $(IMAGE_ALPINE_TAG) to: $(IMAGE_REGISTRIES)"
	@echo "                      (log in to each registry first)"
	@echo "  clean               Remove build artifacts"

# Does nothing when the libraries are up to date.
vendor:
	python3 scripts/vendor.py

build: vendor
	cargo build --release

install: vendor
	cargo install --path . --locked

verify: vendor
	python3 tests/verify.py $(SUITES)

test: vendor
	cargo test
	python3 tests/parity/test_results.py

lint: vendor
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings

vendor-check:
	python3 scripts/vendor.py --check

# Output parity with the real mongosh (see tests/parity/parity.sh)
parity: vendor
	cargo build
	bash tests/parity/parity.sh

parity-record:
	bash tests/parity/parity.sh --record

parity-server:
	python3 tests/deployment.py $(PARITY_DEPLOYMENT) --name $(PARITY_CONTAINER) --port $(PARITY_PORT) --image $(PARITY_IMAGE)

parity-server-stop:
	docker rm -f $(PARITY_CONTAINER)

# Cross-compile for all platforms inside Docker (see Dockerfile.build)
build-image:
	docker build -f Dockerfile.build -t $(BUILD_IMAGE) .

release: build-image vendor
	docker run --rm -v "$(CURDIR)":/src -v mongo-sh-cargo-registry:/usr/local/cargo/registry \
		-v mongo-sh-build-target:/build/target $(BUILD_IMAGE) $(PLATFORMS)

# List archives that would be produced (dry run)
release-dry:
	@echo "Version: $(VERSION)"
	@echo "Archives:"
	@$(foreach p,$(PLATFORMS), \
		echo "  $(DIST_DIR)/$(BINARY)-$(word 1,$(subst /, ,$(p)))-$(word 2,$(subst /, ,$(p)))$(if $(filter windows,$(word 1,$(subst /, ,$(p)))),.zip,.tar.gz)"; \
	)

# Create a GitHub release and upload artifacts (requires gh CLI)
gh-release:
	gh release create $(TAG) $(DIST_DIR)/*.tar.gz $(DIST_DIR)/*.zip $(DIST_DIR)/checksums.txt \
		--title "$(BINARY) $(TAG)" \
		--generate-notes

# Runtime image (see Dockerfile)
image:
	docker buildx build --platform $(IMAGE_PLATFORMS) -t $(IMAGE_NAME):$(TAG) --load .

image-push:
	docker buildx build --platform $(IMAGE_PLATFORMS) $(IMAGE_TAGS) --push .

# Alpine image for Adaptive endpoint pods (sh, tail and openssl included)
image-alpine:
	docker buildx build --target alpine --platform $(IMAGE_PLATFORMS) -t $(IMAGE_NAME):$(IMAGE_ALPINE_TAG) --load .

image-alpine-push:
	docker buildx build --target alpine --platform $(IMAGE_PLATFORMS) $(IMAGE_ALPINE_TAGS) --push .

clean:
	cargo clean
	rm -rf $(DIST_DIR)

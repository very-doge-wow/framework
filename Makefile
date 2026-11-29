# Local development shortcuts (macOS and Linux; on Windows use Git Bash +
# GNU make, or the commands in docs/BUILDING.md). Run `make` for a list.
SHELL := /bin/bash
.DEFAULT_GOAL := help

VERSION ?= 0.0.0-local
UNAME_S := $(shell uname -s)
UNAME_M := $(shell uname -m)
ifeq ($(UNAME_S),Darwin)
  PLATFORM ?= macos-arm64
else ifeq ($(UNAME_M),aarch64)
  PLATFORM ?= linux-arm64
else
  PLATFORM ?= linux-x86_64
endif

# Every cargo call needs FFmpeg on the build and library paths.
# Read line by line so paths with spaces stay intact.
ENV := while IFS= read -r kv; do export "$$kv"; done < <(scripts/ffmpeg-env.sh) &&

.PHONY: help setup ffmpeg build release run cli fmt lint test check coverage deny package install clean

help: ## Show this list
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F ':.*## ' '{printf "  make %-9s %s\n", $$1, $$2}'

setup: ## Check prerequisites and build FFmpeg (first time only, 15-40 min)
ifeq ($(UNAME_S),Darwin)
	@xcode-select -p >/dev/null || { echo "Install the Xcode Command Line Tools: xcode-select --install"; exit 1; }
endif
	@command -v cargo >/dev/null || { echo "Install Rust from https://rustup.rs"; exit 1; }
	@$(MAKE) --no-print-directory ffmpeg

ffmpeg: vcpkg_installed/.stamp ## Build the pinned FFmpeg + x264 if missing or outdated

# Rebuilt when the pins in vcpkg.json or the install script change.
vcpkg_installed/.stamp: vcpkg.json scripts/vcpkg-install.sh
	scripts/vcpkg-install.sh
	touch $@

build: ffmpeg ## Debug build of the editor and CLI
	$(ENV) cargo build --locked --bin framework --bin framework-cli

release: ffmpeg ## Optimised build
	$(ENV) cargo build --locked --release --bin framework --bin framework-cli

run: ffmpeg ## Start the editor (debug build)
	$(ENV) cargo run --locked --bin framework

cli: ffmpeg ## Run the CLI, e.g. make cli ARGS="probe clip.mp4"
	$(ENV) cargo run --locked --bin framework-cli -- $(ARGS)

fmt: ## Format all code
	cargo fmt --all

lint: ffmpeg ## rustfmt check and clippy, as in CI
	cargo fmt --all --check
	$(ENV) cargo clippy --locked --workspace --all-targets -- -D warnings

test: ffmpeg ## Run all tests
	$(ENV) cargo test --locked --workspace

check: lint test ## Everything that must pass before pushing

coverage: ffmpeg ## Line coverage gate (needs cargo install cargo-llvm-cov)
	$(ENV) scripts/coverage.sh

deny: ## License and advisory policy (needs cargo install cargo-deny)
	cargo deny --locked check licenses bans sources

package: release ## Package the release build into dist/ (Framework.app on macOS)
	$(ENV) scripts/package.sh $(PLATFORM) $(VERSION)

install: package ## macOS: copy Framework.app to /Applications
ifeq ($(UNAME_S),Darwin)
	rm -rf /Applications/Framework.app
	cp -R dist/framework-$(VERSION)-$(PLATFORM)/Framework.app /Applications/
else
	@echo "install is macOS-only; the package is in dist/"; exit 1
endif

clean: ## Remove build output (keeps the FFmpeg build)
	cargo clean
	rm -rf dist

# SPDX-FileCopyrightText: 2025 Digg - Agency for Digital Government
#
# SPDX-License-Identifier: CC0-1.0

# Quality checks and automation for wallet-r2ps
# Run 'just' to see available commands

# Rust crate directories
crates := "hsm-worker wallet-bff"

# Color variables
CYAN_BOLD := "\\033[1;36m"
GREEN := "\\033[1;32m"
BLUE := "\\033[1;34m"
NC := "\\033[0m"

# ==================================================================================== #
# DEFAULT - Show available recipes
# ==================================================================================== #

# Display available recipes
default:
    @printf "{{ CYAN_BOLD }} wallet-r2ps{{ NC }}\n\n"
    @printf "Quick start: {{ GREEN }}just setup-devtools{{ NC }} | {{ BLUE }}just verify{{ NC }}\n\n"
    @just --list --unsorted

# ==================================================================================== #
# SETUP - Development environment setup
# ==================================================================================== #

# ▪ Install devtools and tools
[group('setup')]
install: tools-install

# ▪ Install the pinned development tools
[group('setup')]
setup-devtools:
    @mise install

# ▪ Reinstall the reviewed development-tool pins
[group('setup')]
update-devtools:
    @mise install

# Check required tools are installed
[group('setup')]
check-tools:
    @mise exec -- nanolinter check-tools --required-for-plan

# Install tools via mise
[group('setup')]
tools-install:
    @mise install

# ==================================================================================== #
# VERIFY - Quality assurance
# ==================================================================================== #

# ▪ Run all checks (linters + tests)
[group('verify')]
verify: check-tools
    @mise exec -- nanolinter verify
    @just cargo-audit
    @just test

# ==================================================================================== #
# LINT - Code quality checks
# ==================================================================================== #

# ▪ Run all linters with summary
[group('lint')]
lint-all:
    @mise exec -- nanolinter verify

# Validate version control
[group('lint')]
lint-version-control:
    @mise exec -- nanolinter lint version-control

# Validate commit messages
[group('lint')]
lint-commits:
    @mise exec -- nanolinter lint commits

# Scan for secrets
[group('lint')]
lint-secrets:
    @mise exec -- nanolinter lint secrets

# Lint YAML files
[group('lint')]
lint-yaml:
    @mise exec -- nanolinter lint yaml

# Lint markdown files
[group('lint')]
lint-markdown:
    @mise exec -- nanolinter lint markdown

# Lint shell scripts
[group('lint')]
lint-shell:
    @mise exec -- nanolinter lint shell

# Check shell formatting
[group('lint')]
lint-shell-fmt:
    @mise exec -- nanolinter lint shell-format

# Lint GitHub Actions
[group('lint')]
lint-actions:
    @mise exec -- nanolinter lint actions

# Check license compliance
[group('lint')]
lint-license:
    @mise exec -- nanolinter lint license

# Lint containers
[group('lint')]
lint-container:
    @mise exec -- nanolinter lint container

# Skip XML linting (no XML files in this Rust project)
[group('lint')]
lint-xml:
    @echo "ⓘ No XML files in this project — skipping"

# Run all Rust linters (clippy; rustfmt check is a separate recipe)
[group('lint')]
lint-rust: _rust-toolchain-ready
    @mise exec -- nanolinter lint rust-clippy

# Run cargo clippy only (alternative entry point parallel to lint-rust)
[group('lint')]
lint-rust-clippy: _rust-toolchain-ready
    @mise exec -- nanolinter lint rust-clippy

# Check Rust workspace formatting through Nanolinter
[group('lint')]
lint-rust-fmt: _rust-toolchain-ready
    @mise exec -- nanolinter lint rust-format

# ==================================================================================== #
# LINT-FIX - Auto-fix code issues
# ==================================================================================== #

# ▪ Fix all auto-fixable issues
[group('lint-fix')]
lint-fix: lint-yaml-fix lint-markdown-fix lint-shell-fmt-fix lint-rust-fmt-fix
    #!/usr/bin/env bash
    set -euo pipefail
    printf '%s\n' "All auto-fixes completed"

# Fix YAML formatting
[group('lint-fix')]
lint-yaml-fix:
    @mise exec -- nanolinter lint yaml --fix

# Fix markdown formatting
[group('lint-fix')]
lint-markdown-fix:
    @mise exec -- nanolinter lint markdown --fix

# Fix shell formatting
[group('lint-fix')]
lint-shell-fmt-fix:
    @mise exec -- nanolinter lint shell-format --fix

# Fix Rust formatting
[group('lint-fix')]
lint-rust-fmt-fix: _rust-toolchain-ready
    @mise exec -- nanolinter lint rust-format --fix

# ==================================================================================== #
# SECURITY - Dependency auditing
# ==================================================================================== #

# Audit crate dependencies. Also available as a dedicated check —
# audit is slow and shouldn't gate `just lint-all`.
[group('security')]
cargo-audit: _rust-toolchain-ready
    @mise exec -- nanolinter lint rust-audit

# ==================================================================================== #
# TEST - Run tests
# ==================================================================================== #

# Run unit tests
[group('test')]
test:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo test --workspace --exclude integration-load-tests --lib 2>&1
    printf '%s\n' "All unit-tests are passing"

# Run unit tests and integration tests (no external dependencies)
[group('test')]
test-all:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo test --workspace --exclude integration-load-tests 2>&1
    printf '%s\n' "All unit and integration tests are passing"

# Run testcontainer integration tests (requires Docker)
[group('test')]
test-containers:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo test --workspace --exclude integration-load-tests --features hsm-worker/testcontainers,wallet-bff/testcontainers -- --test-threads=1 2>&1
    printf '%s\n' "All testcontainer tests are passing"

# Run all tests (requires Docker and SoftHSM)
[group('test')]
test-full:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo test --workspace --exclude integration-load-tests --features hsm-worker/testcontainers,wallet-bff/testcontainers -- --include-ignored --test-threads=1 2>&1
    printf '%s\n' "The full test suite is passing"

# ==================================================================================== #
# BUILD - Build project
# ==================================================================================== #

# ▪ Build all crates (release mode)
[group('build')]
build:
    #!/usr/bin/env bash
    set -euo pipefail
    printf '%s\n' "Building" "cargo build --release"
    for crate in {{ crates }}; do
        printf "  %s ... " "$crate"
        cargo build --release --manifest-path "$crate/Cargo.toml"
        printf "\033[32m✓\033[0m\n"
    done
    printf '%s\n' "Build completed"

# Clean build artifacts for all crates
[group('build')]
clean:
    #!/usr/bin/env bash
    set -euo pipefail
    printf '%s\n' "Cleaning" "cargo clean"
    for crate in {{ crates }}; do
        cargo clean --manifest-path "$crate/Cargo.toml"
    done
    printf '%s\n' "Clean completed"

# ==================================================================================== #
# INTERNAL
# ==================================================================================== #

# mise's core:rust skips rust-toolchain.toml's `components` — add them.
[private]
_rust-toolchain-ready:
    @rustup component add clippy rustfmt 2>/dev/null || true

set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# Run zero-PII repository privacy gate
privacy:
    python3 tools/check_privacy.py

# Format all workspace Rust crates
fmt:
    cargo fmt --all

# Check formatting without modifying files
fmt-check:
    cargo fmt --all -- --check

# Run workspace Clippy lints with warnings denied
lint:
    cargo clippy --workspace --all-targets -- -D warnings

# Run all workspace unit and integration tests
test:
    cargo test --workspace

# Run full verification gate (privacy, fmt, lint, check)
check: privacy fmt-check lint
    cargo check --workspace

# Build optimized release binaries
build-release: privacy
    cargo build --release --workspace

# Validate Freedesktop desktop entry and AppStream metainfo metadata
validate-metadata:
    desktop-file-validate packaging/io.github.rovrry.sumo-cube.desktop
    appstreamcli validate --no-net packaging/io.github.rovrry.sumo-cube.metainfo.xml

# Build Debian package for sumo-app
deb: privacy fmt-check lint test validate-metadata
    cargo deb -p sumo-app

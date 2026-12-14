#!/bin/sh
# Builds the app and runs the tests on Linux (aarch64 or x86_64, matching this machine)
# inside a throwaway Rust container. Build output stays in a Docker volume.
#   ./test/linux/check.sh
set -e
cd "$(dirname "$0")/../.."
docker run --rm -v "$PWD":/src:ro -v rdm-linux-target:/target -v rdm-linux-cargo:/usr/local/cargo/registry \
  -e CARGO_TARGET_DIR=/target -w /src rust:latest sh -c '
set -e
apt-get update -qq >/dev/null
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev libvulkan-dev libdbus-1-dev \
  libzstd-dev libssl-dev >/dev/null 2>&1
rustc --version
cargo build -p rdm-app
cargo test --workspace
'

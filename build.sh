#!/bin/sh
set -e
cd "$(dirname "$0")/launcher"

command -v cargo >/dev/null || { echo "Install Rust first: https://rustup.rs"; exit 1; }
command -v bun >/dev/null || { echo "Install Bun first: https://bun.sh"; exit 1; }
if ! pkg-config --exists alsa libudev webkit2gtk-4.1; then
    echo "Some libraries are missing. On Ubuntu:"
    echo "sudo apt install build-essential pkg-config libasound2-dev libudev-dev libwebkit2gtk-4.1-dev"
    exit 1
fi

bun install
bun tauri build --no-bundle

echo
echo "Done: $PWD/src-tauri/target/release/xbox-eos"

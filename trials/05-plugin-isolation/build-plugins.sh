#!/bin/sh
# Build the sample plugins the host tests load. Needs the WebAssembly targets:
#   rustup target add wasm32-wasip1 wasm32-wasip2 wasm32-unknown-unknown
set -eu
cd "$(dirname "$0")/plugins"
cargo build --release -p plugin-extism --target wasm32-wasip1
cargo build --release -p plugin-extism --target wasm32-unknown-unknown
cargo build --release -p plugin-component --target wasm32-wasip2

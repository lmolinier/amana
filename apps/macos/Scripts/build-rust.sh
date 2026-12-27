#!/bin/sh
# Builds the Amana client library and its Swift bindings into apps/macos/Generated.
# Run by Xcode before each build, and by hand before `xcodegen` (see README.md).
set -eu
HERE="$(cd "$(dirname "$0")/.." && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
OUT="$HERE/Generated"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
# Xcode runs this with a minimal PATH: look in the usual places, after what is already set.
export PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:$HOME/.cargo/bin"

cd "$ROOT"
cargo build --release -p amana-ffi
mkdir -p "$OUT/lib"
cp target/release/libamana_ffi.a "$OUT/lib/"
cargo run -q --release -p amana-ffi --bin uniffi-bindgen -- generate \
  --library target/release/libamana_ffi.a --language swift --out-dir "$OUT"
cp "$OUT/amana_ffiFFI.modulemap" "$OUT/module.modulemap"

# The node's own programs, which the app drives to host the community's backups (they go to
# Contents/Helpers, see project.yml).
cargo build --release -p amana --bins
mkdir -p "$OUT/helpers"
cp target/release/amana target/release/amanad packaging/service/amanad-service "$OUT/helpers/"

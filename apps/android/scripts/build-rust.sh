#!/bin/sh
# Builds the Amana client library for Android (arm64 devices and x86_64 emulators) and the
# Kotlin bindings, into apps/android/app/src/main.
set -eu
HERE="$(cd "$(dirname "$0")/.." && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
NDK="${ANDROID_NDK_HOME:-$(ls -d "$SDK"/ndk/* | sort -V | tail -1)}"
HOST="$(ls "$NDK/toolchains/llvm/prebuilt")"
BIN="$NDK/toolchains/llvm/prebuilt/$HOST/bin"
API=26
# A recent toolchain from rustup (the project needs Rust 1.91+), with the Android targets:
#   rustup toolchain install stable -t aarch64-linux-android -t x86_64-linux-android
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}"
export PATH="$HOME/.cargo/bin:$BIN:$PATH"

build() { # <rust target> <abi> <clang prefix>
  target="$1"; abi="$2"; clang="$3"
  up="$(echo "$target" | tr 'a-z-' 'A-Z_')"
  lower="$(echo "$target" | tr '-' '_')"
  export "CARGO_TARGET_${up}_LINKER=$BIN/${clang}${API}-clang"
  export "CC_${lower}=$BIN/${clang}${API}-clang"
  export "AR_${lower}=$BIN/llvm-ar"
  (cd "$ROOT" && cargo build --release -p amana-ffi --target "$target")
  mkdir -p "$HERE/app/src/main/jniLibs/$abi"
  cp "$ROOT/target/$target/release/libamana_ffi.so" "$HERE/app/src/main/jniLibs/$abi/"
}
build aarch64-linux-android arm64-v8a aarch64-linux-android
build x86_64-linux-android x86_64 x86_64-linux-android

# Bindings, generated from the library itself.
cd "$ROOT"
cargo build --release -p amana-ffi --bin uniffi-bindgen
cargo run -q --release -p amana-ffi --bin uniffi-bindgen -- generate \
  --library "target/aarch64-linux-android/release/libamana_ffi.so" --language kotlin \
  --out-dir "$HERE/app/src/main/generated"

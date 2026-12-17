#!/bin/sh
# Builds the Rust core for iOS (device and Apple-silicon Simulator) into
# ios/MessengerKit/messenger_ffiFFI.xcframework, and writes the Swift bindings next to it.
# Needs cargo on PATH and the aarch64-apple-ios and aarch64-apple-ios-sim targets.
set -eu
cd "$(dirname "$0")/.."
# A Homebrew-installed Rust may come first on PATH and has no iOS targets: use rustup's toolchain.
if command -v rustup >/dev/null 2>&1; then PATH="$(dirname "$(rustup which cargo)"):$PATH"; fi

# Rust and SQLCipher's C code must target the same iOS version as the app.
export IPHONEOS_DEPLOYMENT_TARGET=17.0
for target in aarch64-apple-ios aarch64-apple-ios-sim; do
    cargo rustc -p messenger-ffi --lib --release --target "$target" --crate-type staticlib
done

out=target/bindings/swift
rm -rf "$out" && mkdir -p "$out/headers"
cargo build -p messenger-ffi --lib
cargo run -q -p messenger-ffi --features bindgen --bin uniffi-bindgen -- \
    generate --library target/debug/libmessenger_ffi.dylib --language swift --out-dir "$out"
cp "$out/messenger_ffiFFI.h" "$out/headers/"
cp "$out/messenger_ffiFFI.modulemap" "$out/headers/module.modulemap"

kit=ios/MessengerKit
rm -rf "$kit/messenger_ffiFFI.xcframework"
xcodebuild -create-xcframework \
    -library target/aarch64-apple-ios/release/libmessenger_ffi.a -headers "$out/headers" \
    -library target/aarch64-apple-ios-sim/release/libmessenger_ffi.a -headers "$out/headers" \
    -output "$kit/messenger_ffiFFI.xcframework"
mkdir -p "$kit/Sources/MessengerFFI"
cp "$out/messenger_ffi.swift" "$kit/Sources/MessengerFFI/"

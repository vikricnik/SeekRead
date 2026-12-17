#!/bin/sh
# Builds the Rust core for Android (arm64: phones and Apple-silicon emulators) into
# android/app/src/main/jniLibs, and writes the Kotlin bindings.
# Needs cargo on PATH, the aarch64-linux-android target and the Android NDK.
set -eu
cd "$(dirname "$0")/.."
# A Homebrew-installed Rust may come first on PATH and has no Android targets: use rustup's toolchain.
if command -v rustup >/dev/null 2>&1; then PATH="$(dirname "$(rustup which cargo)"):$PATH"; fi

sdk="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
ndk="${ANDROID_NDK_HOME:-$sdk/ndk/$(ls "$sdk/ndk" | tail -1)}"
bin="$ndk/toolchains/llvm/prebuilt/darwin-x86_64/bin"
export CC_aarch64_linux_android="$bin/aarch64-linux-android26-clang"
export AR_aarch64_linux_android="$bin/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
export ANDROID_NDK_ROOT="$ndk" PATH="$bin:$PATH"  # for building OpenSSL, which SQLCipher needs here

cargo rustc -p messenger-ffi --lib --release --target aarch64-linux-android --crate-type cdylib
mkdir -p android/app/src/main/jniLibs/arm64-v8a
cp target/aarch64-linux-android/release/libmessenger_ffi.so android/app/src/main/jniLibs/arm64-v8a/

cargo build -p messenger-ffi --lib
# --no-format: the bindings are generated and git-ignored, so there is no point formatting them with ktlint.
cargo run -q -p messenger-ffi --features bindgen --bin uniffi-bindgen -- \
    generate --library target/debug/libmessenger_ffi.dylib --language kotlin --no-format --out-dir android/app/src/main/java

#!/usr/bin/env bash
# Run the silent C playback test on a booted Apple Silicon simulator.
set -euo pipefail
cd "$(dirname "$0")/.."
if command -v rustup >/dev/null 2>&1; then
    export PATH="$(dirname "$(rustup which cargo)"):$PATH"
fi
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"
target=aarch64-apple-ios-sim
cargo rustc --locked --release --target "$target" -p hifi-audio-ffi --lib --crate-type staticlib
dir="${CARGO_TARGET_DIR:-$PWD/target}/$target/release"
xcrun --sdk iphonesimulator clang -target "arm64-apple-ios$IPHONEOS_DEPLOYMENT_TARGET-simulator" \
    -Iffi/include tests/playback.c "$dir/libhifi_audio.a" \
    -framework Foundation -framework AudioToolbox -framework AVFoundation -o "$dir/sim-check"
xcrun simctl spawn --arch=arm64 "${1:-booted}" "$dir/sim-check"

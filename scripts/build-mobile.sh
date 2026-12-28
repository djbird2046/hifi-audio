#!/usr/bin/env bash
# Build and link-check a library for a native host. No packaging or upload.
set -euo pipefail
cd "$(dirname "$0")/.."
# A system package manager may install a host-only rustc ahead of rustup.
if command -v rustup >/dev/null 2>&1; then
    export PATH="$(dirname "$(rustup which cargo)"):$PATH"
fi
platform=${1:-}
features=(--no-default-features)
if [[ ${2:-} == --wavpack ]]; then
    features=(--features wavpack)
    export CMAKE_POLICY_VERSION_MINIMUM="${CMAKE_POLICY_VERSION_MINIMUM:-3.5}"
elif [[ -n ${2:-} ]]; then
    echo "Unknown option $2" >&2
    exit 2
fi

case "$platform" in
    android-arm64)
        target=aarch64-linux-android
        kind=cdylib
        : "${ANDROID_NDK_HOME:?set ANDROID_NDK_HOME to the NDK directory}"
        case "$(uname -s)" in
            Darwin) host=darwin-x86_64 ;;
            Linux) host=linux-x86_64 ;;
            *) echo "Unsupported NDK host" >&2; exit 2 ;;
        esac
        bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host/bin"
        export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$bin/aarch64-linux-android24-clang"
        export CMAKE_TOOLCHAIN_FILE_aarch64_linux_android="$PWD/scripts/android-arm64.cmake"
        export CC_aarch64_linux_android="$CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"
        export CXX_aarch64_linux_android="$bin/aarch64-linux-android24-clang++"
        export AR_aarch64_linux_android="$bin/llvm-ar"
        export BINDGEN_EXTRA_CLANG_ARGS_aarch64_linux_android="--sysroot=$bin/../sysroot -I$bin/../sysroot/usr/include/aarch64-linux-android"
        ;;
    ios-arm64)
        target=aarch64-apple-ios
        kind=staticlib
        export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"
        export BINDGEN_EXTRA_CLANG_ARGS_aarch64_apple_ios="-isysroot $(xcrun --sdk iphoneos --show-sdk-path)"
        ;;
    *) echo "Usage: $0 android-arm64|ios-arm64 [--wavpack]" >&2; exit 2 ;;
esac

if [[ "$(uname -s)" == Darwin ]]; then
    export LIBCLANG_PATH="${LIBCLANG_PATH:-$(xcode-select -p)/Toolchains/XcodeDefault.xctoolchain/usr/lib}"
fi

# Keep native dependency archives separate from builds for other targets.
out="$PWD/dist/$platform"
build="${CARGO_TARGET_DIR:-$PWD/target}/mobile-$platform"
mkdir -p "$out"
cargo rustc --locked --release -p hifi-audio-ffi --lib --crate-type "$kind" \
    --target "$target" --target-dir "$build" "${features[@]}"
dir="$build/$target/release"
cp ffi/include/hifi_audio.h "$out/"
if [[ "$kind" == cdylib ]]; then
    cp "$dir/libhifi_audio.so" "$out/"
    sdk="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$(dirname "$(dirname "$ANDROID_NDK_HOME")")}}"
    jarpath="${ANDROID_JAR:-$sdk/platforms/android-35/android.jar}"
    if [[ ! -f "$jarpath" ]]; then
        echo 'Set ANDROID_JAR to an Android SDK platform android.jar (API 34+)' >&2
        exit 1
    fi
    classes="$build/java"
    aar="$build/aar"
    mkdir -p "$classes" "$aar/jni/arm64-v8a"
    javac --release 8 -Xlint:-options -cp "$jarpath" -d "$classes" player/android/org/hifiaudio/AudioOutput.java
    jar cf "$aar/classes.jar" -C "$classes" org/hifiaudio
    cp player/android/{AndroidManifest.xml,proguard.txt} "$aar/"
    cp "$out/libhifi_audio.so" "$aar/jni/arm64-v8a/"
    jar cf "$out/hifi-audio.aar" -C "$aar" .
    "$CC_aarch64_linux_android" -I"$out" tests/ffi.c -L"$out" -lhifi_audio -o "$build/check"
else
    if [[ ${2:-} == --wavpack ]]; then
        # wavpack-sys emits a separate native archive. Ship a self-contained .a.
        libs=("$dir"/build/wavpack-sys-*/out/lib/libwavpack.a)
        if [[ ${#libs[@]} != 1 || ! -f ${libs[0]} ]]; then
            echo "Expected one WavPack archive in $dir/build" >&2
            exit 1
        fi
        xcrun libtool -static -no_warning_for_no_symbols -o "$out/libhifi_audio.a" "$dir/libhifi_audio.a" "${libs[0]}"
    else
        cp "$dir/libhifi_audio.a" "$out/"
    fi
    xcrun --sdk iphoneos clang -target "arm64-apple-ios$IPHONEOS_DEPLOYMENT_TARGET" \
        -I"$out" tests/ffi.c "$out/libhifi_audio.a" \
        -framework Foundation -framework AudioToolbox -framework AVFoundation -o "$build/check"
fi
echo "Link check passed. Library and header in $out"

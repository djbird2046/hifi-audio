#!/usr/bin/env bash
# Exercise the packaged ARM64 AAR on a named emulator. Installs a temporary
# instrumentation package, uses a silent WAV, then removes only that package.
set -euo pipefail
cd "$(dirname "$0")/.."
base="$PWD"
serial="${1:?pass the emulator serial, for example emulator-5554}"
: "${ANDROID_NDK_HOME:?set ANDROID_NDK_HOME}"
sdk="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$(dirname "$(dirname "$ANDROID_NDK_HOME")")}}"
build="$sdk/build-tools/${ANDROID_BUILD_TOOLS:-35.0.0}"
platform="${ANDROID_JAR:-$sdk/platforms/android-35/android.jar}"
adb=("$sdk/platform-tools/adb" -s "$serial")
case "$(uname -s)" in
    Darwin) host=darwin-x86_64 ;;
    Linux) host=linux-x86_64 ;;
    *) echo "Unsupported NDK host" >&2; exit 2 ;;
esac
ndk="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host/bin"
package=org.hifiaudio.localtest
if [[ "$("${adb[@]}" shell getprop ro.kernel.qemu | tr -d '\r')" != 1 ]]; then
    echo "Choose an Android emulator" >&2
    exit 1
fi
if "${adb[@]}" shell pm list packages "$package" | grep -q "^package:$package"; then
    echo "Test package already present, leaving it untouched" >&2
    exit 1
fi
mkdir -p target
work=$(mktemp -d "$base/target/arm64-smoke.XXXXXXXX")
cd "$work"
mkdir -p classes lib/arm64-v8a
unzip -oq "$base/dist/android-arm64/hifi-audio.aar" classes.jar jni/arm64-v8a/libhifi_audio.so
cp jni/arm64-v8a/libhifi_audio.so lib/arm64-v8a/
"$ndk/aarch64-linux-android24-clang" -O1 -shared -fPIC -I"$base/ffi/include" \
    "$base/tests/playback.c" "$base/tests/android/probe.c" -Llib/arm64-v8a -lhifi_audio \
    -Wl,-z,max-page-size=16384 -o lib/arm64-v8a/libcheck.so
javac --release 8 -Xlint:-options -cp "${platform}:classes.jar" -d classes "$base/tests/android/Playback.java"
"$build/d8" --min-api 24 --lib "$platform" --output . classes.jar classes/org/hifiaudio/localtest/Playback.class
"$build/aapt2" link -I "$platform" --manifest "$base/tests/android/AndroidManifest.xml" -o unsigned.apk
zip -q unsigned.apk classes.dex lib/arm64-v8a/*.so
"$build/zipalign" -f 4 unsigned.apk aligned.apk
keytool -genkeypair -keystore smoke.p12 -storepass localtest -alias ephemeral \
    -dname 'CN=LocalTest' -keyalg RSA -validity 5
"$build/apksigner" sign --ks smoke.p12 --ks-pass pass:localtest --out test.apk aligned.apk
"${adb[@]}" install --no-streaming test.apk
trap '"${adb[@]}" uninstall "$package"' EXIT
"${adb[@]}" shell am instrument -w "$package/.Playback" | tee result.txt
grep -q 'result=PASS' result.txt

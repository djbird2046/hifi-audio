#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked -p hifi-audio-ffi
dir="${CARGO_TARGET_DIR:-$PWD/target}/debug"
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -Iffi/include tests/ffi.c \
    -L"$dir" -lhifi_audio -Wl,-rpath,"$dir" -o "$dir/ffi-test"
"$dir/ffi-test" tests/data/ramp.flac tests/data/lossy.{mp3,m4a,aac,ogg,opus}

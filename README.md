# HiFi Audio

[中文说明](README-zh_CN.md)

Stream a local audio file as PCM or play it on Android, iOS, Windows or Linux. The same open call detects supported lossless and lossy encodings from the file. The decoder crate stays independent of output libraries. The player negotiates a device, feeds it from a bounded decode worker, handles backpressure and drains the final buffer. C hosts can use both APIs through the same library.

**Fidelity reporting** covers two boundaries. Compare decoded bytes against a reference with `hifi verify`. Use the player report to inspect the PCM submitted to the OS and the negotiated route. A matching rate or an exclusive endpoint cannot establish what reaches the DAC.

## Playback

Add the player to a Rust project from crates.io.

```sh
cargo add hifi-audio-player
```

To try this checkout's format support, use `hifi-audio-player = { path = "../hifi-audio/player" }` in a sibling project. From the HiFi Audio checkout on Windows or Linux, run the example with a local file and a valid device. [Rust player example](https://github.com/djbird2046/hifi-audio/blob/main/player/examples/play.rs)

```sh
cargo run --locked -p hifi-audio-player --example play -- track.flac hifi
# Linux ALSA hardware
cargo run --locked -p hifi-audio-player --example play -- track.flac strict hw:2,0
# Optional AgentOS shared path
cargo run --locked -p hifi-audio-player --features broker --example play -- track.flac standard broker:default
```

- `Standard` allows system mixing and rate conversion. It first submits the source encoding. If the shared endpoint rejects it, the player can convert to F32. This can reduce S32 and F64 precision.
- `HiFi` is the default. It requests a direct path or a matching iOS session rate. Shared fallback is reported. An unavailable explicit device can still fail.
- `BitPerfect` requires the decoded PCM format and rate on an exclusive or USB direct transport. Failure never selects a shared path.

`Player::open` prepares one file. `play` negotiates an endpoint. `pause` releases the endpoint and resumes from the estimated consumed frame on the next play. A seek uses absolute source frames and discards queued audio. Stop resets the position. Natural EOF drains the queue. Obtain the most recent report from `status()`. Position is approximate due to hardware latency. The application manages playlists, audio focus, background entitlements, media controls and resuming after interruptions.

From C or Flutter FFI call `hifi_player_open`, then `hifi_player_play`. Check `hifi_player_status` periodically, including after a successful start. Read `detail` for a fallback reason or a `HIFI_FAILED` error. A device rate of zero means unknown. Read `hifi_last_error()` on the same thread after a failed call. Serialize controls outside real-time callbacks and call `hifi_player_close` once. No PCM needs to cross into Dart.

### Platform setup

| Host | Device selection and setup |
|---|---|
| Android | Add the ARM64 AAR as an app dependency. Call `org.hifiaudio.AudioOutput.install(applicationContext)` once. The AAR includes the JNI library and mixer permission. AudioTrack uses the system route or a decimal AudioDeviceInfo ID. Strict playback requires Android 14+, an explicit USB output and a matching BIT_PERFECT mixer profile. |
| iOS | Link the static archive with Foundation, AudioToolbox and AVFoundation. The host sets the AVAudioSession category and route. Leave device unset. HiFi requests and reads back the active rate. AudioQueue cannot attest an unmixed path, so strict mode fails. Recheck status after interruptions and route changes. |
| Windows | Pass an IMMDevice endpoint ID or leave it unset. WASAPI probes the precise exclusive format. HiFi can fall back to shared rendering. Build a DLL on a host with MSVC and the Windows SDK using `cargo build --release --locked -p hifi-audio-ffi`. |
| Linux | Runtime ALSA uses `libasound.so.2`. Use the default PCM, the `pipewire` PCM if its plugin is installed, or `hw:CARD,DEV` for direct playback. Hardware parameters are checked after setup. HiFi may retry through `plughw` on the same device. |
| AgentOS | Build with `cargo build --release --locked -p hifi-audio-ffi --features broker`. Declare `native.audio` for `broker:default`. For `broker:hw:2,0` also declare `native.audio.exclusive`. The server must acknowledge exclusive mode. The Unix socket defaults to `/agentos-audio.sock`, overridable via `AGENTOS_AUDIO_SOCKET`. Progress uses the session submission clock. |

Native playback accepts mono FL (0x1), mono FC (0x4), and stereo FL/FR (0x3). Mono speaker routing depends on the backend and device. The broker also accepts explicit multichannel maps. Packed S24 uses three bytes per sample. Strict output may fail on devices that only accept 24 valid bits in a 32-bit container. Use the full-scale fixtures for byte tests and keep them off live speakers.

## Try it

Use Rust 1.85 or newer. The small fixtures are generated test patterns. The FLAC and ALAC files encode the same 24-bit stereo samples at 96 kHz.

```sh
cargo run --locked --bin hifi -- inspect tests/data/ramp.flac
cargo run --locked --bin hifi -- decode tests/data/ramp.flac reference.pcm
cargo run --locked --bin hifi -- verify tests/data/ramp.m4a reference.pcm
```

Expected result for the last command is `PCM matches the reference for all 10531 frames`.

- `inspect INPUT` reads metadata. Full decoding can still detect faulty packets.
- `decode INPUT NEW_FILE.pcm [START_FRAME [FRAME_COUNT]]` writes headerless PCM. The output must be a new file. Discard any partial output on error.
- `verify INPUT REFERENCE.pcm` compares every decoded byte and checks the length. Mismatch diagnostics use zero-based frames and channels. Supply an aligned reference in the exact same format, with no file header, leading silence or padding.

## Rust

Add the decoder to a Rust project from crates.io.

```sh
cargo add hifi-audio-core
```

To use this checkout from a sibling project, set `hifi-audio-core = { path = "../hifi-audio" }`. Pass any supported file path to `Decoder::open` and read its PCM format from `StreamInfo`. For a Rust app that both decodes and plays, `hifi-audio-player` exposes `Decoder` and `BufferedDecoder` alongside `Player`.

```rust
use hifi_audio_core::{Decoder, Error};

fn read_audio(path: &str, mut deliver: impl FnMut(&[u8])) -> Result<(), Error> {
    let mut decoder = Decoder::open(path)?;
    let stride = decoder.info().format.frame_bytes();
    let mut buf = vec![0; 2048 * stride];
    loop {
        let frames = decoder.read_frames(&mut buf)?;
        if frames == 0 { return Ok(()); }
        deliver(&buf[..frames * stride]);
    }
}
```

A frame contains one sample per channel. A stereo S24LE frame occupies six bytes. Sample order follows ascending WAVE speaker bits. `seek_to_frame(n)` makes frame n the next frame delivered. The exact end is a legal position. Requests past the end return an error without changing the cursor.

For read-ahead use `BufferedDecoder::new(decoder, 8192)?`. Its worker fills a ring with capacity measured in frames, limited to 64 MiB. Codec packets and scratch space are separate. `try_read_frames` returns `Ok(None)` when temporarily unavailable, `Ok(Some(0))` at EOF, or `Ok(Some(n))` for delivered frames. Partial reads are normal. A seek discards pending data and the worker services the most recent request. Open, seek and drop are control operations. Keep disk access, allocation and thread shutdown outside audio callbacks.

## Formats

| Input | Compression | Handling |
| --- | --- | --- |
| FLAC | Lossless | Symphonia with sample-accurate seek. Claxon can recover a complete CRC-checked last block before trailing metadata. |
| Linear PCM in WAV or AIFF | Uncompressed | Packed integers use U8, S16LE, S24LE or S32LE. Float stays F32LE or F64LE. Signed 8-bit input is biased to U8. |
| ALAC in MP4/M4A | Lossless | Read precision from the ALAC configuration. Reject packing that would discard significant bits. |
| Monkey’s Audio (APE) | Lossless | Little-endian 16/24/32-bit integer mono or stereo via ape-decoder. |
| WavPack | Lossless | Enable `wavpack` for non-hybrid integer streams via libwavpack. |
| MP3 | **Lossy** | Layer III with support for constant and variable bit rates. Apply encoder delay and padding when declared. |
| AAC-LC in MP4/M4A or ADTS (`.aac`) | **Lossy** | Mono or stereo. AAC can retain encoder priming when the demuxer does not expose it. |
| Ogg Vorbis | **Lossy** | Detect Vorbis from the Ogg stream headers. |
| Ogg Opus (`.opus` or `.ogg`) | **Lossy** | Decode at 48 kHz and apply Opus pre-skip and end trimming. |

All four lossy codecs are enabled by default and produce interleaved F32LE PCM. `BitPerfect` describes the transport of that decoded PCM. It leaves the source codec’s compression losses in place. Seeks use absolute output frames and decode some preceding packets to warm up the decoder. Decoded samples after a seek can differ slightly from a continuous decode.

A supported stream needs a determinable frame count, a stable rate and a representable layout of up to eight channels. ADTS and MP3 files without a reliable frame count are scanned at open time. HE-AAC, hybrid WavPack, DSD and unknown layouts are outside the supported range. The default decoders build without a native codec library. FFmpeg is used to generate test fixtures.

## Native hosts

Pass zero for synchronous decoding or pass the read-ahead capacity in frames. Serialize calls on a given handle. Check `hifi_abi_version()` before use. A read that returns `HIFI_PENDING` can be retried. [FFI build instructions](https://github.com/djbird2046/hifi-audio/tree/main/ffi) · [C header](https://github.com/djbird2046/hifi-audio/blob/main/ffi/include/hifi_audio.h) · [C example](tests/ffi.c)

```sh
rustup target add aarch64-linux-android aarch64-apple-ios
# Set ANDROID_NDK_HOME to the Android NDK root for the first command.
./scripts/build-mobile.sh android-arm64
./scripts/build-mobile.sh ios-arm64
```

Android packaging needs JDK 17+ and the SDK 35 platform by default. Set `ANDROID_JAR` to a different API 34+ platform android.jar if needed. The Android AAR includes its own copy of the native library. The scripts link a C client and place the library and header in `dist/android-arm64` (API 24) or `dist/ios-arm64` (device, iOS 15 by default, requires Xcode). Append `--wavpack` to include WavPack. The optional native build needs CMake, a C toolchain and libclang for bindgen. Use `CMAKE_POLICY_VERSION_MINIMUM=3.5` with CMake 4 when building from a parent project. Link checks do not exercise the device audio stack.

## Checks

```sh
cargo fmt --all -- --check
cargo test --locked --workspace
cargo test --locked --workspace --all-features
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
./scripts/test-ffi.sh
```

Tests cover lossless PCM fidelity, lossy decode and seek, partial frames, EOF, corrupt input, ring-buffer invalidation and C interoperability. Use `python3 scripts/fixtures.py` to regenerate the synthetic vectors with FFmpeg, including its libmp3lame and libopus encoders. Normal tests use the checked-in fixtures.

Playback tests cover partial writes, delayed data, drain and pause, strict format rejection, asynchronous device loss and optional broker sessions over a temporary Unix socket. Run `cargo test --locked -p hifi-audio-player --features broker -- --include-ignored` on Linux with ALSA's null PCM to exercise the real ALSA API. [The mobile smoke test](tests/playback.c) generates one second of zero-valued PCM and checks start, pause, seek, resume, EOF and strict rejection without a selected direct output.

After building the Android AAR, use `./scripts/test-android.sh emulator-5554` with the serial of a running ARM64 emulator. It installs an isolated instrumentation package and removes it on exit. The script defaults to SDK 35 and Build Tools 35.0.0. For an Apple Silicon simulator, install the `aarch64-apple-ios-sim` Rust target and run `./scripts/test-ios-sim.sh` with an optional simulator UDID.

## License

Copyright © 2026 djbird2046. Licensed under the [MIT License](LICENSE).

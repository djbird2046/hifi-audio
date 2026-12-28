# hifi-audio-ffi

C ABI for HiFi Audio's local audio decoder and native PCM player. C, C++, and Flutter FFI hosts link the native library and use its bundled header.

Both open functions detect the codec from the file and accept the same inputs as the Rust decoder. The lossy MP3, AAC-LC, Ogg Vorbis, and Ogg Opus decoders return interleaved `HIFI_F32_LE` PCM. `HifiInfo` reports the codec, sample rate, and frame size. [Supported formats](https://github.com/djbird2046/hifi-audio#formats)

## Build and link

Run this command from the unpacked crate to build the static and shared libraries in `target/release`.

```sh
cargo build --release
```

From the HiFi Audio checkout, run `cargo build --release --locked -p hifi-audio-ffi` at the workspace root. Include `hifi_audio.h` from the crate's `include/` directory or the checkout's `ffi/include/` directory and link against `hifi_audio`. Enable `wavpack` for WavPack decoding or `broker` for AgentOS audio output. [C header](include/hifi_audio.h) · [Mobile builds and feature requirements](https://github.com/djbird2046/hifi-audio#native-hosts)

## Use the C API

Check `hifi_abi_version()` against `HIFI_ABI_VERSION`. To decode, call `hifi_open`, read PCM frames with `hifi_read`, and release the handle with `hifi_close`. To play a file, call `hifi_player_open`, start playback with `hifi_player_play`, and poll `hifi_player_status` for completion or failure. Release the playback handle with `hifi_player_close`.

Serialize calls to each handle and keep playback controls outside real-time audio callbacks. After a synchronous error, read `hifi_last_error()` on the calling thread. [C client example](https://github.com/djbird2046/hifi-audio/blob/main/tests/ffi.c)

Licensed under the [MIT License](LICENSE).

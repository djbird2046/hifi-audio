# hifi-audio-player

Play local audio through ALSA on Linux, WASAPI on Windows, AudioTrack on Android, or AudioQueue on iOS. The player reads ahead in a bounded buffer, handles device backpressure, and drains queued audio at the end of a track.

`Player::open` accepts every format supported by the decoder through the same interface, including the lossy MP3, AAC-LC, Ogg Vorbis, and Ogg Opus formats. These codecs supply F32LE PCM to playback. [Supported formats](https://github.com/djbird2046/hifi-audio#formats)

Native playback accepts mono PCM labelled front left (FL) or front center (FC), and stereo FL/FR. Mono speaker routing depends on the backend and device.

`hifi_audio_player` also exports `Decoder` and `BufferedDecoder`, so projects that both read PCM and play files can use this crate for both.

## Install

Add the player to your Rust project from crates.io.

```sh
cargo add hifi-audio-player
```

For a sibling checkout, use `hifi-audio-player = { path = "../hifi-audio/player" }`. The optional `broker` feature enables AgentOS output on Linux and macOS. [Platform setup](https://github.com/djbird2046/hifi-audio#platform-setup)

## Play a file

On Windows or Linux, run the bundled example from the unpacked crate or from the checkout's `player` directory. Replace `track.flac` with a local file.

```sh
cargo run --example play -- track.flac hifi
```

`Player::open` prepares the file. Call `play` to negotiate the output and poll `status` to read the playback state, negotiated format, and any fallback reason. The example accepts `standard`, `hifi`, or `strict` followed by an optional device name. [Example source](examples/play.rs)

Licensed under the [MIT License](LICENSE).

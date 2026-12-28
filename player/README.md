# hifi-audio-player

Play local lossless audio through ALSA on Linux, WASAPI on Windows, AudioTrack on Android, or AudioQueue on iOS. The player reads ahead in a bounded buffer, handles device backpressure, and drains queued audio at the end of a track.

## Install

Once the crate is available on crates.io, add it to your Rust project.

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

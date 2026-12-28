# HiFi Audio

[English](README.md)

HiFi Audio 提供本地音频解码和原生 PCM 播放。同一个打开接口会从文件内容识别支持的有损和无损编码。纯解码使用 `hifi-audio-core`，播放使用 `hifi-audio-player`，C 和 Flutter FFI 宿主可以链接 `hifi-audio-ffi`。

**音质验证分为两部分。** 解码器可以逐字节比对参考 PCM。播放器报告应用提交的格式、系统输出模式、已知的设备采样率和降级原因。即使系统接受了独占请求，也需要在实际输出设备上另行验证数字信号。

## 原生播放

可以从 crates.io 为 Rust 项目添加播放器依赖。

```sh
cargo add hifi-audio-player
```

要使用当前源码的格式支持，可在同级项目中添加 `hifi-audio-player = { path = "../hifi-audio/player" }`。在 Linux 或 Windows 上，从 HiFi Audio 源码目录运行以下命令，将文件路径和设备名替换为本机的值。[完整播放示例](https://github.com/djbird2046/hifi-audio/blob/main/player/examples/play.rs)

```sh
cargo run --locked -p hifi-audio-player --example play -- track.flac hifi
# Linux 直接输出到指定 ALSA 设备
cargo run --locked -p hifi-audio-player --example play -- track.flac strict hw:2,0
# AgentOS 容器通过可选的 Broker 访问共享输出
cargo run --locked -p hifi-audio-player --features broker --example play -- track.flac standard broker:default
```

| 模式 | 行为 |
|---|---|
| `Standard` | 允许系统混音和采样率转换。优先提交原格式，必要时在共享路径转为 F32，S32 或 F64 可能损失精度。 |
| `HiFi`（默认） | 优先尝试设备直出或 iOS 会话采样率匹配。无法满足时尝试共享输出并记录原因。指定的设备不可用时可能失败。 |
| `BitPerfect` | 要求系统接受解码后的 PCM 格式和采样率，并提供独占或 USB 直出路径。条件不足即报错。 |

播放器在独立线程中输出，解码线程提前读取有限帧数。应用只发送控制命令，无需经 Dart 传输每块 PCM。打开文件不占用设备，`play` 时协商输出。`pause` 释放设备，恢复时根据已消费帧数的估计值重新定位并协商。`seek_to_frame` 使用绝对源帧，播放中定位会丢弃旧缓冲。`stop` 回到起点，正常结束会排空队列。暂停和系统输出时钟之间存在设备相关误差。

使用 C 接口时，依次调用 `hifi_player_open` 和 `hifi_player_play`，定期用 `hifi_player_status` 检查状态。同步调用失败时立即读取当前线程的 `hifi_last_error()`。异步出错时状态变为 `HIFI_FAILED`，原因在 `detail` 中。播放中该字段也用于报告降级。设备采样率 0 表示未知。串行调用同一句柄，最后调用一次 `hifi_player_close`。音频焦点、锁屏控制、后台权限、会话中断后的恢复和歌单由宿主管理。

### 平台接入

- **Android ARM64** 使用 AudioTrack。将 `dist/android-arm64/hifi-audio.aar` 加入应用依赖，启动时调用一次 `org.hifiaudio.AudioOutput.install(applicationContext)`。AAR 已包含原生库和混音器所需的权限声明。默认走系统路由，指定设备时传入十进制 AudioDeviceInfo ID。严格模式要求 Android 14 或以上、明确的 USB 设备和匹配的 `BIT_PERFECT` 配置。旧系统或不匹配的 DAC 可用 HiFi 模式。
- **iOS ARM64** 链接 `libhifi_audio.a`、Foundation、AudioToolbox 和 AVFoundation。宿主设置 AVAudioSession 类别并选择路由，设备参数传空。HiFi 请求源采样率并读取激活后的实际值。AudioQueue 路径无法确认无混音，严格模式返回不支持。路由变化或音频中断后应检查状态再恢复。
- **Windows x64** 使用 WASAPI。默认设备传空，也可传入 UTF-8 的 IMMDevice 端点 ID。独占模式检查完整 PCM 格式，驱动拒绝后 HiFi 可尝试共享模式。在装有 MSVC 与 Windows SDK 的机器上执行 `cargo build --release --locked -p hifi-audio-ffi` 可生成 DLL。
- **Linux ARM64 / x64** 运行时加载 `libasound.so.2`。传空使用 ALSA `default`。安装相应插件后可传 `pipewire`。独占必须指定 `hw:CARD,DEV`，并回读设备参数。HiFi 允许在同一设备回退到 `plughw`。用 `cargo build --release --locked -p hifi-audio-ffi --features broker` 构建带可选 Broker 的动态库。
- **AgentOS** 启用 `broker` 功能并声明 `native.audio`。共享模式指定 `broker:default`，独占模式另需 `native.audio.exclusive` 并指定类似 `broker:hw:2,0` 的设备。请求通过 `AGENTOS_AUDIO_SOCKET` 指定的 Unix 套接字发送，缺省为 `/agentos-audio.sock`。独占要求服务端明确确认 `exclusive`，不自动切换其他设备。此路径用主机会话提交时间估计进度。

本机播放接受单声道 FL（0x1）、单声道 FC（0x4）和双声道 FL/FR（0x3）。单声道的扬声器路由取决于后端和设备。Broker 可传递有明确声道布局的多声道 PCM。24 位整数使用每样本 3 字节的紧凑格式。只支持 32 位容器的设备可能会拒绝严格播放。测试向量用于字节校验，避免直接用耳机播放满幅测试信号。

## 快速体验

需要 Rust 1.85 或更新版本。以下两份合成测试文件包含相同的 24 位、96 kHz 双声道数据，分别使用 FLAC 和 ALAC 编码。

```sh
cargo run --locked --bin hifi -- inspect tests/data/ramp.flac
cargo run --locked --bin hifi -- decode tests/data/ramp.flac reference.pcm
cargo run --locked --bin hifi -- verify tests/data/ramp.m4a reference.pcm
```

最后一条命令应显示 `PCM matches the reference for all 10531 frames`。

| 命令 | 用途 |
| --- | --- |
| `inspect INPUT` | 查看编码、采样率、PCM 格式、声道及总帧数。完整性需要通过解码检查。 |
| `decode INPUT NEW_FILE.pcm [起始帧 [帧数]]` | 导出全部或指定区间的裸 PCM。拒绝覆盖已有文件。中途报错时请丢弃不完整的输出。 |
| `verify INPUT REFERENCE.pcm` | 逐字节比较解码结果和参考 PCM，检查长度，报告首个差异的帧和声道，两者从 0 开始计数。 |

参考文件需要和解码结果对齐，使用相同的位深、字节序和声道顺序，不能包含文件头或额外静音。波形相似、采样率相同都不足以证明逐样本一致。

## 文件格式

| 输入 | 压缩类型 | 支持范围 |
| --- | --- | --- |
| FLAC | 无损 | Symphonia 解码和定位。尾部有额外数据时，可用 Claxon 复核最后一个完整音频块的 CRC 和帧数。 |
| WAV、AIFF 线性 PCM | 未压缩 | 整数输出为 U8、S16LE、S24LE、S32LE，浮点保留 F32LE 或 F64LE。8 位有符号数据平移为 U8。 |
| MP4/M4A 内的 ALAC | 无损 | 读取 ALAC 实际精度，打包时检查会被移除的填充位。 |
| APE | 无损 | 小端 16、24、32 位整数，单声道或双声道。 |
| WavPack | 无损 | 通过 `wavpack` 功能读取非混合模式的整数音频。 |
| MP3 | **有损** | 支持 Layer III 的固定和可变码率，并按文件提供的元数据裁掉编码延迟与填充。 |
| MP4/M4A 或 ADTS（`.aac`）内的 AAC-LC | **有损** | 单声道或双声道。输出沿用解封装器提供的时间轴，可能保留开头的编码预热帧。 |
| Ogg Vorbis | **有损** | 通过 Ogg 流头识别 Vorbis。 |
| Ogg Opus（`.opus` 或 `.ogg`） | **有损** | 以 48 kHz 解码，跳过 Opus 头部声明的预跳过帧，并裁掉末尾填充。 |

四种有损编码默认启用，输出交错排列的 F32LE PCM。`BitPerfect` 指解码后的 PCM 按协商格式送入系统输出，源文件的压缩损失仍然存在。定位使用绝对 PCM 帧，并预解码之前的一小段音频。跳转后的样本值可能与连续解码略有差异。

音频需要有可确定的总帧数、稳定的采样率及可识别的声道布局，最多支持 8 声道。ADTS 和没有可靠帧数的 MP3 会在打开时扫描压缩包。当前支持范围不包含 HE-AAC、混合模式 WavPack、DSD 和未知声道布局。默认解码器无需额外的系统编解码库，FFmpeg 仅用于生成测试文件。

## 接入

可以从 crates.io 为 Rust 项目添加解码器依赖。

```sh
cargo add hifi-audio-core
```

使用同级源码目录时，可添加 `hifi-audio-core = { path = "../hifi-audio" }`。同时需要解码和播放的 Rust 应用只需依赖 `hifi-audio-player`，它也导出了 `Decoder` 和 `BufferedDecoder`。Rust 调用方把文件路径传给 `Decoder::open` 或 `Player::open`。C 和 Flutter 宿主使用 `hifi_open` 或 `hifi_player_open`。读取 PCM 时根据接口返回的格式处理缓冲。[Rust 示例](README.md#rust) · [FFI 构建说明](https://github.com/djbird2046/hifi-audio/tree/main/ffi) · [C 头文件](https://github.com/djbird2046/hifi-audio/blob/main/ffi/include/hifi_audio.h) · [C 调用测试](tests/ffi.c)

- 一帧包含每个声道各一个样本。交错排列的双声道 S24LE 每帧占 6 字节，声道顺序按照 WAVE 声道掩码从低位到高位排列。
- `Decoder::read_frames` 同步返回本次读到的帧数。一次可以少于请求量，返回 0 才表示结束。
- `BufferedDecoder::new(decoder, 8192)` 创建后台解码线程。参数为环形缓冲区容量，单位为帧。容量上限 64 MiB，解码器和临时工作区另外占用内存。
- `try_read_frames` 返回 `Ok(None)` 表示暂时无数据，`Ok(Some(0))` 表示结束。调用方自行决定如何处理缓冲不足。
- `seek_to_frame(n)` 将下次读取的位置设为第 n 帧，允许定位到文件末尾。后台模式会清空旧数据并执行最新请求。遇到错误时可重新定位或关闭。
- C 接口可用于 Flutter FFI 或原生宿主。对同一句柄串行操作。打开、定位、关闭等控制操作放在音频回调之外。

## 构建和验证

```sh
cargo test --locked --workspace
cargo test --locked --workspace --all-features
./scripts/test-ffi.sh
rustup target add aarch64-linux-android aarch64-apple-ios
./scripts/build-mobile.sh android-arm64 --wavpack
./scripts/build-mobile.sh ios-arm64 --wavpack
```

Android 需要设置 `ANDROID_NDK_HOME` 和 JDK 17 或更高版本，脚本默认使用 SDK 35 的 android.jar，可通过 `ANDROID_JAR` 指定 API 34 或更新版本的文件。最低运行版本为 API 24。iOS 使用 Xcode，默认最低版本 15，目标为 ARM64 真机。去掉 `--wavpack` 可关闭 WavPack 支持。启用 WavPack 需要 CMake、C 编译器和 libclang。在其他工程中使用 CMake 4 构建此依赖时，可设置 `CMAKE_POLICY_VERSION_MINIMUM=3.5`。

脚本会链接一个 C 客户端，并将头文件及库输出到 `dist/android-arm64` 或 `dist/ios-arm64`。常规测试使用随库提供的合成样本，覆盖无损逐字节校验、有损解码、定位和 C 接口。用 `python3 scripts/fixtures.py` 可重新生成样本，此步骤需要带 libmp3lame 和 libopus 编码器的 FFmpeg。

Linux 安装 ALSA 后可运行 `cargo test --locked -p hifi-audio-player --features broker -- --include-ignored`，通过 ALSA null 空设备和临时 Unix 套接字验证播放与 Broker 协议。移动端的[静音测试](tests/playback.c)会生成一秒全零采样，检查暂停、定位、恢复、自然结束和严格模式拒绝。先构建 Android AAR，再用本机 ARM64 模拟器的序列号运行 `./scripts/test-android.sh emulator-5554`。脚本默认使用 SDK 35 和 Build Tools 35.0.0，临时安装独立测试包并在退出时卸载。Apple Silicon 上安装 `aarch64-apple-ios-sim` Rust 目标后可运行 `./scripts/test-ios-sim.sh`，可选参数为已启动模拟器的 UDID。

## 许可证

版权所有 © 2026 djbird2046，采用 [MIT 许可证](LICENSE)。

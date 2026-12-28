use super::*;
use crate::{Backend, Mode, PcmFormat, Route, SampleFormat, output::Opened};
use std::{io::Write, sync::Mutex};

const RAMP_FLAC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/ramp.flac");
const MONO_FL_PCM: &[u8] = &[0x00, 0x80, 0xff, 0x7f, 0x01, 0x00, 0xff, 0xff];

fn mono_fl_wav() -> tempfile::NamedTempFile {
    let data_size = MONO_FL_PCM.len() as u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((60 + data_size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(40u32.to_le_bytes());
    bytes.extend(0xfffeu16.to_le_bytes()); // WAVE_FORMAT_EXTENSIBLE
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(48000u32.to_le_bytes());
    bytes.extend(96000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(22u16.to_le_bytes()); // Extension size
    bytes.extend(16u16.to_le_bytes()); // Valid bits
    bytes.extend(0x1u32.to_le_bytes()); // Front left
    bytes.extend([1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]); // PCM subtype
    bytes.extend(b"data");
    bytes.extend(data_size.to_le_bytes());
    bytes.extend(MONO_FL_PCM);
    let mut file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    file
}

fn src() -> Decoder {
    Decoder::open(RAMP_FLAC).unwrap()
}
fn await_state(p: &Player, state: State) -> Status {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = p.status().unwrap();
        if status.state == state {
            return status;
        }
        assert!(
            Instant::now() < deadline && status.state != State::Failed,
            "{status:?}"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

static CAPTURE: Mutex<Vec<u8>> = Mutex::new(Vec::new());
struct Partial {
    calls: usize,
}
impl Sink for Partial {
    fn queued(&mut self) -> Result<u64> {
        Ok(0)
    }
    fn write(&mut self, b: &[u8]) -> Result<usize> {
        self.calls += 1;
        if self.calls % 7 == 0 {
            return Ok(0);
        }
        let n = (b.len() / 6).min(43);
        CAPTURE.lock().unwrap().extend_from_slice(&b[..n * 6]);
        Ok(n)
    }
    fn drained(&mut self) -> Result<bool> {
        self.calls += 1;
        Ok(self.calls % 4 == 0)
    }
}

#[test]
fn partial_writes_and_backpressure_preserve_exact_bytes_through_eof() {
    let p = Player::using(
        src(),
        Options {
            mode: Mode::BitPerfect,
            device: None,
        },
        |fmt, _, mode| {
            assert_eq!(mode, Mode::BitPerfect);
            Ok(Opened {
                sink: Box::new(Partial { calls: 0 }),
                backend: Backend::Alsa,
                route: Route::Exclusive,
                device_rate: Some(fmt.sample_rate),
            })
        },
    )
    .unwrap();
    p.seek_to_frame(123).unwrap();
    p.play().unwrap();
    let status = await_state(&p, State::Finished);
    assert_eq!(status.position, status.source.total_frames);
    let mut d = src();
    d.seek_to_frame(123).unwrap();
    let mut expected = vec![];
    let mut buf = [0; 1200];
    loop {
        let n = d.read_frames(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        expected.extend_from_slice(&buf[..n * 6]);
    }
    assert_eq!(*CAPTURE.lock().unwrap(), expected);
    p.play().unwrap();
    await_state(&p, State::Finished);
    assert_eq!(CAPTURE.lock().unwrap().len(), expected.len() + 10531 * 6);
}

struct Blocked;
impl Sink for Blocked {
    fn queued(&mut self) -> Result<u64> {
        Ok(0)
    }
    fn write(&mut self, _: &[u8]) -> Result<usize> {
        Ok(0)
    }
}
fn shared(_: PcmFormat, _: Option<&str>, _: Mode) -> Result<Opened> {
    Ok(Opened {
        sink: Box::new(Blocked),
        backend: Backend::AudioQueue,
        route: Route::Shared,
        device_rate: Some(48000),
    })
}

#[test]
fn mono_front_left_wav_preserves_layout_and_samples() {
    struct MonoOutput(usize);
    impl Sink for MonoOutput {
        fn queued(&mut self) -> Result<u64> {
            Ok(0)
        }
        fn write(&mut self, pcm: &[u8]) -> Result<usize> {
            let end = self.0 + pcm.len();
            assert_eq!(pcm, &MONO_FL_PCM[self.0..end]);
            self.0 = end;
            Ok(pcm.len() / 2)
        }
    }

    let file = mono_fl_wav();
    let p = Player::using(
        Decoder::open(file.path()).unwrap(),
        Options {
            mode: Mode::Standard,
            device: None,
        },
        |fmt, _, _| {
            assert_eq!(fmt.channels(), 1);
            assert_eq!(fmt.channel_mask, 0x1);
            assert_eq!(fmt.sample_rate, 48000);
            assert_eq!(fmt.sample_format, SampleFormat::S16Le);
            Ok(Opened {
                sink: Box::new(MonoOutput(0)),
                backend: Backend::Alsa,
                route: Route::Shared,
                device_rate: Some(fmt.sample_rate),
            })
        },
    )
    .unwrap();
    let status = p.play().unwrap();
    assert_eq!(status.output.unwrap().submitted, status.source.format);
    assert_eq!(
        await_state(&p, State::Finished).position,
        (MONO_FL_PCM.len() / 2) as u64
    );
}

#[test]
fn opus_file_uses_the_same_playback_transport() {
    struct FloatOutput;
    impl Sink for FloatOutput {
        fn queued(&mut self) -> Result<u64> {
            Ok(0)
        }
        fn write(&mut self, pcm: &[u8]) -> Result<usize> {
            assert_eq!(pcm.len() % 8, 0);
            Ok(pcm.len() / 8)
        }
    }

    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/lossy.opus");
    let p = Player::using(
        crate::Decoder::open(path).unwrap(),
        Options {
            mode: Mode::Standard,
            device: None,
        },
        |fmt, _, _| {
            assert_eq!(fmt.sample_rate, 48000);
            assert_eq!(fmt.sample_format, SampleFormat::F32Le);
            Ok(Opened {
                sink: Box::new(FloatOutput),
                backend: Backend::Alsa,
                route: Route::Shared,
                device_rate: Some(48000),
            })
        },
    )
    .unwrap();
    let source = p.status().unwrap().source;
    assert_eq!(source.codec, crate::Codec::Opus);
    p.seek_to_frame(30151).unwrap();
    assert_eq!(p.play().unwrap().output.unwrap().submitted, source.format);
    assert_eq!(
        await_state(&p, State::Finished).position,
        source.total_frames
    );
}

#[test]
fn seek_while_full_and_pause_stop_are_responsive() {
    let p = Player::using(
        src(),
        Options {
            mode: Mode::Standard,
            device: None,
        },
        shared,
    )
    .unwrap();
    p.play().unwrap();
    p.seek_to_frame(7500).unwrap();
    assert!(p.seek_to_frame(20_000).is_err());
    let s = p.status().unwrap();
    assert_eq!((s.state, s.position), (State::Playing, 7500));
    assert_eq!(p.pause().unwrap().state, State::Paused);
    assert_eq!(p.play().unwrap().position, 7500);
    assert_eq!(p.seek_to_frame(10531).unwrap().state, State::Finished);
    assert_eq!(p.stop().unwrap().position, 0);
}

#[test]
fn strict_never_accepts_shared_route_rate_change_or_fallback() {
    for id in ["shared", "different", "unknown", "reject"] {
        let p = Player::using(
            src(),
            Options {
                mode: Mode::BitPerfect,
                device: Some(id.into()),
            },
            |fmt, device, mode| {
                assert_eq!(mode, Mode::BitPerfect);
                let mut sink = shared(fmt, device, mode)?;
                match device.unwrap() {
                    "different" => sink.route = Route::Exclusive,
                    "unknown" => {
                        sink.route = Route::Exclusive;
                        sink.device_rate = None;
                    }
                    "shared" => sink.device_rate = Some(fmt.sample_rate),
                    _ => return Err(Error::Unavailable("busy".into())),
                }
                Ok(sink)
            },
        )
        .unwrap();
        assert!(matches!(p.play(), Err(Error::Unavailable(_))));
        assert_eq!(p.status().unwrap().state, State::Failed);
    }
}

#[test]
fn hifi_reports_output_conversion_and_unavailable_direct_route() {
    let p = Player::using(src(), Options::default(), |fmt, id, mode| {
        if mode != Mode::Standard {
            return Err(Error::Unavailable("busy".into()));
        }
        if fmt.sample_format != SampleFormat::F32Le {
            return Err(Error::Unavailable("needs float".into()));
        }
        shared(fmt, id, mode)
    })
    .unwrap();
    let path = p.play().unwrap().output.unwrap();
    assert_eq!(path.submitted.sample_format, SampleFormat::F32Le);
    assert_eq!(path.fallback.as_deref(), Some("busy / needs float"));
    let mut b = vec![];
    output::to_float(
        &[0, 0, 128, 255, 255, 127, 0, 0, 0],
        SampleFormat::S24Le,
        &mut b,
    );
    assert_eq!(
        b,
        [-1_f32, 8388607. / 8388608., 0.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>()
    );
}

#[test]
fn late_device_loss_is_visible_and_never_retries_on_a_different_device() {
    struct Lost;
    impl Sink for Lost {
        fn write(&mut self, _: &[u8]) -> Result<usize> {
            Err(Error::Output("unplugged".into()))
        }
        fn queued(&mut self) -> Result<u64> {
            Ok(0)
        }
    }
    let p = Player::using(src(), Options::default(), |_, _, _| {
        Ok(Opened {
            sink: Box::new(Lost),
            backend: Backend::Wasapi,
            route: Route::Exclusive,
            device_rate: Some(96000),
        })
    })
    .unwrap();
    p.play().unwrap();
    assert!(
        await_state(&p, State::Failed)
            .error
            .unwrap()
            .contains("unplugged")
    );
    assert_eq!(p.stop().unwrap().state, State::Stopped);
}

#[cfg(target_os = "linux")]
#[test]
fn alsa_null_cannot_be_used_as_an_exclusive_device() {
    let p = Player::open(
        RAMP_FLAC,
        Options {
            mode: Mode::BitPerfect,
            device: Some("null".into()),
        },
    )
    .unwrap();
    assert!(matches!(p.play(), Err(Error::Unavailable(_))));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs libasound.so.2 and an ALSA null PCM"]
fn alsa_null_plays_real_pcm() {
    let mono = mono_fl_wav();
    for (file, mask, frames) in [
        (Path::new(RAMP_FLAC), 0x3, 10531),
        (mono.path(), 0x1, (MONO_FL_PCM.len() / 2) as u64),
    ] {
        let p = Player::open(
            file,
            Options {
                mode: Mode::HiFi,
                device: Some("null".into()),
            },
        )
        .unwrap();
        let path = p.play().unwrap().output.unwrap();
        assert_eq!(path.backend, Backend::Alsa);
        assert_eq!(path.route, Route::Shared);
        assert_eq!(path.submitted.channel_mask, mask);
        assert!(path.fallback.is_some());
        assert_eq!(await_state(&p, State::Finished).position, frames);
    }
}

#[test]
fn pause_while_draining_resumes_from_played_frames() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DRAINING: AtomicBool = AtomicBool::new(false);
    struct Tail;
    impl Sink for Tail {
        fn write(&mut self, pcm: &[u8]) -> Result<usize> {
            Ok(pcm.len() / 6)
        }
        fn queued(&mut self) -> Result<u64> {
            Ok(if DRAINING.load(Ordering::Acquire) {
                42
            } else {
                2048
            })
        }
        fn drained(&mut self) -> Result<bool> {
            DRAINING.store(true, Ordering::Release);
            Ok(false)
        }
    }
    let p = Player::using(src(), Options::default(), |_, _, _| {
        Ok(Opened {
            sink: Box::new(Tail),
            backend: Backend::Wasapi,
            route: Route::Exclusive,
            device_rate: Some(96000),
        })
    })
    .unwrap();
    p.play().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !DRAINING.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(p.pause().unwrap().position, 10531 - 42);
}

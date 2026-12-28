use hifi_audio_core::{BufferedDecoder, Codec, Decoder, Error, SampleFormat};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

fn ramp(samples: i32, bits: u32) -> Vec<u8> {
    let limit = 1_i32 << (bits - 1);
    let edge = [-limit, limit - 1, 0, -1, 1, 255, -256, 256];
    let mut result = Vec::new();
    for n in 0..samples {
        let x = edge
            .get(n as usize)
            .copied()
            .unwrap_or((n * 257) % (2 * limit) - limit);
        result.extend_from_slice(&x.to_le_bytes()[..bits as usize / 8]);
    }
    result
}

fn wav(code: u16, bits: u16, data: &[u8]) -> tempfile::NamedTempFile {
    let mut f = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
    let stride = bits / 8;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + data.len() as u32).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(code.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(48000u32.to_le_bytes());
    bytes.extend((48000 * stride as u32).to_le_bytes());
    bytes.extend(stride.to_le_bytes());
    bytes.extend(bits.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend((data.len() as u32).to_le_bytes());
    bytes.extend(data);
    f.write_all(&bytes).unwrap();
    f
}

fn read_to_end(d: &mut Decoder) -> Vec<u8> {
    let stride = d.info().format.frame_bytes();
    let mut bytes = Vec::new();
    let mut buffer = vec![0x5a; 113 * stride + stride - 1];
    loop {
        let start = d.position();
        let n = d.read_frames(&mut buffer).unwrap();
        assert_eq!(d.position(), start + n as u64);
        assert!(n <= 113);
        if n == 0 {
            break;
        }
        bytes.extend(&buffer[..n * stride]);
        assert!(buffer[n * stride..].iter().all(|&b| b == 0x5a));
        buffer.fill(0x5a);
    }
    assert_eq!(d.position(), d.info().total_frames);
    assert_eq!(d.read_frames(&mut buffer).unwrap(), 0);
    bytes
}

#[test]
fn lossy_files_report_and_seek_their_playable_frames() {
    let cases = [
        ("lossy.mp3", Codec::Mp3, 62611),
        ("lossy-no-xing.mp3", Codec::Mp3, 64512),
        ("lossy.m4a", Codec::Aac, 63635),
        ("lossy.aac", Codec::Aac, 64512),
        ("lossy.ogg", Codec::Vorbis, 62656),
        ("lossy.opus", Codec::Opus, 62611),
    ];
    for (name, codec, frames) in cases {
        let mut decoder = Decoder::open(fixture(name)).unwrap();
        let info = decoder.info();
        assert_eq!((info.codec, info.total_frames), (codec, frames), "{name}");
        assert_eq!(info.format.sample_rate, 48000, "{name}");
        assert_eq!(info.format.channel_mask, 3, "{name}");
        assert_eq!(info.format.sample_format, SampleFormat::F32Le, "{name}");

        let pcm = read_to_end(&mut decoder);
        let stride = info.format.frame_bytes();
        assert_eq!(pcm.len(), frames as usize * stride, "{name}");
        let samples = pcm
            .chunks_exact(4)
            .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()));
        assert!(samples.clone().all(f32::is_finite), "{name}");
        assert!(samples.clone().any(|value| value.abs() > 0.05), "{name}");

        for start in [frames - 143, 317, 27431, 0, 48011] {
            decoder
                .seek_to_frame(start)
                .unwrap_or_else(|error| panic!("{name} seek to frame {start}: {error}"));
            assert_eq!(decoder.position(), start, "{name}");
            let mut buffer = [0; 97 * 8];
            let count = decoder.read_frames(&mut buffer).unwrap();
            assert!(count > 0, "{name}");
            let offset = start as usize * stride;
            let reference = &pcm[offset..offset + count * stride];
            for (actual, expected) in buffer[..count * stride]
                .chunks_exact(4)
                .zip(reference.chunks_exact(4))
            {
                let actual = f32::from_le_bytes(actual.try_into().unwrap());
                let expected = f32::from_le_bytes(expected.try_into().unwrap());
                // A reset lossy decoder may converge to slightly different
                // samples after preroll. A shifted frame is still an error.
                assert!(
                    (actual - expected).abs() < 0.01,
                    "{name} at frame {start}: {actual} != {expected}"
                );
            }
        }
        decoder.seek_to_frame(frames).unwrap();
        assert_eq!(decoder.read_frames(&mut [0; 8]).unwrap(), 0, "{name}");
    }
}

#[test]
fn ogg_opus_is_detected_from_bytes() {
    let mut file = tempfile::Builder::new().suffix(".ogg").tempfile().unwrap();
    file.write_all(&std::fs::read(fixture("lossy.opus")).unwrap())
        .unwrap();
    let decoder = Decoder::open(file.path()).unwrap();
    assert_eq!(decoder.info().codec, Codec::Opus);
}

#[test]
fn mono_mp3_and_short_opus_use_front_center() {
    for (name, codec, rate, frames) in [
        ("lossy-mono.mp3", Codec::Mp3, 22050, 10584),
        ("lossy-short.opus", Codec::Opus, 48000, 240),
    ] {
        let mut decoder = Decoder::open(fixture(name)).unwrap();
        let info = decoder.info();
        assert_eq!((info.codec, info.total_frames), (codec, frames), "{name}");
        assert_eq!(info.format.sample_rate, rate, "{name}");
        assert_eq!(info.format.channel_mask, 0x4, "{name}");
        assert_eq!(
            read_to_end(&mut decoder).len(),
            frames as usize * 4,
            "{name}"
        );
    }
}

#[test]
fn opus_surround_uses_wave_speaker_order() {
    let mut decoder = Decoder::open(fixture("lossy-surround.opus")).unwrap();
    let info = decoder.info();
    assert_eq!(info.codec, Codec::Opus);
    assert_eq!(info.format.channel_mask, 0x3f);
    assert_eq!(info.total_frames, 13440);
    let pcm = read_to_end(&mut decoder);
    let frequencies = [293, 421, 544, 79, 671, 755];
    for (channel, expected) in frequencies.into_iter().enumerate() {
        let power = |hz| {
            let mut real = 0.0;
            let mut imag = 0.0;
            for (index, frame) in pcm.chunks_exact(24).enumerate().skip(960) {
                let sample = f32::from_le_bytes(frame[channel * 4..][..4].try_into().unwrap());
                let phase = std::f64::consts::TAU * hz as f64 * index as f64 / 48000.0;
                let (sin, cos) = phase.sin_cos();
                real += f64::from(sample) * cos;
                imag += f64::from(sample) * sin;
            }
            real * real + imag * imag
        };
        let strongest = frequencies
            .into_iter()
            .map(|hz| (hz, power(hz)))
            .max_by(|(_, left), (_, right)| left.total_cmp(right))
            .unwrap();
        assert_eq!(
            strongest.0, expected,
            "wrong frequency in channel {channel}"
        );
    }
}

#[test]
fn hi_res_decodes_and_repeated_seeks_preserve_every_bit() {
    let pcm = ramp(10531 * 2, 24);
    for (name, codec) in [("ramp.flac", Codec::Flac), ("ramp.m4a", Codec::Alac)] {
        let mut d = Decoder::open(fixture(name)).unwrap();
        let info = d.info();
        assert_eq!(info.codec, codec);
        assert_eq!(info.format.sample_rate, 96000);
        assert_eq!(info.format.sample_format, SampleFormat::S24Le);
        assert_eq!(info.format.channel_mask, 3);
        assert_eq!(info.format.frame_bytes(), 6);
        assert_eq!(info.total_frames, 10531);
        assert_eq!(read_to_end(&mut d), pcm);
        for frame in [9216, 0, 8192, 577, 10531, 10530, 8191, 4096, 4095, 1] {
            d.seek_to_frame(frame).unwrap();
            assert_eq!(d.position(), frame);
            assert_eq!(
                read_to_end(&mut d),
                pcm[frame as usize * 6..],
                "{name} at {frame}"
            );
        }
    }
}

#[test]
fn flac_matches_independent_claxon_decoder() {
    let mut r = claxon::FlacReader::open(fixture("ramp.flac")).unwrap();
    let mut pcm = Vec::new();
    for sample in r.samples() {
        pcm.extend(&sample.unwrap().to_le_bytes()[..3]);
    }
    let mut d = Decoder::open(fixture("ramp.flac")).unwrap();
    assert_eq!(read_to_end(&mut d), pcm);
}

#[test]
fn mono_aiff_is_exact_little_endian() {
    let mut d = Decoder::open(fixture("ramp.aiff")).unwrap();
    assert_eq!(d.info().format.channel_mask, 4);
    assert_eq!(d.info().format.sample_rate, 44100);
    assert_eq!(read_to_end(&mut d), ramp(319, 16));
}

#[test]
fn wav_preserves_float_bit_patterns_and_integer_extremes() {
    for (code, sample) in [
        (1, SampleFormat::U8),
        (1, SampleFormat::S16Le),
        (1, SampleFormat::S24Le),
        (1, SampleFormat::S32Le),
        (3, SampleFormat::F32Le),
        (3, SampleFormat::F64Le),
    ] {
        let mut data: Vec<_> = (0u8..=255).collect();
        data.extend(0u8..=255);
        data.extend(0u8..=255);
        let f = wav(code, sample.bits() as u16, &data);
        let mut d = Decoder::open(f.path()).unwrap();
        assert_eq!(d.info().format.sample_format, sample);
        assert_eq!(read_to_end(&mut d), data);
    }
}

#[test]
fn invalid_requests_do_not_consume_data() {
    let mut d = Decoder::open(fixture("ramp.m4a")).unwrap();
    let mut first = [0; 7];
    assert_eq!(d.read_frames(&mut first).unwrap(), 1);
    assert!(matches!(
        d.read_frames(&mut [0; 5]),
        Err(Error::BufferTooSmall)
    ));
    assert!(matches!(
        d.seek_to_frame(u64::MAX),
        Err(Error::OutOfRange { .. })
    ));
    assert_eq!(d.position(), 1);
    assert_eq!(read_to_end(&mut d), ramp(21062, 24)[6..]);
}

#[test]
fn ape_checks_two_packets_and_exact_seek() {
    let mut d = Decoder::open(fixture("silence.ape")).unwrap();
    assert_eq!(d.info().codec, Codec::Ape);
    assert_eq!(read_to_end(&mut d), vec![0; 1097 * 4]);
    for frame in [1024, 0, 1023, 1096] {
        d.seek_to_frame(frame).unwrap();
        assert_eq!(read_to_end(&mut d), vec![0; (1097 - frame) as usize * 4]);
    }
}

#[cfg(feature = "wavpack")]
#[test]
fn lossless_wavpack_and_seek() {
    let mut d = Decoder::open(fixture("ramp.wv")).unwrap();
    assert_eq!(d.info().codec, Codec::WavPack);
    let pcm = ramp(1003 * 2, 16);
    assert_eq!(read_to_end(&mut d), pcm);
    d.seek_to_frame(855).unwrap();
    assert_eq!(read_to_end(&mut d), pcm[855 * 4..]);
}

#[cfg(not(feature = "wavpack"))]
#[test]
fn disabled_wavpack_is_explicit() {
    assert!(matches!(
        Decoder::open(fixture("ramp.wv")),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn corrupt_and_unsupported_input_is_not_substituted() {
    // A-law WAVE is compressed with loss, despite the filename.
    let f = wav(6, 8, &[0; 128]);
    assert!(Decoder::open(f.path()).is_err());
    let mut f = tempfile::Builder::new().suffix(".flac").tempfile().unwrap();
    f.write_all(b"not a FLAC file").unwrap();
    assert!(Decoder::open(f.path()).is_err());
    let mut ape = std::fs::read(fixture("silence.ape")).unwrap();
    ape[84] ^= 1;
    let mut f = tempfile::NamedTempFile::new().unwrap();
    f.write_all(&ape).unwrap();
    let mut d = Decoder::open(f.path()).unwrap();
    let mut bytes = [99; 128];
    assert!(d.read_frames(&mut bytes).is_err());
    assert_eq!(bytes, [99; 128]);
    assert_eq!(d.position(), 0);
    assert!(matches!(d.read_frames(&mut bytes), Err(Error::NeedsSeek)));
    d.seek_to_frame(1024).unwrap();
    assert_eq!(read_to_end(&mut d), vec![0; 73 * 4]);
}

fn poll(d: &mut BufferedDecoder, dst: &mut [u8]) -> usize {
    let start = Instant::now();
    loop {
        if let Some(n) = d.try_read_frames(dst).unwrap() {
            return n;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "worker stalled");
        std::thread::yield_now();
    }
}

#[test]
fn ring_wrap_and_seek_flush_old_packets() {
    let pcm = ramp(21062, 24);
    let mut d = BufferedDecoder::new(Decoder::open(fixture("ramp.flac")).unwrap(), 137).unwrap();
    let mut buf = [0; 53 * 6 + 1];
    assert!(matches!(
        d.try_read_frames(&mut []),
        Err(Error::BufferTooSmall)
    ));
    for frame in [0, 8191, 0, 10530, 1, 10531, 9123] {
        for stale in [50, 9003, 2, 10531] {
            d.seek_to_frame(stale).unwrap();
        }
        d.seek_to_frame(frame).unwrap();
        assert!(d.seek_to_frame(10532).is_err());
        assert_eq!(d.position(), frame);
        let mut bytes = Vec::new();
        loop {
            let n = poll(&mut d, &mut buf);
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n * 6]);
        }
        assert_eq!(bytes, pcm[frame as usize * 6..]);
        assert_eq!(d.position(), 10531);
    }
}

#[test]
fn bounded_read_ahead_rejects_invalid_capacities() {
    for cap in [0, usize::MAX] {
        assert!(BufferedDecoder::new(Decoder::open(fixture("ramp.aiff")).unwrap(), cap).is_err());
    }
}

#[test]
fn flac_tail_must_be_complete_even_with_trailing_metadata() {
    let original = std::fs::read(fixture("ramp.flac")).unwrap();
    let mut good = tempfile::NamedTempFile::new().unwrap();
    good.write_all(&original).unwrap();
    good.write_all(b"non-frame trailer").unwrap();
    let mut d = Decoder::open(good.path()).unwrap();
    assert_eq!(read_to_end(&mut d), ramp(21062, 24));
    d.seek_to_frame(10400).unwrap();
    assert_eq!(read_to_end(&mut d), ramp(21062, 24)[10400 * 6..]);

    for mut data in [original.clone(), original[..original.len() - 1].to_vec()] {
        if data.len() == original.len() {
            *data.last_mut().unwrap() ^= 1;
        }
        let mut bad = tempfile::NamedTempFile::new().unwrap();
        bad.write_all(&data).unwrap();
        let mut d = Decoder::open(bad.path()).unwrap();
        let mut buf = [0; 1024];
        while let Ok(n) = d.read_frames(&mut buf) {
            assert_ne!(n, 0, "damaged stream was silently accepted");
        }
        assert!(d.position() < d.info().total_frames);
    }
}

#[test]
fn buffered_error_is_reported_and_a_later_seek_can_recover() {
    let mut data = std::fs::read(fixture("silence.ape")).unwrap();
    data[84] ^= 1;
    let mut f = tempfile::NamedTempFile::new().unwrap();
    f.write_all(&data).unwrap();
    let mut d = BufferedDecoder::new(Decoder::open(f.path()).unwrap(), 7).unwrap();
    let mut buf = [1; 32];
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match d.try_read_frames(&mut buf) {
            Ok(None) => std::thread::yield_now(),
            Err(Error::Decode(_)) => break,
            r => panic!("unexpected result {r:?}"),
        }
        assert!(Instant::now() < deadline);
    }
    assert_eq!(d.position(), 0);
    assert_eq!(buf, [1; 32]);
    d.seek_to_frame(1024).unwrap();
    assert_eq!(poll(&mut d, &mut buf), 7);
    assert_eq!(buf[..28], [0; 28]);
}

#[test]
fn many_wav_seeks_across_packet_boundaries() {
    let pcm = ramp(100003, 24);
    let f = wav(1, 24, &pcm);
    let mut d = Decoder::open(f.path()).unwrap();
    for i in 0..250 {
        let frame = i * 17147 % 100003;
        d.seek_to_frame(frame as u64).unwrap();
        let mut buf = [0; 397];
        let n = d.read_frames(&mut buf).unwrap();
        assert_ne!(n, 0);
        assert_eq!(buf[..n * 3], pcm[frame * 3..(frame + n) * 3]);
    }
}

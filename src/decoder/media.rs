//! Symphonia supplies packet boundaries, native seeking and planar samples.
//! Never pass integer samples through a float mixer or a 16-bit intermediate.
mod lossy;

use std::{fs::File, io::Seek, path::Path};
use symphonia::{
    core::{
        audio::{Audio, Channels, GenericAudioBufferRef},
        codecs::audio::{AudioCodecParameters, AudioDecoder, well_known::*},
        formats::{FormatReader, SeekMode, SeekTo, TrackType, probe::Hint},
        io::MediaSourceStream,
        packet::Packet,
        units::{TimeBase, Timestamp},
    },
    default::{get_codecs, get_probe},
};
use symphonia_common::apple::audio::alac::MagicCookie;

use super::Packets;
use crate::{Codec, Error, PcmFormat, Result, SampleFormat, StreamInfo};

type Reader = Box<dyn FormatReader>;

struct Media {
    reader: Reader,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    format: PcmFormat,
    samples: Vec<i32>,
    flac_source: Option<File>,
    total_frames: u64,
}

fn encoding(params: &AudioCodecParameters) -> Result<(Codec, SampleFormat)> {
    use SampleFormat::*;
    let fmt = match params.codec {
        CODEC_ID_FLAC => {
            let bits = params
                .bits_per_sample
                .ok_or(Error::Invalid("FLAC missing bit depth"))?;
            return Ok((Codec::Flac, SampleFormat::integer(bits)?));
        }
        CODEC_ID_ALAC => {
            // MP4's sample entry may advertise 16 even for a 24-bit ALAC track.
            let data = params
                .extra_data
                .as_deref()
                .ok_or(Error::Invalid("ALAC configuration"))?;
            let cookie = MagicCookie::read(data).map_err(Error::decode)?;
            return Ok((Codec::Alac, SampleFormat::integer(cookie.bit_depth.into())?));
        }
        CODEC_ID_MP3 => return Ok((Codec::Mp3, F32Le)),
        CODEC_ID_AAC => return Ok((Codec::Aac, F32Le)),
        CODEC_ID_VORBIS => return Ok((Codec::Vorbis, F32Le)),
        CODEC_ID_OPUS => return Ok((Codec::Opus, F32Le)),
        CODEC_ID_PCM_U8 | CODEC_ID_PCM_S8 => U8,
        CODEC_ID_PCM_S16LE | CODEC_ID_PCM_S16BE => S16Le,
        CODEC_ID_PCM_S24LE | CODEC_ID_PCM_S24BE => S24Le,
        CODEC_ID_PCM_S32LE | CODEC_ID_PCM_S32BE => S32Le,
        CODEC_ID_PCM_F32LE | CODEC_ID_PCM_F32BE => F32Le,
        CODEC_ID_PCM_F64LE | CODEC_ID_PCM_F64BE => F64Le,
        _ => return Err(Error::Unsupported("unsupported audio codec")),
    };
    if params
        .bits_per_sample
        .is_some_and(|bits| bits != fmt.bits())
    {
        return Err(Error::Unsupported("PCM with non-native sample width"));
    }
    Ok((Codec::Pcm, fmt))
}

fn format(rate: u32, channels: &Channels, sample: SampleFormat) -> Result<PcmFormat> {
    let mask = match channels {
        Channels::Positioned(p) if p.bits() >> 18 == 0 => p.bits() as u32,
        Channels::Discrete(1 | 2) => 0,
        _ => return Err(Error::Unsupported("unknown speaker positions")),
    };
    PcmFormat::new(rate, channels.count() as u32, mask, sample)
}

pub(super) fn open(file: File, path: &Path) -> Result<(StreamInfo, Box<dyn Packets>)> {
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let reader = probe_reader(&file, &hint)?;
    let track = reader
        .default_track(TrackType::Audio)
        .ok_or(Error::Unsupported("no audio track"))?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or(Error::Invalid("missing codec information"))?;
    let (codec, sample) = encoding(params)?;
    if matches!(codec, Codec::Mp3 | Codec::Aac | Codec::Vorbis | Codec::Opus) {
        let track = track.clone();
        return lossy::open(file, reader, &track, codec);
    }
    let decoder = get_codecs()
        .make_audio_decoder(params, &Default::default())
        .map_err(Error::decode)?;
    let format = decoder_format(&*decoder, sample)?;
    let rate = format.sample_rate;
    if track.start_ts.get() != 0
        || track
            .time_base
            .is_some_and(|tb| Some(tb) != TimeBase::try_from_recip(rate))
    {
        return Err(Error::Unsupported("time base does not match PCM frames"));
    }
    let info = StreamInfo {
        codec,
        format,
        total_frames: track
            .num_frames
            .ok_or(Error::Unsupported("unknown frame count"))?,
    };
    let media = Media {
        track: track.id,
        decoder,
        reader,
        format,
        samples: Vec::new(),
        flac_source: (codec == Codec::Flac).then_some(file),
        total_frames: info.total_frames,
    };
    Ok((info, Box::new(media)))
}

fn decoder_format(decoder: &dyn AudioDecoder, sample: SampleFormat) -> Result<PcmFormat> {
    let params = decoder.codec_params();
    let rate = params
        .sample_rate
        .ok_or(Error::Invalid("missing sample rate"))?;
    let channels = params
        .channels
        .as_ref()
        .ok_or(Error::Invalid("missing channel layout"))?;
    format(rate, channels, sample)
}

fn probe_reader(file: &File, hint: &Hint) -> Result<Reader> {
    let stream = MediaSourceStream::new(Box::new(file.try_clone()?), Default::default());
    get_probe()
        .probe(hint, stream, Default::default(), Default::default())
        .map_err(Error::decode)
}

fn rewind_reader(file: &mut File) -> Result<Reader> {
    file.rewind()?;
    probe_reader(file, &Hint::new())
}

fn next_track_packet(
    reader: &mut dyn FormatReader,
    track: u32,
) -> symphonia::core::errors::Result<Option<Packet>> {
    loop {
        match reader.next_packet()? {
            Some(packet) if packet.track_id != track => continue,
            packet => return Ok(packet),
        }
    }
}

// Some encoders append non-frame data to FLAC. If the demuxer cannot
// delimit the last packet, decode exactly one CRC-checked frame at the
// expected offset. A truncated packet or a gap must still be an error.
fn last_flac_block(
    file: &mut File,
    start: u64,
    total: u64,
    format: PcmFormat,
    out: &mut Vec<u8>,
) -> Result<()> {
    let mut reader = rewind_reader(file)?;
    if start > 0 {
        let to = SeekTo::Timestamp {
            ts: Timestamp::new(start as i64),
            track_id: 0,
        };
        let at = reader.seek(SeekMode::Accurate, to).map_err(Error::decode)?;
        if at.actual_ts.get() != start as i64 {
            return Err(Error::Invalid("discontinuous FLAC tail"));
        }
    }
    let input = claxon::input::BufferedReader::new(reader.into_inner());
    let block = claxon::frame::FrameReader::new(input)
        .read_next_or_eof(Vec::new())
        .map_err(Error::decode)?
        .ok_or(Error::Invalid("missing final FLAC frame"))?;
    if block.channels() != format.channels() || start + u64::from(block.duration()) != total {
        return Err(Error::Invalid("incomplete final FLAC frame"));
    }
    let bits = format.sample_format.bits();
    let limit = 1i64 << (bits - 1);
    for i in 0..block.duration() {
        for ch in 0..block.channels() {
            let value = block.sample(ch, i);
            if !(-limit..limit).contains(&i64::from(value)) {
                return Err(Error::Invalid("FLAC tail exceeds declared precision"));
            }
            if bits == 8 {
                out.push((value as u8) ^ 0x80);
            } else {
                out.extend_from_slice(&value.to_le_bytes()[..bits as usize / 8]);
            }
        }
    }
    Ok(())
}

impl Packets for Media {
    fn seek(&mut self, frame: u64) -> Result<u64> {
        // Symphonia 0.6.1 can retain a previous FLAC frame header when a
        // seek lands exactly on a sync word. Re-probe the same open file
        // before using its seek table, without reopening a replaceable path.
        if let Some(source) = &mut self.flac_source {
            self.reader = rewind_reader(source)?;
            if frame == 0 {
                self.decoder.reset();
                return Ok(0);
            }
        }
        let target = SeekTo::Timestamp {
            ts: Timestamp::new(frame as i64),
            track_id: self.track,
        };
        let at = self
            .reader
            .seek(SeekMode::Accurate, target)
            .map_err(Error::decode)?;
        self.decoder.reset();
        u64::try_from(at.actual_ts.get()).map_err(|_| Error::Invalid("negative seek position"))
    }

    fn decode(&mut self, start: u64, out: &mut Vec<u8>) -> Result<()> {
        let packet = match next_track_packet(&mut *self.reader, self.track) {
            Ok(Some(packet)) => packet,
            Err(symphonia::core::errors::Error::IoError(e))
                if e.kind() != std::io::ErrorKind::UnexpectedEof =>
            {
                return Err(Error::Io(e));
            }
            Ok(None) | Err(symphonia::core::errors::Error::IoError(_)) => {
                if let Some(file) = &mut self.flac_source {
                    return last_flac_block(file, start, self.total_frames, self.format, out);
                }
                return Err(Error::Invalid("truncated audio stream"));
            }
            Err(e) => return Err(Error::decode(e)),
        };
        if packet.pts.get() != start as i64 {
            return Err(Error::Invalid("non-contiguous packet timeline"));
        }
        let decoded = self.decoder.decode(&packet).map_err(Error::decode)?;
        let spec = decoded.spec();
        let sample = self.format.sample_format;
        if format(spec.rate(), spec.channels(), sample)? != self.format {
            return Err(Error::Invalid("audio format changed within track"));
        }
        if decoded.frames() as u64 != packet.dur.get() {
            return Err(Error::Invalid("packet frame count mismatch"));
        }

        use GenericAudioBufferRef as Buf;
        use SampleFormat::*;
        match (&decoded, sample) {
            // ALAC and FLAC place the valid bits at the top of each i32.
            (Buf::S32(buf), U8 | S16Le | S24Le) => {
                buf.copy_to_vec_interleaved(&mut self.samples);
                pack_aligned(&self.samples, sample, out)?;
            }
            (Buf::S8(_), U8)
            | (Buf::U8(_), U8)
            | (Buf::S16(_), S16Le)
            | (Buf::S24(_), S24Le)
            | (Buf::S32(_), S32Le)
            | (Buf::F32(_), F32Le)
            | (Buf::F64(_), F64Le) => {
                decoded.copy_bytes_to_vec_interleaved(out);
                if matches!(decoded, Buf::S8(_)) {
                    for byte in out {
                        *byte ^= 0x80;
                    }
                } else if cfg!(target_endian = "big") {
                    for bytes in out.chunks_exact_mut((sample.bits() / 8) as usize) {
                        bytes.reverse();
                    }
                }
            }
            _ => return Err(Error::Invalid("unexpected decoder precision")),
        }
        Ok(())
    }
}

fn pack_aligned(samples: &[i32], format: SampleFormat, out: &mut Vec<u8>) -> Result<()> {
    let width = (format.bits() / 8) as usize;
    let shift = 32 - format.bits();
    let mask = (1_u32 << shift) - 1;
    out.reserve(samples.len() * width);
    for &sample in samples {
        if sample as u32 & mask != 0 {
            return Err(Error::Invalid(
                "packing would discard significant sample bits",
            ));
        }
        let bytes = sample.to_le_bytes();
        if width == 1 {
            out.push(bytes[3] ^ 0x80);
        } else {
            out.extend_from_slice(&bytes[4 - width..]);
        }
    }
    Ok(())
}

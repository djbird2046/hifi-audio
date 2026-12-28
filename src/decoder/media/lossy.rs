use std::fs::File;

use symphonia::{
    core::{
        audio::GenericAudioBufferRef,
        codecs::audio::AudioDecoder,
        errors::Error as MediaError,
        formats::{
            FormatReader, SeekMode, SeekTo, Track,
            well_known::{FORMAT_ID_ADTS, FORMAT_ID_OGG},
        },
        packet::Packet,
        units::{Duration, TimeBase, Timestamp},
    },
    default::get_codecs,
};

use super::{Packets, Reader, decoder_format, format, next_track_packet, rewind_reader};
use crate::{Codec, Error, PcmFormat, Result, SampleFormat, StreamInfo};

struct Lossy {
    source: File,
    reader: Reader,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    codec: Codec,
    format: PcmFormat,
    start_ts: i64,
    end_ts: i64,
}

pub(super) fn open(
    mut source: File,
    mut reader: Reader,
    track: &Track,
    codec: Codec,
) -> Result<(StreamInfo, Box<dyn Packets>)> {
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or(Error::Invalid("missing codec information"))?;
    let (decoder, pre_skip): (Box<dyn AudioDecoder>, i64) = if codec == Codec::Opus {
        let decoder = symphonia_opus::OpusDecoder::try_new(params, &Default::default())
            .map_err(Error::decode)?;
        let pre_skip = i64::from(decoder.pre_skip());
        (Box::new(decoder), pre_skip)
    } else {
        (
            get_codecs()
                .make_audio_decoder(params, &Default::default())
                .map_err(Error::decode)?,
            0,
        )
    };
    let format = normalize_mono(decoder_format(&*decoder, SampleFormat::F32Le)?);
    if track
        .time_base
        .is_some_and(|base| Some(base) != TimeBase::try_from_recip(format.sample_rate))
    {
        return Err(Error::Unsupported("time base does not match PCM frames"));
    }

    let container = reader.format_info().format;
    let stream_start = track.start_ts.get().max(0);
    // Ogg granule positions are on the original sample clock. OpusHead
    // pre-skip moves the first playable frame on that clock.
    let start_ts = track
        .start_ts
        .get()
        .checked_add(pre_skip)
        .ok_or(Error::Invalid("invalid first audio frame"))?
        .max(0);
    let end_ts = if container == FORMAT_ID_ADTS
        || (codec == Codec::Mp3 && (track.delay.is_none() || track.num_frames.is_none()))
    {
        // ADTS and MP3 without gapless metadata can report a bitrate estimate.
        // Count compressed packets without decoding or retaining them.
        let frames_per_packet = if codec == Codec::Mp3 {
            // MPEG-1 Layer III carries 1152 frames, MPEG-2/2.5 carries 576.
            if format.sample_rate >= 32_000 {
                1152
            } else {
                576
            }
        } else {
            1024
        };
        let end = scan_end(&mut *reader, track.id, frames_per_packet)?;
        reader = rewind_reader(&mut source)?;
        end
    } else {
        let frames = track
            .num_frames
            .ok_or(Error::Unsupported("unknown frame count"))?;
        let end = i64::try_from(frames).map_err(|_| Error::Invalid("invalid audio frame count"))?;
        if container == FORMAT_ID_OGG {
            end
        } else {
            stream_start
                .checked_add(end)
                .ok_or(Error::Invalid("invalid last audio frame"))?
        }
    };
    let total_frames = end_ts
        .checked_sub(start_ts)
        .and_then(|frames| u64::try_from(frames).ok())
        .ok_or(Error::Invalid("invalid audio frame count"))?;
    let info = StreamInfo {
        codec,
        format,
        total_frames,
    };
    Ok((
        info,
        Box::new(Lossy {
            source,
            reader,
            decoder,
            track: track.id,
            codec,
            format,
            start_ts,
            end_ts,
        }),
    ))
}

fn read_packet(reader: &mut dyn FormatReader, track: u32) -> Result<Option<Packet>> {
    match next_track_packet(reader, track) {
        Ok(Some(packet)) if packet.data.is_empty() => Err(Error::Invalid("empty audio packet")),
        Ok(packet) => Ok(packet),
        Err(MediaError::IoError(error)) => Err(Error::Io(error)),
        Err(error) => Err(Error::decode(error)),
    }
}

fn scan_end(reader: &mut dyn FormatReader, track: u32, frames_per_packet: i64) -> Result<i64> {
    let mut end = None;
    while let Some(packet) = read_packet(reader, track)? {
        let pts = packet.pts.get();
        if end.is_some_and(|expected| pts != expected) {
            return Err(Error::Invalid("non-contiguous packet timeline"));
        }
        end = Some(
            pts.checked_add(frames_per_packet)
                .ok_or(Error::Invalid("audio frame count overflow"))?,
        );
    }
    end.ok_or(Error::Invalid("missing audio packets"))
}

fn normalize_mono(mut format: PcmFormat) -> PcmFormat {
    // MP3 and Ogg headers can describe mono as front left, while the decoder
    // or output backend represents the single channel as front center.
    if format.channels() == 1 {
        format.channel_mask = 0x4;
    }
    format
}

fn reorder_opus_channels(pcm: &mut [u8], channels: u32) {
    // Opus mapping family 1 supplies Vorbis-order planes. Map each WAVE
    // channel index to its Vorbis source (RFC 7845, section 5.1.1.2).
    let order: &[usize] = match channels {
        3 => &[0, 2, 1],
        5 => &[0, 2, 1, 3, 4],
        6 => &[0, 2, 1, 5, 3, 4],
        7 => &[0, 2, 1, 6, 5, 3, 4],
        8 => &[0, 2, 1, 7, 5, 6, 3, 4],
        _ => return,
    };
    let mut source = [0; 8 * 4];
    for frame in pcm.chunks_exact_mut(order.len() * 4) {
        source[..frame.len()].copy_from_slice(frame);
        for (sample, &index) in frame.chunks_exact_mut(4).zip(order) {
            sample.copy_from_slice(&source[index * 4..index * 4 + 4]);
        }
    }
}

impl Lossy {
    fn rewind(&mut self) -> Result<()> {
        self.reader = rewind_reader(&mut self.source)?;
        self.decoder.reset();
        Ok(())
    }
}

impl Packets for Lossy {
    fn seek(&mut self, frame: u64) -> Result<u64> {
        // Start from a fresh reader so seeking still works after reading the
        // final packet. Position before the request to warm decoder state.
        self.rewind()?;
        let preroll = u64::from(self.format.sample_rate / 4);
        if frame <= preroll {
            return Ok(0);
        }
        let requested = self.start_ts + frame as i64;
        let seek = self.reader.seek(
            SeekMode::Accurate,
            SeekTo::Timestamp {
                ts: Timestamp::new(requested - preroll as i64),
                track_id: self.track,
            },
        );
        let Ok(seek) = seek else {
            // A demuxer can reject a valid position when its own estimate is
            // shorter than the packet count. Replay the stream in that case.
            self.rewind()?;
            return Ok(0);
        };
        let mut anchor = seek.actual_ts.get();
        if self.codec == Codec::Vorbis {
            // Vorbis needs a preceding window. After reset the first packet
            // initializes that window and does not furnish its usual PCM.
            let primer = read_packet(&mut *self.reader, self.track)?
                .ok_or(Error::Invalid("missing Vorbis seek preroll"))?;
            self.decoder.decode(&primer).map_err(Error::decode)?;
            anchor = primer
                .pts
                .checked_add(primer.block_dur())
                .ok_or(Error::Invalid("invalid Vorbis seek position"))?
                .get();
        }
        if anchor > requested {
            self.rewind()?;
            return Ok(0);
        }
        Ok(anchor.saturating_sub(self.start_ts).max(0) as u64)
    }

    fn decode(&mut self, start: u64, out: &mut Vec<u8>) -> Result<()> {
        let expected_ts = self.start_ts + start as i64;
        loop {
            let mut packet = read_packet(&mut *self.reader, self.track)?
                .ok_or(Error::Invalid("truncated audio stream"))?;
            if self.codec == Codec::Mp3 {
                // Use the playable timestamp range below. The demuxer may
                // otherwise trim against an estimated, shorter MP3 duration.
                packet.trim_start = Duration::ZERO;
                packet.trim_end = Duration::ZERO;
            }

            let decoded = self.decoder.decode(&packet).map_err(Error::decode)?;
            let spec = decoded.spec();
            if !matches!(decoded, GenericAudioBufferRef::F32(_))
                || normalize_mono(format(spec.rate(), spec.channels(), SampleFormat::F32Le)?)
                    != self.format
            {
                return Err(Error::Invalid("audio format changed within track"));
            }
            let frames = if self.codec == Codec::Mp3 {
                decoded.frames()
            } else {
                usize::try_from(packet.dur.get())
                    .map_err(|_| Error::Invalid("invalid audio packet duration"))?
            };
            let packet_ts = packet
                .pts
                .checked_add(packet.trim_start)
                .ok_or(Error::Invalid("invalid audio packet timestamp"))?
                .get();
            // The Vorbis decoder already removes its packet trim.
            let first_sample = if self.codec == Codec::Vorbis {
                0
            } else {
                usize::try_from(packet.trim_start.get())
                    .map_err(|_| Error::Invalid("invalid audio packet trim"))?
            };
            if first_sample > decoded.frames() || frames > decoded.frames() - first_sample {
                return Err(Error::Invalid("packet frame count mismatch"));
            }

            let packet_end = packet_ts
                .checked_add(frames as i64)
                .ok_or(Error::Invalid("invalid audio packet timestamp"))?;
            let kept_start = packet_ts.max(self.start_ts);
            let kept_end = packet_end.min(self.end_ts);
            if kept_start >= kept_end {
                continue;
            }
            if kept_start != expected_ts {
                return Err(Error::Invalid("non-contiguous packet timeline"));
            }

            let stride = self.format.frame_bytes();
            let offset = (first_sample + (kept_start - packet_ts) as usize) * stride;
            let bytes = (kept_end - kept_start) as usize * stride;
            decoded.copy_bytes_to_vec_interleaved(out);
            out.copy_within(offset..offset + bytes, 0);
            out.truncate(bytes);
            if self.codec == Codec::Opus {
                reorder_opus_channels(out, self.format.channels());
            }
            if cfg!(target_endian = "big") {
                for sample in out.chunks_exact_mut(4) {
                    sample.reverse();
                }
            }
            return Ok(());
        }
    }
}

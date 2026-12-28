use crate::{Error, Result};

/// Compressed audio codec or uncompressed linear PCM. The container extension
/// is never used as proof of losslessness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Codec {
    Pcm = 1,
    Flac = 2,
    Alac = 3,
    Ape = 4,
    WavPack = 5,
    Mp3 = 6,
    Aac = 7,
    Vorbis = 8,
    Opus = 9,
}

/// Samples are interleaved and packed without per-sample padding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum SampleFormat {
    U8 = 1,
    S16Le = 2,
    S24Le = 3,
    S32Le = 4,
    F32Le = 5,
    F64Le = 6,
}

impl SampleFormat {
    pub(crate) fn integer(bits: u32) -> Result<Self> {
        match bits {
            8 => Ok(Self::U8),
            16 => Ok(Self::S16Le),
            24 => Ok(Self::S24Le),
            32 => Ok(Self::S32Le),
            _ => Err(Error::Unsupported("integer PCM precision")),
        }
    }

    pub const fn bits(self) -> u32 {
        match self {
            Self::U8 => 8,
            Self::S16Le => 16,
            Self::S24Le => 24,
            Self::S32Le | Self::F32Le => 32,
            Self::F64Le => 64,
        }
    }
}

/// Interleaved samples in ascending WAVE speaker-mask bit order.
/// When no layout is specified, mono defaults to front center (0x4) and
/// stereo defaults to front left/right (0x3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmFormat {
    pub sample_rate: u32,
    pub channel_mask: u32,
    pub sample_format: SampleFormat,
}

impl PcmFormat {
    pub const fn channels(self) -> u32 {
        self.channel_mask.count_ones()
    }

    pub const fn frame_bytes(self) -> usize {
        (self.channels() * (self.sample_format.bits() / 8)) as usize
    }

    pub(crate) fn new(rate: u32, count: u32, mask: u32, sample: SampleFormat) -> Result<Self> {
        if rate == 0 {
            return Err(Error::Invalid("zero sample rate"));
        }
        let mask = match (count, mask) {
            (1, 0) => 4,
            (2, 0) => 3,
            _ => mask,
        };
        if !(1..=8).contains(&count) || mask.count_ones() != count || mask >> 18 != 0 {
            return Err(Error::Unsupported(
                "ambiguous or unsupported speaker layout",
            ));
        }
        Ok(Self {
            sample_rate: rate,
            channel_mask: mask,
            sample_format: sample,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamInfo {
    pub codec: Codec,
    pub format: PcmFormat,
    pub total_frames: u64,
}

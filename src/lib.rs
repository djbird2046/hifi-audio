//! Streaming audio decoding for local files.
//!
//! All positions and counts use PCM frames. Each frame contains one sample
//! per channel. A matching sink format alone cannot verify hardware output.
//!
//! ```no_run
//! use hifi_audio_core::{Decoder, Error};
//! let mut track = Decoder::open("track.flac")?;
//! let stride = track.info().format.frame_bytes();
//! let mut buffer = vec![0; 1024 * stride];
//! loop {
//!     let n = track.read_frames(&mut buffer)?;
//!     if n == 0 { break; }
//!     let interleaved = &buffer[..n * stride];
//!     // Deliver these frames to a matching PCM sink.
//! }
//! # Ok::<(), Error>(())
//! ```
#![deny(unsafe_op_in_unsafe_fn)]
#![cfg_attr(not(feature = "wavpack"), forbid(unsafe_code))]

mod buffered;
pub use buffered::BufferedDecoder;
mod decoder;
mod format;

pub use decoder::Decoder;
pub use format::{Codec, PcmFormat, SampleFormat, StreamInfo};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("file I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported audio: {0}")]
    Unsupported(&'static str),
    #[error("invalid audio: {0}")]
    Invalid(&'static str),
    #[error("decode failed: {0}")]
    Decode(String),
    #[error("frame {requested} exceeds stream length {total}")]
    OutOfRange { requested: u64, total: u64 },
    #[error("buffer must hold at least one complete PCM frame")]
    BufferTooSmall,
    #[error("previous read or seek failed, seek again or reopen the stream")]
    NeedsSeek,
}

impl Error {
    pub(crate) fn decode(e: impl std::fmt::Display) -> Self {
        Self::Decode(e.to_string())
    }
}

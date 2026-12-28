//! PCM playback for native hosts. Controls run on a dedicated thread.
//! An exact transport describes the OS contract, never a measurement at a DAC.
#![deny(unsafe_op_in_unsafe_fn)]

mod output;
mod transport;

#[cfg(target_os = "linux")]
mod alsa;
#[cfg(target_os = "android")]
pub mod android;
#[cfg(all(feature = "broker", any(target_os = "linux", target_os = "macos")))]
mod broker;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "windows")]
mod windows;

pub use hifi_audio_core::{
    BufferedDecoder, Codec, Decoder, Error as DecodeError, PcmFormat, SampleFormat, StreamInfo,
};
pub use transport::Player;

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error(transparent)]
    Decode(#[from] hifi_audio_core::Error),
    #[error("output unavailable: {0}")]
    Unavailable(String),
    #[error("output failed: {0}")]
    Output(String),
    #[error("playback worker exited")]
    Exited,
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Mode {
    /// Allow system mixing and sample rate conversion.
    Standard = 0,
    /// Prefer direct output. Report any fallback.
    #[default]
    HiFi = 1,
    /// Require an exact, unmixed OS path. Never enables sample conversion.
    BitPerfect = 2,
}

#[derive(Debug, Default, Clone)]
pub struct Options {
    pub mode: Mode,
    /// ALSA PCM name, WASAPI endpoint ID or Android output device ID.
    /// Prefix a device with "broker:" to use the optional Unix socket adapter.
    pub device: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Backend {
    Alsa = 1,
    Wasapi = 2,
    AudioTrack = 3,
    AudioQueue = 4,
    Broker = 5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Route {
    /// The system may convert or mix after accepting our PCM.
    Shared = 1,
    /// An exclusive endpoint accepted the original PCM format.
    Exclusive = 2,
    /// Android accepted the matching USB BIT_PERFECT mixer behavior.
    UsbDirect = 3,
    /// The active session rate matches. Processing downstream remains possible.
    MatchedRate = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum State {
    Stopped = 0,
    Playing = 1,
    Paused = 2,
    Finished = 3,
    Failed = 4,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub backend: Backend,
    pub route: Route,
    /// Format actually submitted to the output API.
    pub submitted: PcmFormat,
    /// Rate reported by the active session/endpoint, if available.
    pub device_rate: Option<u32>,
    pub fallback: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Status {
    pub state: State,
    /// Source frames consumed, estimated from the backend's queue depth.
    pub position: u64,
    pub source: StreamInfo,
    pub output: Option<Report>,
    pub error: Option<String>,
}

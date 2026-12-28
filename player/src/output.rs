use crate::{Backend, Error, Mode, Options, PcmFormat, Report, Result, Route, SampleFormat};

/// Only used on the playback thread. Drop aborts queued audio and releases the
/// device. No backend calls into the decoder from a real-time audio callback.
pub(crate) trait Sink {
    /// Whole frames accepted. Zero is backpressure, including short final buffers.
    fn write(&mut self, pcm: &[u8]) -> Result<usize>;
    fn queued(&mut self) -> Result<u64>;
    /// Called repeatedly at EOF until the device has consumed its last buffer.
    fn drained(&mut self) -> Result<bool> {
        Ok(self.queued()? == 0)
    }
}

pub(crate) struct Opened {
    pub sink: Box<dyn Sink>,
    pub backend: Backend,
    pub route: Route,
    pub device_rate: Option<u32>,
}

pub(crate) type Factory = fn(PcmFormat, Option<&str>, Mode) -> Result<Opened>;

pub(crate) fn native(fmt: PcmFormat, device: Option<&str>, mode: Mode) -> Result<Opened> {
    if let Some(id) = device.and_then(|v| v.strip_prefix("broker:")) {
        #[cfg(all(feature = "broker", any(target_os = "linux", target_os = "macos")))]
        return crate::broker::open(fmt, id, mode);
        #[cfg(not(all(feature = "broker", any(target_os = "linux", target_os = "macos"))))]
        return Err(Error::Unavailable(format!(
            "broker support disabled for {id}"
        )));
    }
    // Do not guess multichannel speaker order on devices without a layout contract.
    if !matches!(fmt.channel_mask, 0x1 | 0x3 | 0x4) {
        return Err(Error::Unavailable(
            "native playback requires stereo FL/FR or mono FL or FC".into(),
        ));
    }
    #[cfg(target_os = "linux")]
    return crate::alsa::open(fmt, device, mode);
    #[cfg(target_os = "android")]
    return crate::android::open(fmt, device, mode);
    #[cfg(target_os = "ios")]
    return crate::ios::open(fmt, device, mode);
    #[cfg(target_os = "windows")]
    return crate::windows::open(fmt, device, mode);
    #[cfg(not(any(
        target_os = "android",
        target_os = "ios",
        target_os = "windows",
        target_os = "linux"
    )))]
    {
        let _ = mode;
        Err(Error::Unavailable("no native backend on this OS".into()))
    }
}

pub(crate) fn negotiate(
    src: PcmFormat,
    options: &Options,
    factory: Factory,
) -> Result<(Box<dyn Sink>, Report)> {
    let device = options.device.as_deref().filter(|v| !v.is_empty());
    let mut fallback = vec![];
    let mut attempt = |submitted: PcmFormat, mode: Mode| -> Result<Option<_>> {
        let opened = factory(submitted, device, mode).and_then(|out| {
            let exact = matches!(out.route, Route::Exclusive | Route::UsbDirect);
            if mode == Mode::BitPerfect
                && (!exact || submitted != src || out.device_rate != Some(src.sample_rate))
            {
                return Err(Error::Unavailable(
                    "device did not accept exact direct output".into(),
                ));
            }
            Ok(out)
        });
        match opened {
            Ok(out) => {
                let reason = (!fallback.is_empty()).then(|| fallback.join(" / "));
                Ok(Some((
                    out.sink,
                    Report {
                        backend: out.backend,
                        route: out.route,
                        submitted,
                        device_rate: out.device_rate,
                        fallback: reason,
                    },
                )))
            }
            Err(Error::Unavailable(reason)) if mode != Mode::BitPerfect => {
                fallback.push(reason);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    };
    if options.mode != Mode::Standard {
        if let Some(sink) = attempt(src, options.mode)? {
            return Ok(sink);
        }
    }
    if let Some(sink) = attempt(src, Mode::Standard)? {
        return Ok(sink);
    }
    if src.sample_format != SampleFormat::F32Le {
        let float = PcmFormat {
            sample_format: SampleFormat::F32Le,
            ..src
        };
        if let Some(sink) = attempt(float, Mode::Standard)? {
            return Ok(sink);
        }
    }
    Err(Error::Unavailable(fallback.join(" / ")))
}

/// Only a shared path may request this fallback. Never change the rate,
/// channel order or gain. S32/F64 can lose precision and are reported as F32.
pub(crate) fn to_float(src: &[u8], format: SampleFormat, dst: &mut Vec<u8>) {
    use SampleFormat::*;
    dst.clear();
    for s in src.chunks_exact(format.bits() as usize / 8) {
        let v = match format {
            U8 => (s[0] as f32 - 128.) / 128.,
            S16Le => i16::from_le_bytes(s.try_into().unwrap()) as f32 / 32768.,
            S24Le => i32::from_le_bytes([0, s[0], s[1], s[2]]) as f32 / 2147483648.,
            S32Le => i32::from_le_bytes(s.try_into().unwrap()) as f32 / 2147483648.,
            F32Le => f32::from_le_bytes(s.try_into().unwrap()),
            F64Le => f64::from_le_bytes(s.try_into().unwrap()) as f32,
        };
        dst.extend_from_slice(&v.to_le_bytes());
    }
}

//! WASAPI push-mode rendering. Initialize, render and release on one COM thread.
use super::output::{Opened, Sink};
use crate::{Backend, Error, Mode, PcmFormat, Result, Route, SampleFormat};
use windows::{
    Win32::{
        Foundation::S_OK,
        Media::{
            Audio::*,
            KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE},
            Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        },
        System::Com::*,
    },
    core::{Error as WinError, HSTRING},
};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: creation succeeded on this thread, and all COM objects have dropped.
        unsafe { CoUninitialize() }
    }
}

struct Wasapi {
    render: IAudioRenderClient,
    client: IAudioClient,
    stride: usize,
    capacity: u32,
    started: bool,
    // Must drop after the two COM interfaces above.
    _apartment: Apartment,
}

fn setup(e: WinError) -> Error {
    Error::Unavailable(format!("WASAPI: {e}"))
}
fn stream(e: WinError) -> Error {
    Error::Output(format!("WASAPI: {e}"))
}

pub(super) fn open(fmt: PcmFormat, device: Option<&str>, mode: Mode) -> Result<Opened> {
    let direct = mode != Mode::Standard;
    let stride = fmt.frame_bytes();
    let bytes_per_second = fmt
        .sample_rate
        .checked_mul(stride as u32)
        .ok_or_else(|| Error::Unavailable("WASAPI PCM rate out of range".into()))?;
    let float = matches!(fmt.sample_format, SampleFormat::F32Le | SampleFormat::F64Le);
    let bits = fmt.sample_format.bits() as u16;
    let mut wave = WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: fmt.channels() as u16,
            nSamplesPerSec: fmt.sample_rate,
            nAvgBytesPerSec: bytes_per_second,
            nBlockAlign: stride as u16,
            wBitsPerSample: bits,
            cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: bits,
        },
        dwChannelMask: fmt.channel_mask,
        SubFormat: if float {
            KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            KSDATAFORMAT_SUBTYPE_PCM
        },
    };

    // SAFETY: initialized on a fresh playback thread. The endpoint and all
    // service interfaces remain there. Format pointers live through Initialize.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(setup)?;
        let apartment = Apartment;
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(setup)?;
        let endpoint = match device {
            Some(id) if id.contains('\0') => {
                return Err(Error::Unavailable("invalid endpoint ID".into()));
            }
            Some(id) => devices.GetDevice(&HSTRING::from(id)),
            None => devices.GetDefaultAudioEndpoint(eRender, eMultimedia),
        }
        .map_err(setup)?;
        let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None).map_err(setup)?;
        let (share, flags, rate) = if direct {
            let exclusive = AUDCLNT_SHAREMODE_EXCLUSIVE;
            if client.IsFormatSupported(exclusive, &wave.Format, None) != S_OK {
                // Some mono/stereo drivers accept the equivalent legacy descriptor only.
                wave.Format.cbSize = 0;
                wave.Format.wFormatTag = if float { 3 } else { 1 };
                // The legacy descriptor cannot represent an explicit mono FL position.
                if fmt.channel_mask == 0x1
                    || client.IsFormatSupported(exclusive, &wave.Format, None) != S_OK
                {
                    return Err(Error::Unavailable(
                        "WASAPI rejected the exact exclusive format".into(),
                    ));
                }
            }
            (exclusive, 0, Some(fmt.sample_rate))
        } else {
            // The mix format describes the Windows engine, not the DAC.
            (
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                None,
            )
        };
        // Durations use 100 ns units. Non-event mode permits variable write sizes.
        client
            .Initialize(share, flags, 800_000, 0, &wave.Format, None)
            .map_err(setup)?;
        let capacity = client.GetBufferSize().map_err(setup)?;
        let render: IAudioRenderClient = client.GetService().map_err(setup)?;
        let sink = Wasapi {
            render,
            client,
            stride,
            capacity,
            started: false,
            _apartment: apartment,
        };
        Ok(Opened {
            sink: Box::new(sink),
            backend: Backend::Wasapi,
            route: if direct {
                Route::Exclusive
            } else {
                Route::Shared
            },
            device_rate: rate,
        })
    }
}

impl Sink for Wasapi {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        let free = self.capacity.saturating_sub(self.queued()? as u32);
        let n = (data.len() / self.stride).min(free as usize);
        if n == 0 {
            return Ok(0);
        }
        // SAFETY: GetBuffer grants exactly n writable frames. Release once on
        // the same thread before Start or any other buffer request.
        unsafe {
            let dst = self.render.GetBuffer(n as u32).map_err(stream)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, n * self.stride);
            self.render.ReleaseBuffer(n as u32, 0).map_err(stream)?;
            if !self.started {
                self.client.Start().map_err(stream)?;
                self.started = true;
            }
        }
        Ok(n)
    }
    fn queued(&mut self) -> Result<u64> {
        // SAFETY: only this thread operates the initialized client.
        unsafe { self.client.GetCurrentPadding() }
            .map(u64::from)
            .map_err(stream)
    }
}

impl Drop for Wasapi {
    fn drop(&mut self) {
        // SAFETY: render buffer has been released. Stop precedes Reset.
        unsafe {
            if self.started {
                let _ = self.client.Stop();
            }
            let _ = self.client.Reset();
        }
    }
}

//! ALSA's stable libasound.so.2 ABI. Resolve at runtime so a broker-only
//! container needs neither the headers nor a copy of libasound.
use super::output::{Opened, Sink};
use crate::{Backend, Error, Mode, PcmFormat, Result, Route, SampleFormat};
use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use std::ptr;

type Pcm = *mut c_void;
type Params = *mut c_void;
const NONBLOCK: c_int = 1;
const EAGAIN: c_long = -11;
const RW_INTERLEAVED: c_int = 3;
const PCM_TYPE_HW: c_int = 0;

macro_rules! api {
    ($($f:ident: ($($arg:ty),*) -> $ret:ty),+ $(,)?) => {
        struct Api {
            $($f: unsafe extern "C" fn($($arg),*) -> $ret,)+
            _lib: Library,
        }
        impl Api {
            fn load() -> std::result::Result<Self, libloading::Error> {
                // SAFETY: use the public C signatures of libasound.so.2 and
                // keep that library live until after the PCM handle closes.
                unsafe {
                    let lib = Library::new("libasound.so.2")?;
                    Ok(Self {
                        $($f: *lib.get(stringify!($f).as_bytes())?,)+
                        _lib: lib,
                    })
                }
            }
        }
    };
}
api! {
    snd_strerror: (c_int) -> *const c_char,
    snd_pcm_open: (*mut Pcm, *const c_char, c_int, c_int) -> c_int,
    snd_pcm_type: (Pcm) -> c_int,
    snd_pcm_format_value: (*const c_char) -> c_int,
    snd_pcm_set_params: (Pcm, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int,
    snd_pcm_hw_params_malloc: (*mut Params) -> c_int,
    snd_pcm_hw_params_current: (Pcm, Params) -> c_int,
    snd_pcm_hw_params_get_rate: (Params, *mut c_uint, *mut c_int) -> c_int,
    snd_pcm_hw_params_get_format: (Params, *mut c_int) -> c_int,
    snd_pcm_hw_params_get_channels: (Params, *mut c_uint) -> c_int,
    snd_pcm_hw_params_free: (Params) -> (),
    snd_pcm_writei: (Pcm, *const c_void, c_ulong) -> c_long,
    snd_pcm_delay: (Pcm, *mut c_long) -> c_int,
    snd_pcm_drain: (Pcm) -> c_int,
    snd_pcm_drop: (Pcm) -> c_int,
    snd_pcm_close: (Pcm) -> c_int,
}

impl Api {
    fn message(&self, err: c_int) -> String {
        // SAFETY: snd_strerror returns a static NUL-terminated description.
        unsafe { CStr::from_ptr((self.snd_strerror)(err)) }
            .to_string_lossy()
            .into_owned()
    }

    fn check(&self, rc: c_int) -> Result<()> {
        if rc < 0 {
            Err(Error::Unavailable(format!("ALSA: {}", self.message(rc))))
        } else {
            Ok(())
        }
    }
}

struct Alsa {
    api: Api,
    pcm: Pcm,
    stride: usize,
    done: bool,
}

pub(super) fn open(fmt: PcmFormat, device: Option<&str>, mode: Mode) -> Result<Opened> {
    let direct = mode != Mode::Standard;
    let id = device.unwrap_or("default");
    if direct && !id.starts_with("hw:") {
        return Err(Error::Unavailable(
            "direct ALSA requires an explicit hw:CARD,DEV".into(),
        ));
    }
    let id = if !direct && id.starts_with("hw:") {
        format!("plug{id}")
    } else {
        id.into()
    };
    let id = CString::new(id).map_err(|_| Error::Unavailable("invalid ALSA device".into()))?;
    let name = match fmt.sample_format {
        SampleFormat::U8 => c"U8",
        SampleFormat::S16Le => c"S16_LE",
        SampleFormat::S24Le => c"S24_3LE",
        SampleFormat::S32Le => c"S32_LE",
        SampleFormat::F32Le => c"FLOAT_LE",
        SampleFormat::F64Le => c"FLOAT64_LE",
    };
    let api = Api::load().map_err(|e| Error::Unavailable(e.to_string()))?;
    let mut pcm = ptr::null_mut();
    // SAFETY: open a playback handle, then immediately give it an RAII owner.
    unsafe {
        api.check((api.snd_pcm_open)(&mut pcm, id.as_ptr(), 0, NONBLOCK))?;
        let out = Alsa {
            api,
            pcm,
            stride: fmt.frame_bytes(),
            done: false,
        };
        let a = &out.api;
        if direct && (a.snd_pcm_type)(pcm) != PCM_TYPE_HW {
            return Err(Error::Unavailable("ALSA endpoint is a plugin".into()));
        }
        let format = (a.snd_pcm_format_value)(name.as_ptr());
        a.check(format)?;
        a.check((a.snd_pcm_set_params)(
            pcm,
            format,
            RW_INTERLEAVED,
            fmt.channels(),
            fmt.sample_rate,
            i32::from(!direct),
            80_000,
        ))?;
        let mut params = ptr::null_mut();
        a.check((a.snd_pcm_hw_params_malloc)(&mut params))?;
        let (mut rate, mut channels, mut encoding, mut dir) = (0, 0, 0, 0);
        let checked = (|| {
            a.check((a.snd_pcm_hw_params_current)(pcm, params))?;
            a.check((a.snd_pcm_hw_params_get_rate)(params, &mut rate, &mut dir))?;
            a.check((a.snd_pcm_hw_params_get_channels)(params, &mut channels))?;
            a.check((a.snd_pcm_hw_params_get_format)(params, &mut encoding))
        })();
        (a.snd_pcm_hw_params_free)(params);
        checked?;
        if (rate, channels, encoding, dir) != (fmt.sample_rate, fmt.channels(), format, 0) {
            return Err(Error::Unavailable(
                "ALSA accepted a different PCM format".into(),
            ));
        }
        Ok(Opened {
            sink: Box::new(out),
            backend: Backend::Alsa,
            route: if direct {
                Route::Exclusive
            } else {
                Route::Shared
            },
            device_rate: direct.then_some(rate),
        })
    }
}

impl Sink for Alsa {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        // SAFETY: the interleaved slice holds the specified count of complete frames.
        let n = unsafe {
            (self.api.snd_pcm_writei)(
                self.pcm,
                data.as_ptr().cast(),
                (data.len() / self.stride) as _,
            )
        };
        match n {
            EAGAIN => Ok(0),
            n if n < 0 => Err(Error::Output(self.api.message(n as c_int))),
            n => Ok(n as usize),
        }
    }

    fn queued(&mut self) -> Result<u64> {
        let mut delay = 0;
        // SAFETY: pcm is exclusively owned by the playback thread.
        let rc = unsafe { (self.api.snd_pcm_delay)(self.pcm, &mut delay) };
        if rc < 0 {
            return Err(Error::Output(self.api.message(rc)));
        }
        Ok(delay.max(0) as u64)
    }

    fn drained(&mut self) -> Result<bool> {
        // SAFETY: the nonblocking handle remains live until drop.
        let rc = unsafe { (self.api.snd_pcm_drain)(self.pcm) };
        if rc as c_long == EAGAIN {
            return Ok(false);
        }
        if rc < 0 {
            return Err(Error::Output(self.api.message(rc)));
        }
        self.done = true;
        Ok(true)
    }
}
impl Drop for Alsa {
    fn drop(&mut self) {
        // SAFETY: one close per successful open, including negotiation failures.
        unsafe {
            if !self.done {
                (self.api.snd_pcm_drop)(self.pcm);
            }
            (self.api.snd_pcm_close)(self.pcm);
        }
    }
}

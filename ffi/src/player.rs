use super::{ARGUMENT, HifiInfo, OK, UNSUPPORTED, error, guarded};
use hifi_audio_player::{Error, Mode, Options, Player, Status};
use std::{
    ffi::{CStr, c_char},
    ptr,
};

const OUTPUT: i32 = -7;
pub struct HifiPlayer(Player);

#[repr(C)]
pub struct HifiPlayback {
    source: HifiInfo,
    position: u64,
    state: u32,
    backend: u32,
    route: u32,
    submitted_sample_format: u32,
    device_sample_rate: u32,
    detail: [u8; 384],
}

impl From<Status> for HifiPlayback {
    fn from(s: Status) -> Self {
        let path = s.output.as_ref();
        let mut detail = [0u8; 384];
        if let Some(reason) = s
            .error
            .as_ref()
            .or_else(|| path.and_then(|r| r.fallback.as_ref()))
        {
            let mut n = reason.len().min(detail.len() - 1);
            while !reason.is_char_boundary(n) {
                n -= 1;
            }
            detail[..n].copy_from_slice(&reason.as_bytes()[..n]);
        }
        Self {
            source: s.source.into(),
            position: s.position,
            state: s.state as u32,
            backend: path.map_or(0, |r| r.backend as u32),
            route: path.map_or(0, |r| r.route as u32),
            submitted_sample_format: path.map_or(0, |r| r.submitted.sample_format as u32),
            device_sample_rate: path.and_then(|r| r.device_rate).unwrap_or(0),
            detail,
        }
    }
}

fn playback(f: impl FnOnce() -> Result<(), Error>) -> i32 {
    guarded(|| match f() {
        Ok(()) => Ok(OK),
        Err(Error::Decode(e)) => Err(e),
        Err(Error::Unavailable(e)) => Ok(error(UNSUPPORTED, &e)),
        Err(e) => Ok(error(OUTPUT, &e.to_string())),
    })
}

/// # Safety
/// path and non-null device are NUL-terminated UTF-8. out is disjoint and writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hifi_player_open(
    path: *const c_char,
    mode: u32,
    device: *const c_char,
    out: *mut *mut HifiPlayer,
) -> i32 {
    if out.is_null() {
        return error(ARGUMENT, "missing player output");
    }
    // SAFETY: the caller grants one writable slot, also on error.
    unsafe { out.write(ptr::null_mut()) };
    if path.is_null() {
        return error(ARGUMENT, "missing path");
    }
    let mode = match mode {
        0 => Mode::Standard,
        1 => Mode::HiFi,
        2 => Mode::BitPerfect,
        _ => return error(ARGUMENT, "unknown playback mode"),
    };
    // SAFETY: C strings are live until open returns.
    let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
        return error(ARGUMENT, "invalid UTF-8 path");
    };
    let device = if device.is_null() {
        None
    } else {
        let Ok(id) = unsafe { CStr::from_ptr(device) }.to_str() else {
            return error(ARGUMENT, "invalid UTF-8 device");
        };
        Some(id)
    };
    playback(|| {
        let player = Player::open(
            path,
            Options {
                mode,
                device: device.map(str::to_owned),
            },
        )?;
        // SAFETY: transfer the handle to the caller exactly once.
        unsafe { out.write(Box::into_raw(Box::new(HifiPlayer(player)))) };
        Ok(())
    })
}

// Keep the control path identical across operations, including panic boundaries.
macro_rules! command {
    ($name:ident,$method:ident $(,$arg:ident: $ty:ty)?) => {
        /// # Safety
        /// Use a live, exclusively borrowed player handle.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(handle:*mut HifiPlayer $(,$arg:$ty)?) -> i32 {
            // SAFETY: the handle stays live for this call by contract.
            let Some(p) = (unsafe {handle.as_ref()}) else {return error(ARGUMENT,"missing player")};
            playback(|| p.0.$method($($arg)?).map(|_|()))
        }
    };
}
command!(hifi_player_play, play);
command!(hifi_player_pause, pause);
command!(hifi_player_stop, stop);
command!(hifi_player_seek,seek_to_frame,frame:u64);

/// # Safety
/// handle is live. out is disjoint and writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hifi_player_status(
    handle: *const HifiPlayer,
    out: *mut HifiPlayback,
) -> i32 {
    if handle.is_null() || out.is_null() {
        return error(ARGUMENT, "missing player or status");
    }
    playback(|| {
        // SAFETY: both disjoint locations are valid for the duration of this call.
        let status = unsafe { &*handle }.0.status()?;
        unsafe { out.write(status.into()) };
        Ok(())
    })
}

/// # Safety
/// Pass a null pointer or a live handle exactly once after all other calls finish.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hifi_player_close(handle: *mut HifiPlayer) {
    if !handle.is_null() {
        playback(|| {
            // SAFETY: the handle was transferred by hifi_player_open.
            drop(unsafe { Box::from_raw(handle) });
            Ok(())
        });
    }
}

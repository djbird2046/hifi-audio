//! ABI v1. See include/hifi_audio.h for the buffer and ownership contract.
#![deny(unsafe_op_in_unsafe_fn)]

use hifi_audio_core::{BufferedDecoder, Decoder, Error, StreamInfo};
use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr, slice,
};

const OK: i32 = 0;
const EOF: i32 = 1;
const PENDING: i32 = 2;
const ARGUMENT: i32 = -1;
const IO: i32 = -2;
const UNSUPPORTED: i32 = -3;
const DECODE: i32 = -4;
const RANGE: i32 = -5;
const PANIC: i32 = -6;

thread_local! { static MESSAGE: RefCell<CString> = RefCell::default(); }

fn error(code: i32, text: &str) -> i32 {
    MESSAGE.with(|msg| *msg.borrow_mut() = CString::new(text).unwrap_or_default());
    code
}

fn guarded(f: impl FnOnce() -> Result<i32, Error>) -> i32 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => {
            let code = match e {
                Error::Io(_) => IO,
                Error::Unsupported(_) => UNSUPPORTED,
                Error::OutOfRange { .. } => RANGE,
                Error::BufferTooSmall => ARGUMENT,
                _ => DECODE,
            };
            error(code, &e.to_string())
        }
        Err(_) => error(PANIC, "decoder panicked, close this handle"),
    }
}

#[repr(C)]
pub struct HifiInfo {
    codec: u32,
    sample_rate: u32,
    channels: u32,
    channel_mask: u32,
    sample_format: u32,
    frame_bytes: u32,
    total_frames: u64,
}

impl From<StreamInfo> for HifiInfo {
    fn from(info: StreamInfo) -> Self {
        let fmt = info.format;
        Self {
            codec: info.codec as u32,
            sample_rate: fmt.sample_rate,
            channels: fmt.channels(),
            channel_mask: fmt.channel_mask,
            sample_format: fmt.sample_format as u32,
            frame_bytes: fmt.frame_bytes() as u32,
            total_frames: info.total_frames,
        }
    }
}

pub enum HifiDecoder {
    Sync(Decoder),
    Buffered(BufferedDecoder),
}

#[unsafe(no_mangle)]
pub extern "C" fn hifi_abi_version() -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn hifi_last_error() -> *const c_char {
    MESSAGE.with(|msg| msg.borrow().as_ptr())
}

/// # Safety
/// The path must be a valid C string. The two output locations must be
/// disjoint and writable. The returned handle is owned by the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hifi_open(
    path: *const c_char,
    buffer_frames: usize,
    out: *mut *mut HifiDecoder,
    info: *mut HifiInfo,
) -> i32 {
    guarded(|| {
        if out.is_null() {
            return Ok(error(ARGUMENT, "missing handle output"));
        }
        // SAFETY: out is writable by contract, even if opening fails.
        unsafe {
            out.write(ptr::null_mut());
        }
        if path.is_null() || info.is_null() {
            return Ok(error(ARGUMENT, "missing path or info"));
        }
        // SAFETY: caller supplies a live NUL-terminated string.
        let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return Ok(error(ARGUMENT, "expected UTF-8 path"));
        };
        let decoder = Decoder::open(path)?;
        let format = decoder.info();
        let handle = if buffer_frames == 0 {
            HifiDecoder::Sync(decoder)
        } else {
            HifiDecoder::Buffered(BufferedDecoder::new(decoder, buffer_frames)?)
        };
        // SAFETY: both output pointers were checked above. Transfer ownership.
        unsafe {
            info.write(format.into());
            out.write(Box::into_raw(Box::new(handle)));
        }
        Ok(OK)
    })
}

/// # Safety
/// Use a live, uniquely borrowed handle. dst addresses capacity_bytes
/// initialized writable bytes and frames is a disjoint writable count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hifi_read(
    handle: *mut HifiDecoder,
    dst: *mut u8,
    capacity_bytes: usize,
    frames: *mut usize,
) -> i32 {
    guarded(|| {
        if frames.is_null() {
            return Ok(error(ARGUMENT, "missing frame count"));
        }
        // SAFETY: frames is writable and does not alias dst.
        unsafe {
            frames.write(0);
        }
        if handle.is_null() || dst.is_null() || capacity_bytes > isize::MAX as usize {
            return Ok(error(ARGUMENT, "invalid handle or output buffer"));
        }
        // SAFETY: the caller guarantees live, disjoint, exclusive borrows.
        let (decoder, buffer) =
            unsafe { (&mut *handle, slice::from_raw_parts_mut(dst, capacity_bytes)) };
        let result = match decoder {
            HifiDecoder::Sync(d) => Some(d.read_frames(buffer)?),
            HifiDecoder::Buffered(d) => d.try_read_frames(buffer)?,
        };
        match result {
            None => Ok(PENDING),
            Some(0) => Ok(EOF),
            Some(count) => {
                // SAFETY: same output location as at entry.
                unsafe {
                    frames.write(count);
                }
                Ok(OK)
            }
        }
    })
}

/// # Safety
/// The handle must be live, and frame must be disjoint and writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hifi_position(handle: *const HifiDecoder, frame: *mut u64) -> i32 {
    guarded(|| {
        if handle.is_null() || frame.is_null() {
            return Ok(error(ARGUMENT, "invalid position query"));
        }
        // SAFETY: pointers are live and separate by contract.
        let at = match unsafe { &*handle } {
            HifiDecoder::Sync(d) => d.position(),
            HifiDecoder::Buffered(d) => d.position(),
        };
        unsafe {
            frame.write(at);
        }
        Ok(OK)
    })
}

/// # Safety
/// The caller must hold exclusive access to a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hifi_seek(handle: *mut HifiDecoder, frame: u64) -> i32 {
    guarded(|| {
        if handle.is_null() {
            return Ok(error(ARGUMENT, "missing handle"));
        }
        // SAFETY: exclusive access is required by the ABI.
        match unsafe { &mut *handle } {
            HifiDecoder::Sync(d) => d.seek_to_frame(frame)?,
            HifiDecoder::Buffered(d) => d.seek_to_frame(frame)?,
        }
        Ok(OK)
    })
}

/// # Safety
/// Pass null or a handle returned by hifi_open exactly once after all
/// calls on this handle have finished. May join the read-ahead worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hifi_close(handle: *mut HifiDecoder) {
    if !handle.is_null() {
        // SAFETY: reconstitute the unique Box created by hifi_open.
        guarded(|| {
            drop(unsafe { Box::from_raw(handle) });
            Ok(OK)
        });
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
/// # Safety
/// Called only by the matching bundled org.hifiaudio.AudioOutput class.
pub unsafe extern "system" fn Java_org_hifiaudio_AudioOutput_nativeInstall(
    env: jni::JNIEnv<'_>,
    _class: jni::objects::JClass<'_>,
    factory: jni::objects::JObject<'_>,
) -> jni::sys::jboolean {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the AAR calls its own private native method with the bundled factory.
        unsafe { hifi_audio_player::android::install(env, factory) }
    }))
    .unwrap_or(false) as _
}

mod player;

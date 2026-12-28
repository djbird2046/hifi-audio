use super::output::{Opened, Sink};
use crate::{Backend, Error, Mode, PcmFormat, Result, Route, SampleFormat};
use std::{ffi::c_void, ptr::NonNull};

unsafe extern "C" {
    fn hifi_ios_open(
        rate: u32,
        channels: u32,
        bits: u32,
        floating: bool,
        match_rate: bool,
        actual: *mut u32,
        err: *mut i32,
    ) -> *mut c_void;
    fn hifi_ios_write(queue: *mut c_void, pcm: *const u8, frames: u32, used: *mut u32) -> i32;
    fn hifi_ios_poll(queue: *mut c_void, eof: bool, pending: *mut u64) -> i32;
    fn hifi_ios_close(queue: *mut c_void);
}

struct Queue {
    handle: NonNull<c_void>,
    stride: usize,
}

pub(super) fn open(fmt: PcmFormat, device: Option<&str>, mode: Mode) -> Result<Opened> {
    if device.is_some() {
        return Err(Error::Unavailable(
            "select the iOS route through AVAudioSession".into(),
        ));
    }
    if mode == Mode::BitPerfect {
        return Err(Error::Unavailable(
            "iOS cannot attest an unmixed direct path".into(),
        ));
    }
    let (mut actual, mut err) = (0, 0);
    // SAFETY: local outputs are disjoint. A non-null return transfers one retained queue.
    let handle = unsafe {
        hifi_ios_open(
            fmt.sample_rate,
            fmt.channels(),
            fmt.sample_format.bits(),
            matches!(fmt.sample_format, SampleFormat::F32Le | SampleFormat::F64Le),
            mode == Mode::HiFi,
            &mut actual,
            &mut err,
        )
    };
    let handle = NonNull::new(handle).ok_or_else(|| {
        Error::Unavailable(format!(
            "AudioQueue setup failed ({err}), session {actual} Hz"
        ))
    })?;
    Ok(Opened {
        sink: Box::new(Queue {
            handle,
            stride: fmt.frame_bytes(),
        }),
        backend: Backend::AudioQueue,
        route: if actual == fmt.sample_rate {
            Route::MatchedRate
        } else {
            Route::Shared
        },
        device_rate: Some(actual),
    })
}

fn check(code: i32) -> Result<()> {
    if code != 0 {
        return Err(Error::Output(format!(
            "iOS route changed, interrupted or AudioQueue error ({code})"
        )));
    }
    Ok(())
}

impl Queue {
    fn poll(&self, eof: bool) -> Result<u64> {
        let mut count = 0;
        // SAFETY: queue is live. Only the worker calls poll.
        check(unsafe { hifi_ios_poll(self.handle.as_ptr(), eof, &mut count) })?;
        Ok(count)
    }
}
impl Sink for Queue {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        let mut used = 0;
        // SAFETY: the queue copies at most the available complete frames before returning.
        check(unsafe {
            hifi_ios_write(
                self.handle.as_ptr(),
                data.as_ptr(),
                (data.len() / self.stride) as _,
                &mut used,
            )
        })?;
        Ok(used as usize)
    }
    fn queued(&mut self) -> Result<u64> {
        self.poll(false)
    }
    fn drained(&mut self) -> Result<bool> {
        Ok(self.poll(true)? == 0)
    }
}
impl Drop for Queue {
    fn drop(&mut self) {
        // SAFETY: transfer the unique retained reference back for synchronous disposal.
        unsafe { hifi_ios_close(self.handle.as_ptr()) }
    }
}

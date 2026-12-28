//! Small, owning adapter around libwavpack's file API. All calls on a
//! context are serialized through the decoder's exclusive borrow.
use std::{ffi::CString, path::Path, ptr::NonNull};
use wavpack_sys as wv;

use super::Packets;
use crate::{Codec, Error, PcmFormat, Result, SampleFormat, StreamInfo};

const BLOCK: usize = 4096;
struct Context(NonNull<wv::WavpackContext>);

// SAFETY: the context owns a private file and state, has no callbacks and is
// never accessed concurrently. It may move with its owning Decoder.
unsafe impl Send for Context {}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: this is the only owner of a successfully opened context.
        unsafe {
            wv::WavpackCloseFile(self.0.as_ptr());
        }
    }
}

struct WavPack {
    ctx: Context,
    format: PcmFormat,
    buffer: Vec<i32>,
}

pub(super) fn open(path: &Path) -> Result<(StreamInfo, Box<dyn Packets>)> {
    let name = CString::new(
        path.to_str()
            .ok_or(Error::Unsupported("non-UTF8 WavPack path"))?,
    )
    .map_err(|_| Error::Invalid("NUL in path"))?;
    let mut error = [0; 128];
    // SAFETY: name is NUL-terminated, error has the documented 80+ bytes.
    let raw = unsafe {
        wv::WavpackOpenFileInput(
            name.as_ptr(),
            error.as_mut_ptr(),
            wv::OPEN_FILE_UTF8 as i32,
            0,
        )
    };
    let ctx = Context(NonNull::new(raw).ok_or(Error::Invalid("cannot open WavPack stream"))?);
    // SAFETY: raw is valid until ctx is dropped. No other thread can access it.
    let (mode, bits, rate, channels, mask, total) = unsafe {
        (
            wv::WavpackGetMode(raw) as u32,
            wv::WavpackGetBitsPerSample(raw) as u32,
            wv::WavpackGetSampleRate(raw),
            wv::WavpackGetNumChannels(raw) as u32,
            wv::WavpackGetChannelMask(raw) as u32,
            wv::WavpackGetNumSamples64(raw),
        )
    };
    if mode & (wv::MODE_LOSSLESS | wv::MODE_HYBRID | wv::MODE_FLOAT) != wv::MODE_LOSSLESS {
        return Err(Error::Unsupported(
            "only non-hybrid lossless integer WavPack is supported",
        ));
    }
    let format = PcmFormat::new(rate, channels, mask, SampleFormat::integer(bits)?)?;
    let total_frames = total
        .try_into()
        .map_err(|_| Error::Unsupported("unknown WavPack length"))?;
    let info = StreamInfo {
        codec: Codec::WavPack,
        format,
        total_frames,
    };
    let buffer = vec![0; BLOCK * channels as usize];
    Ok((
        info,
        Box::new(WavPack {
            ctx,
            format,
            buffer,
        }),
    ))
}

impl Packets for WavPack {
    fn seek(&mut self, frame: u64) -> Result<u64> {
        let raw = self.ctx.0.as_ptr();
        // SAFETY: the handle is owned and frame is within the declared length.
        if unsafe { wv::WavpackSeekSample64(raw, frame as i64) } == 0 {
            return Err(Error::Invalid("WavPack seek failed"));
        }
        Ok(frame)
    }

    fn decode(&mut self, start: u64, out: &mut Vec<u8>) -> Result<()> {
        let raw = self.ctx.0.as_ptr();
        // SAFETY: this live context has a buffer of BLOCK * channels i32
        // elements. The requested count is in frames, never in bytes.
        let count = unsafe {
            if wv::WavpackGetSampleIndex64(raw) != start as i64
                || wv::WavpackGetNumChannels(raw) as u32 != self.format.channels()
            {
                return Err(Error::Invalid("WavPack position or channels changed"));
            }
            let count = wv::WavpackUnpackSamples(raw, self.buffer.as_mut_ptr(), BLOCK as u32);
            if wv::WavpackGetNumErrors(raw) != 0 || wv::WavpackLossyBlocks(raw) != 0 {
                return Err(Error::Invalid("corrupt or lossy WavPack block"));
            }
            count as usize
        };
        let width = (self.format.sample_format.bits() / 8) as usize;
        let samples = &self.buffer[..count * self.format.channels() as usize];
        out.reserve(samples.len() * width);
        for &sample in samples {
            if width == 1 {
                out.push((sample as u8) ^ 0x80);
            } else {
                out.extend_from_slice(&sample.to_le_bytes()[..width]);
            }
        }
        Ok(())
    }
}

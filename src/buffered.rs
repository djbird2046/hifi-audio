//! One decoder worker per stream. The consumer only copies complete frames
//! from a bounded ring and never waits on disk or the worker's mutex.

use crate::{Decoder, Error, Result, StreamInfo};
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError},
    thread::{self, JoinHandle},
};

struct State {
    bytes: VecDeque<u8>,
    seek: Option<u64>,
    error: Option<Error>,
    eof: bool,
    close: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn produce(&self, decoder: &mut Decoder, size: usize) {
        let stride = decoder.info().format.frame_bytes();
        let mut scratch = vec![0; size.min(4096 * stride)];
        let mut state = self.lock();
        loop {
            while !state.close
                && state.seek.is_none()
                && (state.eof || state.error.is_some() || state.bytes.len() == size)
            {
                state = self.wake.wait(state).unwrap_or_else(|err| err.into_inner());
            }
            if state.close {
                return;
            }
            let seek = state.seek.take();
            let space = (size - state.bytes.len()).min(scratch.len());
            drop(state);

            let result = (|| {
                if let Some(frame) = seek {
                    decoder.seek_to_frame(frame)?;
                }
                decoder.read_frames(&mut scratch[..space])
            })();

            state = self.lock();
            // A seek always clears the ring. Drop stale in-flight data, EOF
            // and errors alike. Only the latest pending seek needs servicing.
            if state.seek.is_some() {
                continue;
            }
            match result {
                Ok(0) => state.eof = true,
                Ok(n) => state.bytes.extend(&scratch[..n * stride]),
                Err(e) => state.error = Some(e),
            }
        }
    }
}

/// Read-ahead for a native playback adapter. The caller chooses the capacity
/// in frames. Opening, seeking and dropping are control-thread operations.
pub struct BufferedDecoder {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    info: StreamInfo,
    position: u64,
}

impl BufferedDecoder {
    pub fn new(mut decoder: Decoder, capacity_frames: usize) -> Result<Self> {
        let info = decoder.info();
        let position = decoder.position();
        let size = capacity_frames
            .checked_mul(info.format.frame_bytes())
            .filter(|n| (1..=64 * 1024 * 1024).contains(n))
            .ok_or(Error::Invalid("read-ahead must fit in 1 byte to 64 MiB"))?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                bytes: VecDeque::with_capacity(size),
                seek: None,
                error: None,
                eof: false,
                close: false,
            }),
            wake: Condvar::new(),
        });
        let producer = shared.clone();
        let worker = thread::Builder::new()
            .name("hifi-decode".into())
            .spawn(move || {
                if catch_unwind(AssertUnwindSafe(|| producer.produce(&mut decoder, size))).is_err()
                {
                    let mut state = producer.lock();
                    state.close = true;
                    state.error = Some(Error::Invalid("decoder worker panicked"));
                }
            })?;
        Ok(Self {
            shared,
            worker: Some(worker),
            info,
            position,
        })
    }

    pub fn info(&self) -> StreamInfo {
        self.info
    }

    /// Counts frames delivered to the consumer, excluding read-ahead.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Request a seek. No pre-seek bytes are delivered after this returns.
    /// Decoder errors from seeking are returned on a subsequent read.
    pub fn seek_to_frame(&mut self, frame: u64) -> Result<()> {
        if frame > self.info.total_frames {
            return Err(Error::OutOfRange {
                requested: frame,
                total: self.info.total_frames,
            });
        }
        let mut state = self.shared.lock();
        if state.close {
            return Err(Error::Invalid("decoder worker stopped"));
        }
        state.bytes.clear();
        state.error = None;
        state.eof = false;
        state.seek = Some(frame);
        self.position = frame;
        self.shared.wake.notify_one();
        Ok(())
    }

    /// Some(n) reports delivered frames, Some(0) means EOF and None means
    /// pending. The caller decides how to handle an underrun. Never inserts
    /// silence or advances the position on a pending read.
    pub fn try_read_frames(&mut self, dst: &mut [u8]) -> Result<Option<usize>> {
        let stride = self.info.format.frame_bytes();
        if dst.len() < stride {
            return Err(Error::BufferTooSmall);
        }
        let mut state = match self.shared.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Poisoned(_)) => return Err(Error::Invalid("decoder worker failed")),
        };
        if state.bytes.is_empty() {
            if state.error.is_some() {
                return Err(state.error.replace(Error::NeedsSeek).unwrap());
            }
            return Ok(state.eof.then_some(0));
        }
        let n = dst.len().min(state.bytes.len()) / stride;
        let count = n * stride;
        let (first, second) = state.bytes.as_slices();
        let split = first.len().min(count);
        dst[..split].copy_from_slice(&first[..split]);
        dst[split..count].copy_from_slice(&second[..count - split]);
        state.bytes.drain(..count);
        self.position += n as u64;
        self.shared.wake.notify_one();
        Ok(Some(n))
    }
}

impl Drop for BufferedDecoder {
    fn drop(&mut self) {
        self.shared.lock().close = true;
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

use crate::{
    Error, Options, Result, State, Status,
    output::{self, Factory, Sink},
};
use hifi_audio_core::{BufferedDecoder, Decoder};
use std::{
    path::Path,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

enum Command {
    Play,
    Pause,
    Stop,
    Seek(u64),
    Status,
}
type Call = (Command, Sender<Result<Status>>);

/// One local file per handle. Open does not reserve an audio device. Play waits
/// for negotiation. Observe asynchronous errors with status(). Dropping the
/// last handle waits for worker shutdown. Keep controls off real-time threads.
pub struct Player {
    tx: Option<Sender<Call>>,
    thread: Option<JoinHandle<()>>,
}

impl Player {
    pub fn open(path: impl AsRef<Path>, options: Options) -> Result<Self> {
        Self::using(Decoder::open(path)?, options, output::native)
    }

    fn using(decoder: Decoder, options: Options, factory: Factory) -> Result<Self> {
        let source = decoder.info();
        let input = BufferedDecoder::new(decoder, 16384)?;
        let (tx, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("hifi-output".into())
            .spawn(move || {
                let status = Status {
                    state: State::Stopped,
                    source,
                    position: 0,
                    output: None,
                    error: None,
                };
                Worker {
                    input,
                    factory,
                    options,
                    status,
                    stream: None,
                }
                .run(rx)
            })
            .map_err(|e| Error::Output(e.to_string()))?;
        Ok(Self {
            tx: Some(tx),
            thread: Some(thread),
        })
    }

    fn call(&self, cmd: Command) -> Result<Status> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .as_ref()
            .ok_or(Error::Exited)?
            .send((cmd, tx))
            .map_err(|_| Error::Exited)?;
        rx.recv().map_err(|_| Error::Exited)?
    }

    /// Resume, or restart from the beginning after natural EOF.
    pub fn play(&self) -> Result<Status> {
        self.call(Command::Play)
    }
    pub fn pause(&self) -> Result<Status> {
        self.call(Command::Pause)
    }
    pub fn stop(&self) -> Result<Status> {
        self.call(Command::Stop)
    }
    pub fn seek_to_frame(&self, frame: u64) -> Result<Status> {
        self.call(Command::Seek(frame))
    }
    pub fn status(&self) -> Result<Status> {
        self.call(Command::Status)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Stream {
    sink: Box<dyn Sink>,
    source: Vec<u8>,
    float: Option<Vec<u8>>,
    offset: usize,
    end: usize,
    submitted: u64,
    draining: bool,
    progress: Instant,
}

struct Worker {
    input: BufferedDecoder,
    options: Options,
    factory: Factory,
    status: Status,
    stream: Option<Stream>,
}

impl Worker {
    fn run(&mut self, rx: Receiver<Call>) {
        let mut wait = false;
        loop {
            let request = if self.stream.is_some() {
                let delay = if wait {
                    Duration::from_millis(2)
                } else {
                    Duration::ZERO
                };
                rx.recv_timeout(delay)
            } else {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match request {
                Ok((cmd, reply)) => {
                    let result = self.control(cmd);
                    if let Err(e) = &result {
                        if !matches!(e, Error::Decode(hifi_audio_core::Error::OutOfRange { .. })) {
                            self.fail(e);
                        }
                    }
                    let _ = reply.send(result.map(|_| self.status.clone()));
                }
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.stream.is_some() {
                match self.tick() {
                    Ok(blocked) => wait = blocked,
                    Err(e) => self.fail(&e),
                }
            }
        }
    }

    fn fail(&mut self, e: &Error) {
        self.stream = None;
        self.status.state = State::Failed;
        self.status.error = Some(e.to_string());
    }

    fn begin(&mut self) -> Result<()> {
        let src = self.status.source.format;
        self.status.output = None;
        self.input.seek_to_frame(self.status.position)?;
        let (sink, report) = output::negotiate(src, &self.options, self.factory)?;
        let frames = (src.sample_rate as usize / 50).clamp(128, 4096);
        let float = (report.submitted != src)
            .then(|| Vec::with_capacity(frames * report.submitted.frame_bytes()));
        self.stream = Some(Stream {
            sink,
            source: vec![0; frames * src.frame_bytes()],
            float,
            offset: 0,
            end: 0,
            submitted: self.status.position,
            draining: false,
            progress: Instant::now(),
        });
        self.status.output = Some(report);
        self.status.state = State::Playing;
        self.status.error = None;
        Ok(())
    }

    fn control(&mut self, cmd: Command) -> Result<()> {
        match cmd {
            Command::Play if self.stream.is_none() => {
                if self.status.position == self.status.source.total_frames {
                    self.status.position = 0;
                }
                self.begin()?;
            }
            Command::Pause if self.stream.is_some() => {
                // Releasing the endpoint avoids holding exclusivity while paused.
                // Only frames consumed by the output count toward resume position.
                let mut stream = self.stream.take().unwrap();
                let consumed = stream.submitted.saturating_sub(stream.sink.queued()?);
                self.status.position = self.status.position.max(consumed);
                self.status.state = State::Paused;
            }
            Command::Stop => {
                self.stream = None;
                self.status.state = State::Stopped;
                self.status.position = 0;
                self.status.error = None;
                self.status.output = None;
            }
            Command::Seek(frame) => {
                let total = self.status.source.total_frames;
                if frame > total {
                    return Err(hifi_audio_core::Error::OutOfRange {
                        requested: frame,
                        total,
                    }
                    .into());
                }
                let playing = self.stream.take().is_some();
                self.status.position = frame;
                self.status.error = None;
                if frame == total {
                    self.status.state = State::Finished;
                } else if playing {
                    self.begin()?;
                } else {
                    self.status.state = State::Paused;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// One output operation. Pending input and a full sink both
    /// yield to controls. Retain the tail of every partial write until accepted.
    fn tick(&mut self) -> Result<bool> {
        let s = self.stream.as_mut().unwrap();
        let source = self.status.source.format;
        let dst_stride = self.status.output.as_ref().unwrap().submitted.frame_bytes();
        if s.progress.elapsed() > Duration::from_secs(10) {
            return Err(Error::Output("no playback progress for 10s".into()));
        }
        if !s.draining {
            let at = s.submitted.saturating_sub(s.sink.queued()?);
            if at > self.status.position {
                self.status.position = at;
                s.progress = Instant::now();
            }
            if s.offset == s.end {
                let Some(n) = self.input.try_read_frames(&mut s.source)? else {
                    return Ok(true);
                };
                if n == 0 {
                    s.draining = true;
                } else {
                    if let Some(buf) = &mut s.float {
                        output::to_float(
                            &s.source[..n * source.frame_bytes()],
                            source.sample_format,
                            buf,
                        );
                    }
                    s.offset = 0;
                    s.end = n * dst_stride;
                }
            }
        }
        if s.draining {
            if s.sink.drained()? {
                self.stream = None;
                self.status.position = self.status.source.total_frames;
                self.status.state = State::Finished;
            }
            return Ok(true);
        }
        let data = s.float.as_ref().unwrap_or(&s.source);
        let n = s.sink.write(&data[s.offset..s.end])?;
        if n > (s.end - s.offset) / dst_stride {
            return Err(Error::Output(
                "backend over-reported accepted frames".into(),
            ));
        }
        if n > 0 {
            s.offset += n * dst_stride;
            s.submitted += n as u64;
            s.progress = Instant::now();
        }
        Ok(n == 0)
    }
}

#[cfg(test)]
mod tests;

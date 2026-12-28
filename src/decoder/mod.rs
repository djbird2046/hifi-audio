mod ape;
mod media;
#[cfg(feature = "wavpack")]
mod wavpack;

use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use crate::{Error, Result, StreamInfo};

/// One call decodes one packet, starting at exactly the expected PCM frame.
/// Seek returns the first frame of the packet containing the request.
trait Packets: Send {
    fn decode(&mut self, start: u64, out: &mut Vec<u8>) -> Result<()>;
    fn seek(&mut self, frame: u64) -> Result<u64>;
}

/// Seekable, pull-based decoder. The current codec packet is retained across
/// small reads. Use on a worker thread because decoding may block on disk.
pub struct Decoder {
    info: StreamInfo,
    packets: Box<dyn Packets>,
    packet: Vec<u8>,
    start: u64,
    position: u64,
    failed: bool,
}

impl Decoder {
    /// Open an existing audio file. The stream must have a known frame count
    /// or enough packet information to determine it.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let mut file = File::open(path)?;
        let mut magic = [0; 4];
        file.read_exact(&mut magic)?;
        file.rewind()?;
        let (info, packets) = match &magic {
            b"MAC " => ape::open(file)?,
            #[cfg(feature = "wavpack")]
            b"wvpk" => wavpack::open(path)?,
            #[cfg(not(feature = "wavpack"))]
            b"wvpk" => return Err(Error::Unsupported("enable the wavpack feature")),
            _ => media::open(file, path)?,
        };
        if info.total_frames == 0 || info.total_frames > i64::MAX as u64 {
            return Err(Error::Invalid("missing or invalid audio frame count"));
        }
        Ok(Self {
            info,
            packets,
            packet: Vec::new(),
            start: 0,
            position: 0,
            failed: false,
        })
    }

    pub fn info(&self) -> StreamInfo {
        self.info
    }

    /// Index of the next PCM frame to read.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Return up to one packet of interleaved PCM, measured in complete frames.
    /// A short read is normal. Zero means EOF. Bytes after the last complete
    /// frame are untouched. A decoding error never yields substitute silence.
    pub fn read_frames(&mut self, dst: &mut [u8]) -> Result<usize> {
        let stride = self.info.format.frame_bytes();
        let capacity = dst.len() / stride;
        if capacity == 0 {
            return Err(Error::BufferTooSmall);
        }
        if self.failed {
            return Err(Error::NeedsSeek);
        }
        if self.position == self.info.total_frames {
            return Ok(0);
        }

        if self.position == self.packet_end() {
            self.failed = true;
            self.fill(self.position)?;
            self.failed = false;
        }
        let from = (self.position - self.start) as usize * stride;
        let count = capacity.min((self.packet.len() - from) / stride);
        let bytes = count * stride;
        dst[..bytes].copy_from_slice(&self.packet[from..from + bytes]);
        self.position += count as u64;
        Ok(count)
    }

    /// Seek to an absolute PCM frame. Seeking to the exact end is legal.
    /// Out-of-range requests leave the decoder untouched.
    pub fn seek_to_frame(&mut self, frame: u64) -> Result<()> {
        if frame > self.info.total_frames {
            return Err(Error::OutOfRange {
                requested: frame,
                total: self.info.total_frames,
            });
        }
        if !self.failed && (self.start..=self.packet_end()).contains(&frame) {
            self.position = frame;
            return Ok(());
        }

        self.failed = true;
        if frame == self.info.total_frames {
            self.packet.clear();
            self.start = frame;
        } else {
            let mut cursor = self.packets.seek(frame)?;
            if cursor > frame {
                return Err(Error::Invalid("decoder overshot requested position"));
            }
            // Indexes may point to an earlier packet. Consume any preroll
            // exactly once, without exposing it to the caller.
            loop {
                self.fill(cursor)?;
                cursor = self.packet_end();
                if frame < cursor {
                    break;
                }
            }
        }
        self.position = frame;
        self.failed = false;
        Ok(())
    }

    fn packet_end(&self) -> u64 {
        self.start + (self.packet.len() / self.info.format.frame_bytes()) as u64
    }

    fn fill(&mut self, start: u64) -> Result<()> {
        self.packet.clear();
        self.packets.decode(start, &mut self.packet)?;
        self.start = start;
        if self.packet.is_empty() || self.packet.len() % self.info.format.frame_bytes() != 0 {
            return Err(Error::Invalid("empty or misaligned PCM packet"));
        }
        if self.packet_end() > self.info.total_frames {
            return Err(Error::Invalid("PCM exceeds declared frame count"));
        }
        Ok(())
    }
}

use ape_decoder::ApeDecoder;
use std::{fs::File, io::BufReader};

use super::Packets;
use crate::{Codec, Error, PcmFormat, Result, SampleFormat, StreamInfo};

struct Ape(ApeDecoder<BufReader<File>>);

pub(super) fn open(file: File) -> Result<(StreamInfo, Box<dyn Packets>)> {
    let decoder = ApeDecoder::new(BufReader::new(file)).map_err(Error::decode)?;
    let meta = decoder.info();
    if meta.is_floating_point || meta.is_big_endian || !matches!(meta.bits_per_sample, 16 | 24 | 32)
    {
        return Err(Error::Unsupported(
            "APE requires little-endian 16/24/32-bit integers",
        ));
    }
    if meta.blocks_per_frame == 0
        || meta.total_frames == 0
        || !(1..=meta.blocks_per_frame).contains(&meta.final_frame_blocks)
    {
        return Err(Error::Invalid("invalid APE block count"));
    }
    let format = PcmFormat::new(
        meta.sample_rate,
        meta.channels.into(),
        0,
        SampleFormat::integer(meta.bits_per_sample.into())?,
    )?;
    let info = StreamInfo {
        codec: Codec::Ape,
        format,
        total_frames: meta.total_samples,
    };
    Ok((info, Box::new(Ape(decoder))))
}

impl Packets for Ape {
    fn seek(&mut self, frame: u64) -> Result<u64> {
        let index = self.0.seek(frame).map_err(Error::decode)?;
        Ok(index.actual_sample - u64::from(index.skip_samples))
    }

    fn decode(&mut self, start: u64, out: &mut Vec<u8>) -> Result<()> {
        let meta = self.0.info();
        let index = (start / u64::from(meta.blocks_per_frame)) as u32;
        let expected = meta.frame_samples(index) as usize * usize::from(meta.block_align);
        *out = self.0.decode_frame(index).map_err(Error::decode)?;
        if out.len() != expected {
            return Err(Error::Invalid("truncated APE packet"));
        }
        Ok(())
    }
}

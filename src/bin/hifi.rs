//! Inspect lossless audio or write interleaved PCM to a new file.
use hifi_audio_core::Decoder;
use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    process::ExitCode,
};

fn main() -> ExitCode {
    if let Err(e) = run() {
        eprintln!("hifi: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let usage = "usage: hifi inspect INPUT | hifi verify INPUT REFERENCE.pcm | hifi decode INPUT OUTPUT.pcm [START_FRAME [FRAME_COUNT]]";
    let mode = match args.first().and_then(|s| s.to_str()) {
        Some("inspect") if args.len() == 2 => "inspect",
        Some("verify") if args.len() == 3 => "verify",
        Some("decode") if (3..=5).contains(&args.len()) => "decode",
        _ => return Err(usage.into()),
    };
    let mut decoder = Decoder::open(&args[1])?;
    let info = decoder.info();
    let format = info.format;
    println!(
        "{:?}  {} Hz  {:?}  {} ch  mask={:#x}  {} frames",
        info.codec,
        format.sample_rate,
        format.sample_format,
        format.channels(),
        format.channel_mask,
        info.total_frames
    );
    match mode {
        "inspect" => return Ok(()),
        "verify" => return verify(decoder, File::open(&args[2])?),
        _ => {}
    }
    let parse = |index: usize| {
        args.get(index)
            .map(|s| s.to_string_lossy().parse::<u64>())
            .transpose()
    };
    let start = parse(3)?.unwrap_or(0);
    decoder.seek_to_frame(start)?;
    let mut remaining = parse(4)?.unwrap_or(info.total_frames - start);
    if remaining > info.total_frames - start {
        return Err("requested range exceeds track duration".into());
    }
    let stride = format.frame_bytes();
    let mut buffer = vec![0; 4096 * stride];
    let mut output = BufWriter::new(File::create_new(&args[2])?);
    while remaining > 0 {
        let bytes = remaining.min(4096) as usize * stride;
        let n = decoder.read_frames(&mut buffer[..bytes])?;
        if n == 0 {
            return Err("unexpected end of audio".into());
        }
        output.write_all(&buffer[..n * stride])?;
        remaining -= n as u64;
    }
    output.flush()?;
    println!(
        "Wrote frames {}..{} (interleaved PCM)",
        start,
        decoder.position()
    );
    Ok(())
}

fn verify(mut decoder: Decoder, file: File) -> Result<(), Box<dyn std::error::Error>> {
    let info = decoder.info();
    let stride = info.format.frame_bytes();
    let width = (info.format.sample_format.bits() / 8) as usize;
    let mut reference = BufReader::new(file);
    let mut decoded = vec![0; 4096 * stride];
    let mut expected = vec![0; decoded.len()];
    loop {
        let start = decoder.position();
        let n = decoder.read_frames(&mut decoded)?;
        if n == 0 {
            break;
        }
        let actual = &decoded[..n * stride];
        let bytes = &mut expected[..n * stride];
        reference.read_exact(bytes)?;
        if let Some(i) = actual.iter().zip(bytes.iter()).position(|(a, b)| a != b) {
            let frame = start + (i / stride) as u64;
            let channel = i % stride / width;
            let offset = i / width * width;
            return Err(format!("PCM mismatch at frame {frame}, channel {channel} (zero-based), decoded {:02x?}, reference {:02x?}",
                &actual[offset..offset+width], &bytes[offset..offset+width]).into());
        }
    }
    if reference.read(&mut [0])? != 0 {
        return Err("reference contains trailing PCM data".into());
    }
    println!(
        "PCM matches the reference for all {} frames",
        info.total_frames
    );
    Ok(())
}

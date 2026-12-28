#!/usr/bin/env python3
"""Rebuild the small, non-musical test vectors. Requires Python 3 and FFmpeg."""
from pathlib import Path
from shutil import copyfile
import struct
import subprocess
import zlib

ROOT = Path(__file__).resolve().parents[1]
HERE = ROOT / "tests" / "data"


def ramp(name, codec, bits, rate, channels, frames):
    # Signed edge cases, then dissimilar samples on each channel. The lower
    # byte changes every frame, so truncating 24-bit values cannot pass.
    limit = 1 << (bits - 1)
    edge = [-limit, limit - 1, 0, -1, 1, 255, -256, 256]
    samples = bytearray()
    for n in range(frames * channels):
        sample = edge[n] if n < len(edge) else ((n * 257) % (2 * limit)) - limit
        samples.extend(sample.to_bytes(bits // 8, "little", signed=True))
    args = ["ffmpeg", "-v", "error", "-y", "-f", f"s{bits}le", "-ar", str(rate),
            "-ac", str(channels), "-i", "pipe:0", "-c:a", codec, "-fflags",
            "+bitexact", "-flags:a", "+bitexact", str(HERE / name)]
    subprocess.run(args, input=samples, check=True)


def silence_ape():
    # Two stereo 16-bit Monkey's Audio frames using the special silence flags.
    lengths = (1024, 73)
    packets = b"".join(struct.pack("<II8x", (zlib.crc32(bytes(4 * n)) >> 1) | 0x80000000, 3)
                       for n in lengths)
    descriptor = struct.pack("<4sHH7I16x", b"MAC ", 3990, 0, 52, 24, 8, 0, len(packets), 0, 0)
    header = struct.pack("<HHIIIHHI", 2000, 32, *lengths, 2, 16, 2, 44100)
    (HERE / "silence.ape").write_bytes(descriptor + header + struct.pack("<II", 84, 100) + packets)


if __name__ == "__main__":
    ramp("ramp.flac", "flac", 24, 96000, 2, 10531)
    player_data = ROOT / "player" / "tests" / "data"
    player_data.mkdir(parents=True, exist_ok=True)
    copyfile(HERE / "ramp.flac", player_data / "ramp.flac")
    ramp("ramp.m4a", "alac", 24, 96000, 2, 10531)
    ramp("ramp.aiff", "pcm_s16be", 16, 44100, 1, 319)
    ramp("ramp.wv", "wavpack", 16, 48000, 2, 1003)
    silence_ape()

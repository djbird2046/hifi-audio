#!/usr/bin/env python3
"""Rebuild the small, non-musical test vectors. Requires Python 3 and FFmpeg."""
from pathlib import Path
from shutil import copyfile
import math
import struct
import subprocess
import zlib

ROOT = Path(__file__).resolve().parents[1]
HERE = ROOT / "tests" / "data"
PLAYER_DATA = ROOT / "player" / "tests" / "data"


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


def lossy_fixtures():
    rate = 48000
    frames = 62611
    pcm = bytearray()
    for frame in range(frames):
        # Distinct left/right test tones with quieter sections to exercise VBR.
        level = 1.0 if frame < 12000 or 25000 <= frame < 42500 else 0.15
        left = round(11000 * level * math.sin(math.tau * 311 * frame / rate))
        right = round(8500 * level * math.sin(math.tau * 523 * frame / rate))
        pcm.extend(struct.pack("<hh", left, right))

    mp3 = ["-c:a", "libmp3lame", "-q:a", "5"]
    aac = ["-c:a", "aac", "-profile:a", "aac_low", "-b:a", "128k"]
    outputs = (
        ("lossy.mp3", [*mp3, "-metadata", "title=Codec test signal"]),
        ("lossy-no-xing.mp3", [*mp3, "-write_xing", "0"]),
        ("lossy.m4a", aac),
        ("lossy.aac", aac),
        ("lossy.ogg", ["-c:a", "vorbis", "-strict", "experimental", "-q:a", "4"]),
        ("lossy.opus", ["-c:a", "libopus", "-b:a", "96k"]),
    )

    def encode(name, channels, samples, options):
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-f", "s16le", "-ar", str(rate), "-ac", str(channels),
             "-i", "pipe:0", *options, "-fflags", "+bitexact", "-flags:a", "+bitexact", str(HERE / name)],
            input=samples, check=True,
        )

    for name, options in outputs:
        encode(name, 2, pcm, options)
    encode("lossy-mono.mp3", 2, pcm[:23040 * 4],
           ["-ac", "1", "-ar", "22050", "-c:a", "libmp3lame", "-b:a", "48k"])
    encode("lossy-short.opus", 2, pcm[:240 * 4], ["-ac", "1", "-c:a", "libopus"])

    # Give each WAVE 5.1 speaker a distinct frequency to catch channel swaps.
    surround = bytearray()
    for frame in range(13440):
        values = [round(4000 * math.sin(math.tau * hz * frame / rate))
                  for hz in (293, 421, 544, 79, 671, 755)]
        surround.extend(struct.pack("<6h", *values))
    encode("lossy-surround.opus", 6, surround,
           ["-ch_layout", "5.1", "-c:a", "libopus", "-mapping_family", "1"])

    PLAYER_DATA.mkdir(parents=True, exist_ok=True)
    copyfile(HERE / "lossy.opus", PLAYER_DATA / "lossy.opus")


if __name__ == "__main__":
    ramp("ramp.flac", "flac", 24, 96000, 2, 10531)
    PLAYER_DATA.mkdir(parents=True, exist_ok=True)
    copyfile(HERE / "ramp.flac", PLAYER_DATA / "ramp.flac")
    ramp("ramp.m4a", "alac", 24, 96000, 2, 10531)
    ramp("ramp.aiff", "pcm_s16be", 16, 44100, 1, 319)
    ramp("ramp.wv", "wavpack", 16, 48000, 2, 1003)
    silence_ape()
    lossy_fixtures()

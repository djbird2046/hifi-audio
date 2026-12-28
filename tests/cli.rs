use std::{fs, process::Command};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_hifi"))
}

#[test]
fn compare_catches_low_bit_changes_and_length_mismatches() {
    let dir = tempfile::tempdir().unwrap();
    let reference = dir.path().join("reference.pcm");
    let decode = || {
        cli()
            .args(["decode", "tests/data/ramp.flac"])
            .arg(&reference)
            .output()
            .unwrap()
    };
    let verify = || {
        cli()
            .args(["verify", "tests/data/ramp.m4a"])
            .arg(&reference)
            .output()
            .unwrap()
    };
    assert!(decode().status.success());
    assert!(
        !decode().status.success(),
        "refuse to overwrite an existing file"
    );
    assert!(verify().status.success());
    let mut bytes = fs::read(&reference).unwrap();
    let at = 9187 * 6 + 3;
    bytes[at] ^= 1;
    fs::write(&reference, &bytes).unwrap();
    let mismatch = verify();
    assert!(!mismatch.status.success());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("frame 9187, channel 1"));
    bytes[at] ^= 1;
    bytes.push(0);
    fs::write(&reference, &bytes).unwrap();
    assert!(!verify().status.success());
    fs::write(&reference, &bytes[..bytes.len() - 2]).unwrap();
    assert!(!verify().status.success());
}

#[test]
fn export_region_uses_exact_pcm_frame_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("part.pcm");
    let region = |count: &str| {
        cli()
            .args(["decode", "tests/data/ramp.flac"])
            .arg(&output)
            .args(["8191", count])
            .output()
            .unwrap()
    };
    assert!(!region("2341").status.success());
    assert!(!output.exists());
    assert!(region("3").status.success());
    let data = fs::read(output).unwrap();
    assert_eq!(data.len(), 18);
    for i in 0..6 {
        assert_eq!(
            &data[i * 3..i * 3 + 3],
            &(((8191 * 2 + i as i32) * 257) - 8388608).to_le_bytes()[..3]
        );
    }
}

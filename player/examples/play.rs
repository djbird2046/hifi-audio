//! Play a local file through a selected output. The host chooses its policy.
use hifi_audio_player::{Mode, Options, Player, State};
use std::{env, error::Error, thread::sleep, time::Duration};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: play FILE [standard|hifi|strict] [device]")?;
    let mode = match args.next().as_deref() {
        Some("standard") => Mode::Standard,
        Some("hifi") | None => Mode::HiFi,
        Some("strict") => Mode::BitPerfect,
        _ => return Err("unknown playback mode".into()),
    };
    let options = Options {
        mode,
        device: args.next(),
    };
    if args.next().is_some() {
        return Err("unexpected extra argument".into());
    }
    let player = Player::open(path, options)?;
    let status = player.play()?;
    eprintln!("Source {:?}\nOutput {:?}", status.source, status.output);
    loop {
        let status = player.status()?;
        match status.state {
            State::Finished => return Ok(()),
            State::Failed => return Err(status.error.unwrap_or_default().into()),
            _ => sleep(Duration::from_millis(50)),
        }
    }
}

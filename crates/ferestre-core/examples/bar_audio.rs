//! Follow and set the volume of one launch's streams, as the bar does.
//!
//!     cargo run -p ferestre-core --example bar_audio -- FOLDER PID [native]
//!
//! FOLDER is the launch's `FERESTRE_BAR_DIR` and PID its `ferestre run`. With
//! `native` its game may be a Linux program.
//! Prints each state as a line of JSON. Lines on stdin are commands: `volume
//! 0.5`, `mute`, `unmute`. Ends with its stdin. Used by
//! `tests/run-bar-audio-tests.sh`.

use ferestre_core::bar::audio::{Audio, AudioCommand};
use ferestre_core::bar::{start_time, Launch};
use std::path::Path;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (folder, pid, native) = match &args[..] {
        [folder, pid] => (folder, pid, false),
        [folder, pid, word] if word == "native" => (folder, pid, true),
        _ => anyhow::bail!("usage: bar_audio FOLDER PID [native]"),
    };
    let pid = pid.parse()?;
    let started = start_time(Path::new("/proc"), pid);
    let launch = Launch {
        id: String::new(),
        pid,
        start_time: started.ok_or_else(|| anyhow::anyhow!("no such process"))?,
        name: String::new(),
        product_id: String::new(),
        title_id: None,
        player: None,
        capabilities: Vec::new(),
        can_stop: false,
        can_suspend: false,
        suspend_refusal: None,
        away: 0,
        native,
    };
    let audio = Audio::start(&launch, Path::new(folder), |state| {
        println!("{}", serde_json::to_string(&state).unwrap_or_default());
    })?;
    for line in std::io::stdin().lines() {
        match line?.split_whitespace().collect::<Vec<_>>()[..] {
            ["volume", volume] => audio.send(AudioCommand::SetVolume(volume.parse()?)),
            ["mute"] => audio.send(AudioCommand::SetMuted(true)),
            ["unmute"] => audio.send(AudioCommand::SetMuted(false)),
            _ => eprintln!("unknown command"),
        }
    }
    Ok(())
}

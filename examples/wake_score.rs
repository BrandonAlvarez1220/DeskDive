//! Score recordings against wake templates, as the live listener would:
//!   cargo run --release --example wake_score -- <templates dir> <clip.wav>...
//! Prints the smallest distance seen while sliding over each clip.
use std::{env, path::PathBuf};

use deskdive::wake::{RATE, WakeConfig, WakeWord, read_wav};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let dir = PathBuf::from(
        args.next()
            .ok_or("usage: wake_score <templates> <clip>...")?,
    );
    let wake = WakeWord::load(&WakeConfig {
        samples: Some(dir),
        ..WakeConfig::default()
    })?;
    for clip in args {
        let clip = PathBuf::from(clip);
        let mut audio = vec![0i16; RATE as usize / 2];
        audio.extend(read_wav(&clip)?);
        audio.extend(vec![0i16; RATE as usize / 2]);
        let step = RATE as usize / 10;
        let best = (step..=audio.len())
            .step_by(step)
            .filter_map(|end| wake.distance(&audio[end.saturating_sub(RATE as usize * 3)..end]))
            .fold(f32::INFINITY, f32::min);
        println!("{best:.3}\t{}", clip.display());
    }
    Ok(())
}

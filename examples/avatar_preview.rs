//! Render every avatar mood to PNG frames, without a desktop:
//!   cargo run --release --example avatar_preview -- personas/miss-minutes out/
use std::{env, fs, path::PathBuf, sync::Arc, time::Duration};

use deskdive::overlay::{AVATAR_HEIGHT, Avatar, AvatarConfig, AvatarSprites, Mood};
use tokio::time::Instant;

const FPS: u64 = 25;
const SECONDS_PER_MOOD: u64 = 3;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let sprites = PathBuf::from(args.next().ok_or("usage: avatar_preview <sprites> <out>")?);
    let out = PathBuf::from(args.next().ok_or("usage: avatar_preview <sprites> <out>")?);
    fs::create_dir_all(&out)?;
    let config = AvatarConfig {
        sprites: Arc::new(AvatarSprites::load(&sprites)?),
        height: AVATAR_HEIGHT,
    };
    let start = Instant::now();
    let mut avatar = Avatar::new(config, start);
    let frame = Duration::from_millis(1_000 / FPS);
    let mut n = 0;
    // Celebrating follows busy work, as it does in a session.
    for mood in [
        Mood::Idle,
        Mood::Listening,
        Mood::Thinking,
        Mood::Acting,
        Mood::Reviewing,
        Mood::Idle,
        Mood::Paused,
    ] {
        for _ in 0..SECONDS_PER_MOOD * FPS {
            let now = start + frame * n;
            avatar.observe(mood, now);
            let name = format!("{n:04}-{:?}.png", avatar.mood()).to_lowercase();
            fs::write(out.join(name), avatar.frame(now, 1.).encode_png()?)?;
            n += 1;
        }
    }
    println!("{n} frames in {}", out.display());
    Ok(())
}

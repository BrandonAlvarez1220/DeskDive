//! `deskdive wake record` and `deskdive wake test`.
use std::sync::Arc;

use deskdive::{
    audio,
    models::{ModelBundle, routing::RoutingConfig},
    wake::{self, Recorder, WakeConfig, WakeWord},
};
use futures::StreamExt;

use crate::Error;

fn section(config: &RoutingConfig) -> Result<&WakeConfig, Error> {
    config.wake.as_ref().ok_or_else(|| {
        "No [wake] section. Add one to the file given with --config, for example:\n\n\
         [wake]\nphrase = \"Miss Minutes\"\nsamples = \"miss-minutes/wake\"\n"
            .into()
    })
}

fn phrase(config: &WakeConfig) -> &str {
    config.phrase.as_deref().unwrap_or("the wake word")
}

/// Record `count` takes of the phrase into `[wake] samples`.
pub async fn record(config: &RoutingConfig, count: u8) -> Result<(), Error> {
    let wake = section(config)?;
    let dir = wake
        .samples
        .as_ref()
        .ok_or("[wake] needs samples = \"folder\" to know where to save recordings")?;
    let audio = audio::platform_audio()?;
    let mut microphone = audio.capture_16k();
    eprintln!(
        "Recording \"{}\" {count} times. Speak as you normally would, about a\n\
         hand's width further from the microphone each time helps.",
        phrase(wake)
    );
    for take in 1..=count {
        let mut recorder = Recorder::new();
        let mut prompted = false;
        eprintln!("\n[{take}/{count}] Stay quiet for a moment...");
        let samples = loop {
            let chunk = microphone.next().await.ok_or("The microphone stopped")??;
            if recorder.ready() && !prompted {
                eprintln!("[{take}/{count}] Now say \"{}\".", phrase(wake));
                prompted = true;
            }
            if let Some(samples) = recorder.push(&chunk) {
                break samples;
            }
        };
        let path = wake::next_recording(dir)?;
        wake::write_wav(&path, &samples)?;
        eprintln!(
            "Saved {:.1} s to {}",
            samples.len() as f32 / wake::RATE as f32,
            path.display()
        );
    }
    eprintln!("\nDone. Check it with: deskdive wake test --config <file>");
    Ok(())
}

/// Listen and report, per utterance, how close it came to the recordings.
pub async fn test(config: &RoutingConfig) -> Result<(), Error> {
    let section = section(config)?;
    let wake = WakeWord::load(section)?;
    if !wake.hears_audio() {
        return Err(
            "[wake] has no recordings to compare against. Run deskdive wake record.".into(),
        );
    }
    let threshold = section.threshold.unwrap_or(wake::DEFAULT_THRESHOLD);
    let audio = audio::platform_audio()?;
    let mut microphone = audio.capture_16k();
    eprintln!(
        "Listening. Say \"{}\" and other things; press Ctrl+C to stop.\n\
         Lower numbers are closer. Wakes below {threshold:.3}.",
        phrase(section)
    );
    let mut history: Vec<i16> = Vec::new();
    let mut pending = 0;
    let mut closest: Option<f32> = None;
    // Same rule as a session's listener: keep matching briefly after the voice fades.
    let mut hangover = 0;
    while let Some(chunk) = microphone.next().await {
        let chunk = chunk?;
        pending += chunk.len();
        history.extend(chunk);
        let keep = wake::RATE as usize * 3;
        if history.len() > keep {
            history.drain(..history.len() - keep);
        }
        if pending < wake::RATE as usize / 10 {
            continue;
        }
        pending = 0;
        let recent = &history[history.len().saturating_sub(wake::RATE as usize / 2)..];
        if wake::speaking(recent) {
            hangover = wake::HANGOVER;
        } else {
            hangover = hangover.saturating_sub(wake::RATE as usize / 10);
        }
        if wake::speaking(recent) || hangover > 0 {
            if let Some(d) = wake.distance(&history) {
                closest = Some(closest.map_or(d, |c| c.min(d)));
            }
        } else if let Some(d) = closest.take() {
            let verdict = if d < threshold { "WAKE" } else { "-" };
            println!("{d:.3}  {verdict}");
        }
    }
    Ok(())
}

/// The wake word a session should listen for, checked against its models:
/// a brain that hears raw audio needs recordings, a transcriber a phrase.
/// A broken setup is an error rather than a silently open microphone.
pub fn for_session(
    config: &RoutingConfig,
    models: &ModelBundle,
    voice: bool,
) -> Result<Option<Arc<WakeWord>>, Error> {
    let Some(section) = &config.wake else {
        return Ok(None);
    };
    if !voice || !models.capabilities.speech_input {
        return Ok(None);
    }
    let wake = WakeWord::load(section).map_err(|e| format!("Wake word: {e}"))?;
    if models.capabilities.brain_audio_input && !wake.hears_audio() {
        return Err(
            "Wake word: this brain hears raw audio, so it needs recordings. \
                    Set [wake] samples and run deskdive wake record."
                .into(),
        );
    }
    if !models.capabilities.brain_audio_input && !wake.has_phrase() {
        return Err("Wake word: this speech model writes text, so [wake] needs a phrase.".into());
    }
    Ok(Some(Arc::new(wake)))
}

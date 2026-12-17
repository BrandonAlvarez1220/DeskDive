//! A wake word keeps the microphone from reaching the brain until it is heard.
#[path = "control_support.rs"]
pub mod support;

use std::{f32::consts::PI, sync::Arc, time::Duration};

use deskdive::{
    control::SessionState,
    models::{BrainInput, ModelCapabilities},
    wake::{RATE, WakeWord},
};
use tokio::time::timeout;

use support::*;

/// A synthetic word: a gliding tone with harmonics, between short silences.
fn word(from: f32, to: f32, speed: f32) -> Vec<i16> {
    let n = (RATE as f32 * 0.7 / speed) as usize;
    let mut phase = 0f32;
    let silence = vec![0i16; RATE as usize / 5];
    let voiced: Vec<i16> = (0..n)
        .map(|i| {
            let t = i as f32 / n as f32;
            phase += 2. * PI * (from + (to - from) * t) / RATE as f32;
            let s = phase.sin() + 0.5 * (2. * phase).sin() + 0.3 * (3.3 * phase).sin();
            (s * (PI * t).sin() * 8_000.) as i16
        })
        .collect();
    [silence.clone(), voiced, silence].concat()
}

fn duplex() -> Arc<Harness> {
    Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            brain_audio_input: true,
            ..Default::default()
        },
        ..Default::default()
    })
}

#[tokio::test]
async fn speech_without_the_wake_word_never_reaches_the_brain() {
    let io = duplex();
    let wake = WakeWord::from_recordings(&[word(300., 900., 1.), word(310., 880., 1.1)], 0.15);
    let control = io
        .start_with(deskdive::control::ControlConfig {
            wake: Some(Arc::new(wake)),
            ..config()
        })
        .await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    let send = |audio: Vec<i16>| {
        for chunk in audio.chunks(320) {
            mic.unbounded_send(chunk.to_vec()).unwrap();
        }
    };

    // Loud, sustained voice that would open a turn without a wake word.
    send(vec![2_048; RATE as usize]);
    send(word(900., 250., 1.));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(io.brains.lock().unwrap().is_empty(), "woke on other speech");
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );

    // The phrase opens the turn, and the brain hears it said.
    send(word(300., 900., 0.95));
    timeout(Duration::from_secs(5), async {
        while io.brain_inputs.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the wake word should open a turn");
    let inputs = io.brain_inputs.lock().unwrap();
    assert!(
        matches!(&inputs[0], BrainInput::Audio(pcm) if pcm.len() > RATE as usize / 2),
        "the brain should receive the audio holding the phrase"
    );
}

/// Turns each microphone packet into the next scripted transcript.
struct Script(std::sync::Mutex<Vec<&'static str>>);

impl deskdive::models::Speech for Script {
    fn open(
        &self,
        _: deskdive::models::Ctx,
        input: deskdive::models::Input<deskdive::models::Pcm>,
    ) -> deskdive::models::Output<deskdive::models::SpeechEvent> {
        use futures::StreamExt;
        let lines: Vec<&'static str> = std::mem::take(&mut *self.0.lock().unwrap());
        input
            .zip(futures::stream::iter(lines))
            .map(|(_, text)| Ok(deskdive::models::SpeechEvent::Final(text.into())))
            .boxed()
    }
}

async fn transcribed(lines: Vec<&'static str>) -> Vec<BrainInput> {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let wake = deskdive::wake::WakeWord::load(&deskdive::wake::WakeConfig {
        phrase: Some("Miss Minutes".into()),
        ..Default::default()
    })
    .unwrap();
    let count = lines.len();
    let _control = deskdive::control::start_control(
        deskdive::control::ControlConfig {
            wake: Some(Arc::new(wake)),
            ..config()
        },
        io.clone(),
        io.clone(),
        Some(io.clone()),
        deskdive::models::ModelBundle {
            brain: io.clone(),
            speech: Arc::new(Script(std::sync::Mutex::new(lines))),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let mic = io.microphones.lock().unwrap()[0].clone();
    for _ in 0..count {
        mic.unbounded_send(vec![1]).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    io.brain_inputs.lock().unwrap().clone()
}

#[tokio::test]
async fn transcripts_need_the_name_or_follow_it_alone() {
    let text = |inputs: &[BrainInput]| -> Vec<String> {
        inputs
            .iter()
            .filter_map(|i| match i {
                BrainInput::Text(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    };
    let ignored = transcribed(vec!["abre Spotify", "mis notas por favor"]).await;
    assert!(text(&ignored).is_empty(), "{:?}", text(&ignored));

    let direct = transcribed(vec!["Miss Minutes, busca música"]).await;
    assert_eq!(text(&direct), ["busca música"]);

    let called = transcribed(vec!["abre Spotify", "Miss Minutes", "abre el explorador"]).await;
    assert_eq!(text(&called), ["abre el explorador"]);
}

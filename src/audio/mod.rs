use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Instant,
};

use futures::{future::BoxFuture, stream::BoxStream};
use thiserror::Error;
use tokio::sync::mpsc;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::LinuxAudio;

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native;
#[cfg(any(test, target_os = "macos", target_os = "windows"))]
mod rate;

mod mock;
pub use mock::MockAudio;

const QUEUE_DEPTH: usize = 8;
const CAPTURE_SAMPLES: usize = 320;

fn capture_stream(
    mut receiver: mpsc::Receiver<Result<Pcm, AudioError>>,
) -> BoxStream<'static, Result<Pcm, AudioError>> {
    Box::pin(futures::stream::poll_fn(move |cx| receiver.poll_recv(cx)))
}

pub use crate::models::Pcm;

/// Open devices lazily, when a capture stream or playback is requested.
pub fn platform_audio() -> Result<Arc<dyn AudioBackend>, AudioError> {
    #[cfg(target_os = "linux")]
    {
        Ok(Arc::new(LinuxAudio::new()))
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        Ok(Arc::new(native::CpalAudio::default()))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err(AudioError::Unavailable(std::env::consts::OS.into()))
    }
}

pub trait AudioBackend: Send + Sync {
    fn capture_16k(&self) -> BoxStream<'static, Result<Pcm, AudioError>>;
    fn play_24k(&self, pcm: Pcm) -> BoxFuture<'_, Result<(), AudioError>>;
    /// Discard both queued and currently playing samples on interruption.
    fn flush_playback(&self) -> BoxFuture<'_, Result<(), AudioError>>;
    fn is_playing(&self) -> bool;
}

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("Audio unavailable: {0}")]
    Unavailable(String),
    #[error("Audio capture failed: {0}")]
    Capture(String),
    #[error("Audio playback failed: {0}")]
    Playback(String),
}

/// Loudness of the speech being played, for the on-screen companion's lip sync.
static VOICE_LEVEL: AtomicU32 = AtomicU32::new(0);
/// Milliseconds after [`voice_epoch`] when [`VOICE_LEVEL`] was last written.
static VOICE_AT: AtomicU64 = AtomicU64::new(0);
/// A level older than this is stale: playback stopped or the device stalled.
const VOICE_STALE_MS: u64 = 150;

fn voice_epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Record the RMS of the samples an output callback just handed to the device.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn publish_voice_level(rms: f32) {
    VOICE_LEVEL.store(rms.max(0.).to_bits(), Ordering::Relaxed);
    VOICE_AT.store(
        voice_epoch().elapsed().as_millis() as u64,
        Ordering::Relaxed,
    );
}

/// RMS of the assistant's voice as it plays, from 0 to 1; 0 when silent.
pub fn voice_level() -> f32 {
    let at = VOICE_AT.load(Ordering::Relaxed);
    if at == 0 && VOICE_LEVEL.load(Ordering::Relaxed) == 0 {
        return 0.;
    }
    let now = voice_epoch().elapsed().as_millis() as u64;
    if now.saturating_sub(at) > VOICE_STALE_MS {
        return 0.;
    }
    f32::from_bits(VOICE_LEVEL.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests;

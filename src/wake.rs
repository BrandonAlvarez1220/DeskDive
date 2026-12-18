//! A personal wake word, detected on this machine before any audio leaves it.
//!
//! The approach is the classic template matcher (as in Rhasspy's Raven or
//! Snowboy's personal models): the user records the phrase a few times, each
//! recording becomes a sequence of MFCC frames, and live audio is compared to
//! those templates with dynamic time warping (DTW), which tolerates saying
//! the phrase faster or slower. No model download, no account, no network.
//!
//! Pipeline per 25 ms frame (10 ms hop):
//! pre-emphasis → Hamming window → 512-point FFT → power spectrum →
//! 26 mel filters → log → DCT → cepstra 1..=12, then the mean of each
//! coefficient over the segment is subtracted (cepstral mean normalisation),
//! which cancels most of the microphone's and room's colouring.
use std::{
    collections::VecDeque,
    f32::consts::PI,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Deserialize;
use thiserror::Error;

pub const RATE: u32 = 16_000;
const FRAME: usize = 400;
const HOP: usize = 160;
const FFT: usize = 512;
const MELS: usize = 26;
pub const CEPSTRA: usize = 12;
/// Seconds of audio kept for matching and handed to the brain on a match.
const HISTORY: usize = RATE as usize * 3;
/// Compare against the templates every 100 ms.
const STEP: usize = RATE as usize / 10;
/// After a match, ignore the microphone for this long.
const REFRACTORY: usize = RATE as usize * 2;
/// Frames quieter than this RMS (about -42 dBFS) never start a match.
const SPEECH_RMS: f32 = 150.;
/// How long matching continues after speech drops below `SPEECH_RMS`.
pub const HANGOVER: usize = RATE as usize / 2;
pub const DEFAULT_THRESHOLD: f32 = 0.08;

pub type Frame = [f32; CEPSTRA];
/// A normalised frame and how it is changing: cepstra then their deltas.
pub type Feature = [f32; CEPSTRA * 2];
/// Live windows are tried at these fractions of a template's length, so a
/// faster or slower phrase still lines up end to end.
const TEMPOS: [f32; 3] = [0.85, 1., 1.15];
/// Extra cost for DTW steps that stretch one sequence against the other.
const SKEW: f32 = 0.5;

/// `[wake]` in a routing TOML.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeConfig {
    /// The phrase, for speech adapters that produce text: "Miss Minutes".
    pub phrase: Option<String>,
    /// Folder of 16 kHz mono WAV recordings of the phrase, for brains that
    /// take raw audio. Relative to the TOML file.
    pub samples: Option<PathBuf>,
    /// DTW distance below which live audio counts as the phrase. Lower is
    /// stricter: fewer false wakes, more missed ones.
    pub threshold: Option<f32>,
}

impl WakeConfig {
    pub fn rebase(&mut self, dir: &Path) {
        if let Some(samples) = &mut self.samples
            && samples.is_relative()
        {
            *samples = dir.join(&samples);
        }
    }
}

#[derive(Debug, Error)]
pub enum WakeError {
    #[error("{0}: {1}")]
    Io(PathBuf, io::Error),
    #[error("{0}: {1}")]
    Wav(PathBuf, String),
    #[error("no recordings in {0}; record some with `deskdive wake record`")]
    Empty(PathBuf),
    #[error("{0}")]
    Config(String),
}

/// What a session listens for.
#[derive(Debug)]
pub struct WakeWord {
    phrase: Option<Vec<String>>,
    templates: Vec<Vec<Feature>>,
    threshold: f32,
}

impl WakeWord {
    /// Load `[wake]`: the phrase and, when given, every recording in `samples`.
    pub fn load(config: &WakeConfig) -> Result<Self, WakeError> {
        let threshold = config.threshold.unwrap_or(DEFAULT_THRESHOLD);
        if !(0.01..=2.).contains(&threshold) {
            return Err(WakeError::Config(
                "[wake] threshold must be between 0.01 and 2".into(),
            ));
        }
        let phrase = config
            .phrase
            .as_deref()
            .map(words)
            .filter(|w| !w.is_empty());
        let mut recordings = Vec::new();
        if let Some(dir) = &config.samples {
            for path in recordings_in(dir)? {
                recordings.push(read_wav(&path)?);
            }
            if recordings.is_empty() {
                return Err(WakeError::Empty(dir.clone()));
            }
        }
        if phrase.is_none() && recordings.is_empty() {
            return Err(WakeError::Config(
                "[wake] needs a phrase, recordings in samples, or both".into(),
            ));
        }
        Ok(Self::new(phrase, &recordings, threshold))
    }

    fn new(phrase: Option<Vec<String>>, recordings: &[Vec<i16>], threshold: f32) -> Self {
        let templates = recordings
            .iter()
            .map(|r| features(mfcc(trim(r))))
            .filter(|t| t.len() >= 20)
            .collect();
        Self {
            phrase,
            templates,
            threshold,
        }
    }

    pub fn from_recordings(recordings: &[Vec<i16>], threshold: f32) -> Self {
        Self::new(None, recordings, threshold)
    }

    /// Whether raw audio can be screened; text needs only the phrase.
    pub fn hears_audio(&self) -> bool {
        !self.templates.is_empty()
    }

    pub fn listener(self: &Arc<Self>) -> Listener {
        Listener {
            wake: Arc::clone(self),
            history: VecDeque::with_capacity(HISTORY),
            pending: 0,
            deaf: 0,
            hangover: 0,
        }
    }

    /// The smallest DTW distance between the end of `audio` and any template.
    pub fn distance(&self, audio: &[i16]) -> Option<f32> {
        let frames = mfcc(audio);
        self.templates
            .iter()
            .flat_map(|template| TEMPOS.map(|tempo| (template, tempo)))
            .filter_map(|(template, tempo)| {
                let len = (template.len() as f32 * tempo).round() as usize;
                let window = frames.get(frames.len().checked_sub(len)?..)?;
                Some(dtw(template, &features(window.to_vec())))
            })
            .min_by(f32::total_cmp)
    }

    /// For text from a speech recognizer: the command after the wake phrase,
    /// `Some("")` for the bare phrase, `None` when it was not addressed.
    pub fn strip<'a>(&self, text: &'a str) -> Option<&'a str> {
        let phrase = self.phrase.as_ref()?;
        let spoken: Vec<(usize, usize)> = word_spans(text);
        let joined = phrase.concat();
        // Recognizers split or merge names ("Miss Minutes", "Misminutes"),
        // so try one word fewer and one more than the phrase has.
        for take in phrase.len().saturating_sub(1).max(1)..=phrase.len() + 1 {
            let Some(&(_, end)) = spoken.get(take - 1) else {
                break;
            };
            let heard: String = spoken[..take]
                .iter()
                .map(|&(s, e)| fold(&text[s..e]))
                .collect();
            let allowed = (joined.chars().count() / 5).max(1);
            if edit_distance(&heard, &joined) <= allowed {
                let rest = text[end..]
                    .trim_start_matches(|c: char| c.is_whitespace() || ",.:;!-—".contains(c));
                return Some(rest);
            }
        }
        None
    }

    pub fn has_phrase(&self) -> bool {
        self.phrase.is_some()
    }
}

/// Screens a microphone stream for the phrase.
pub struct Listener {
    wake: Arc<WakeWord>,
    history: VecDeque<i16>,
    pending: usize,
    deaf: usize,
    /// Samples left to keep matching after the voice drops below the gate.
    hangover: usize,
}

impl Listener {
    /// Feed 16 kHz samples. On a match, returns the recent audio that holds
    /// the phrase, so the brain hears the user address it by name.
    pub fn push(&mut self, pcm: &[i16]) -> Option<Vec<i16>> {
        if self.deaf > 0 {
            self.deaf = self.deaf.saturating_sub(pcm.len());
            return None;
        }
        self.history.extend(pcm);
        if self.history.len() > HISTORY {
            self.history.drain(..self.history.len() - HISTORY);
        }
        self.pending += pcm.len();
        if self.pending < STEP {
            return None;
        }
        self.pending = 0;
        let audio = self.history.make_contiguous();
        // Only the last half second matters for "is anyone speaking"; skip DTW
        // on silence. The same window as `deskdive wake test`, so a short name
        // spoken in a quiet room is not averaged away by the silence around it.
        let tail = &audio[audio.len().saturating_sub(RATE as usize / 2)..];
        let level = rms(tail);
        tracing::trace!(level, gate = SPEECH_RMS, "wake level");
        // The whole name is in the window only as it ends, when the voice is
        // already fading below the gate: keep matching a moment longer.
        if level >= SPEECH_RMS {
            self.hangover = HANGOVER;
        } else if self.hangover == 0 {
            return None;
        } else {
            self.hangover = self.hangover.saturating_sub(STEP);
        }
        let distance = self.wake.distance(audio)?;
        tracing::trace!(distance, "wake word");
        if distance >= self.wake.threshold {
            return None;
        }
        tracing::debug!(distance, "wake word heard");
        self.deaf = REFRACTORY;
        Some(self.history.drain(..).collect())
    }

    /// Forget what was heard, e.g. while the assistant itself is speaking.
    pub fn reset(&mut self) {
        self.history.clear();
        self.pending = 0;
        self.hangover = 0;
    }
}

/// Whether `samples` are loud enough to be speech rather than room noise.
pub fn speaking(samples: &[i16]) -> bool {
    rms(samples) >= SPEECH_RMS
}

fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.;
    }
    let energy: f64 = samples.iter().map(|&s| f64::from(s).powi(2)).sum();
    (energy / samples.len() as f64).sqrt() as f32
}

/// Drop leading and trailing silence, keeping 50 ms of margin.
pub fn trim(samples: &[i16]) -> &[i16] {
    let loud: Vec<f32> = samples.chunks(HOP).map(rms).collect();
    let peak = loud.iter().copied().fold(0., f32::max);
    let gate = (peak * 0.1).max(SPEECH_RMS * 0.5);
    let (Some(first), Some(last)) = (
        loud.iter().position(|&r| r >= gate),
        loud.iter().rposition(|&r| r >= gate),
    ) else {
        return &samples[..0];
    };
    let start = first.saturating_sub(5) * HOP;
    let end = ((last + 6) * HOP).min(samples.len());
    &samples[start..end]
}

/// MFCC frames (cepstra 1..=12) of 16 kHz audio.
pub fn mfcc(samples: &[i16]) -> Vec<Frame> {
    if samples.len() < FRAME {
        return Vec::new();
    }
    let window: Vec<f32> = (0..FRAME)
        .map(|n| 0.54 - 0.46 * (2. * PI * n as f32 / (FRAME - 1) as f32).cos())
        .collect();
    let filters = mel_filters();
    let count = 1 + (samples.len() - FRAME) / HOP;
    let mut frames = Vec::with_capacity(count);
    let mut re = vec![0f32; FFT];
    let mut im = vec![0f32; FFT];
    for f in 0..count {
        let start = f * HOP;
        re.fill(0.);
        im.fill(0.);
        for n in 0..FRAME {
            let s = f32::from(samples[start + n]) / 32_768.;
            let previous = if start + n > 0 {
                f32::from(samples[start + n - 1]) / 32_768.
            } else {
                0.
            };
            re[n] = (s - 0.97 * previous) * window[n];
        }
        fft(&mut re, &mut im);
        let power: Vec<f32> = (0..=FFT / 2)
            .map(|k| (re[k] * re[k] + im[k] * im[k]) / FFT as f32)
            .collect();
        let energies: Vec<f32> = filters
            .iter()
            .map(|filter| {
                let e: f32 = filter.iter().map(|&(k, w)| power[k] * w).sum();
                e.max(1e-10).ln()
            })
            .collect();
        let mut frame = [0f32; CEPSTRA];
        for (c, value) in frame.iter_mut().enumerate() {
            let q = (c + 1) as f32;
            *value = energies
                .iter()
                .enumerate()
                .map(|(m, &e)| e * (PI * q * (m as f32 + 0.5) / MELS as f32).cos())
                .sum();
        }
        frames.push(frame);
    }
    frames
}

/// Cepstral mean normalisation over one segment.
pub fn normalize(mut frames: Vec<Frame>) -> Vec<Frame> {
    if frames.is_empty() {
        return frames;
    }
    let mut mean = [0f32; CEPSTRA];
    for frame in &frames {
        for (m, v) in mean.iter_mut().zip(frame) {
            *m += v;
        }
    }
    for m in &mut mean {
        *m /= frames.len() as f32;
    }
    for frame in &mut frames {
        for (v, m) in frame.iter_mut().zip(&mean) {
            *v -= m;
        }
    }
    frames
}

/// Normalised cepstra followed by their regression deltas over ±2 frames.
pub fn features(frames: Vec<Frame>) -> Vec<Feature> {
    let frames = normalize(frames);
    let n = frames.len();
    let at = |i: isize| frames[i.clamp(0, n as isize - 1) as usize];
    (0..n as isize)
        .map(|t| {
            let mut out = [0f32; CEPSTRA * 2];
            out[..CEPSTRA].copy_from_slice(&frames[t as usize]);
            for c in 0..CEPSTRA {
                let delta = (at(t + 1)[c] - at(t - 1)[c]) + 2. * (at(t + 2)[c] - at(t - 2)[c]);
                out[CEPSTRA + c] = delta / 10. * 2.;
            }
            out
        })
        .collect()
}

/// Triangular filters spaced evenly on the mel scale from 0 to 8 kHz, as
/// sparse `(bin, weight)` lists.
fn mel_filters() -> Vec<Vec<(usize, f32)>> {
    let mel = |hz: f32| 2595. * (1. + hz / 700.).log10();
    let hz = |mel: f32| 700. * (10f32.powf(mel / 2595.) - 1.);
    let top = mel(RATE as f32 / 2.);
    let bins: Vec<f32> = (0..MELS + 2)
        .map(|i| hz(top * i as f32 / (MELS + 1) as f32) * FFT as f32 / RATE as f32)
        .collect();
    (0..MELS)
        .map(|m| {
            let (lo, mid, hi) = (bins[m], bins[m + 1], bins[m + 2]);
            (lo.floor() as usize..=(hi.ceil() as usize).min(FFT / 2))
                .filter_map(|k| {
                    let k_f = k as f32;
                    let w = if k_f < mid {
                        (k_f - lo) / (mid - lo).max(1e-6)
                    } else {
                        (hi - k_f) / (hi - mid).max(1e-6)
                    };
                    (w > 0.).then_some((k, w))
                })
                .collect()
        })
        .collect()
}

/// In-place iterative radix-2 FFT; `re.len()` must be a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2. * PI / len as f32;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (angle * k as f32).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len <<= 1;
    }
}

fn cosine_distance(a: &Feature, b: &Feature) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0. || nb == 0. {
        return 1.;
    }
    1. - dot / (na * nb)
}

/// Dynamic time warping cost, divided by both lengths so templates of any
/// duration share one threshold.
pub fn dtw(a: &[Feature], b: &[Feature]) -> f32 {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return f32::INFINITY;
    }
    let mut previous = vec![f32::INFINITY; m + 1];
    let mut current = vec![f32::INFINITY; m + 1];
    previous[0] = 0.;
    for frame in a {
        current[0] = f32::INFINITY;
        for j in 1..=m {
            let d = cosine_distance(frame, &b[j - 1]);
            let stretch = previous[j].min(current[j - 1]) + d * (1. + SKEW);
            current[j] = stretch.min(previous[j - 1] + d);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[m] / (n + m) as f32
}

/// Lowercase, without accents or punctuation, for comparing names.
fn fold(word: &str) -> String {
    word.chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| match c {
            'á' | 'à' | 'ä' | 'â' => Some('a'),
            'é' | 'è' | 'ë' | 'ê' => Some('e'),
            'í' | 'ì' | 'ï' | 'î' => Some('i'),
            'ó' | 'ò' | 'ö' | 'ô' => Some('o'),
            'ú' | 'ù' | 'ü' | 'û' => Some('u'),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

fn words(text: &str) -> Vec<String> {
    word_spans(text)
        .into_iter()
        .map(|(s, e)| fold(&text[s..e]))
        .collect()
}

/// Byte spans of the words in `text`.
fn word_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        match (c.is_alphanumeric() || c == '\'', start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                spans.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        spans.push((s, text.len()));
    }
    spans
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(ca != cb));
            diagonal = above;
        }
    }
    row[b.len()]
}

fn recordings_in(dir: &Path) -> Result<Vec<PathBuf>, WakeError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(WakeError::Io(dir.into(), e)),
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")))
        .collect();
    paths.sort();
    Ok(paths)
}

/// The next free `wake-N.wav` in `dir`.
pub fn next_recording(dir: &Path) -> Result<PathBuf, WakeError> {
    fs::create_dir_all(dir).map_err(|e| WakeError::Io(dir.into(), e))?;
    let taken = recordings_in(dir)?;
    (1..)
        .map(|n| dir.join(format!("wake-{n}.wav")))
        .find(|p| !taken.contains(p))
        .ok_or_else(|| WakeError::Config("no free file name".into()))
}

/// Write 16 kHz mono 16-bit PCM.
pub fn write_wav(path: &Path, samples: &[i16]) -> Result<(), WakeError> {
    let data = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, bytes).map_err(|e| WakeError::Io(path.into(), e))
}

/// Read 16-bit PCM WAV at 16 kHz; stereo is mixed down.
pub fn read_wav(path: &Path) -> Result<Vec<i16>, WakeError> {
    let bad = |why: &str| WakeError::Wav(path.into(), why.into());
    let bytes = fs::read(path).map_err(|e| WakeError::Io(path.into(), e))?;
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(bad("not a WAV file"));
    }
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let u32_at =
        |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let (mut at, mut format) = (12, None);
    while at + 8 <= bytes.len() {
        let size = u32_at(at + 4) as usize;
        let body = at + 8;
        let end = body.saturating_add(size).min(bytes.len());
        match &bytes[at..at + 4] {
            b"fmt " if size >= 16 => {
                format = Some((
                    u16_at(body),
                    u16_at(body + 2),
                    u32_at(body + 4),
                    u16_at(body + 14),
                ));
            }
            b"data" => {
                let Some((kind, channels, rate, bits)) = format else {
                    return Err(bad("data before format"));
                };
                if kind != 1 || bits != 16 {
                    return Err(bad("needs 16-bit PCM"));
                }
                if rate != RATE {
                    return Err(bad("needs 16 kHz audio"));
                }
                let channels = usize::from(channels.max(1));
                let samples: Vec<i16> = bytes[body..end]
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]))
                    .collect();
                return Ok(samples
                    .chunks_exact(channels)
                    .map(|c| {
                        (c.iter().map(|&s| i32::from(s)).sum::<i32>() / channels as i32) as i16
                    })
                    .collect());
            }
            _ => {}
        }
        at = end + (size & 1);
    }
    Err(bad("no audio data"))
}

/// Cuts one utterance out of a live microphone stream, for recording templates.
pub struct Recorder {
    floor: Option<f32>,
    calibration: Vec<i16>,
    take: Vec<i16>,
    voiced: bool,
    quiet: usize,
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

impl Recorder {
    pub fn new() -> Self {
        Self {
            floor: None,
            calibration: Vec::new(),
            take: Vec::new(),
            voiced: false,
            quiet: 0,
        }
    }

    /// Whether the room noise has been measured and speech can start.
    pub fn ready(&self) -> bool {
        self.floor.is_some()
    }

    /// Feed samples; returns the utterance once 400 ms of quiet follow it.
    pub fn push(&mut self, pcm: &[i16]) -> Option<Vec<i16>> {
        let Some(floor) = self.floor else {
            // Half a second of room tone sets the speech threshold.
            self.calibration.extend_from_slice(pcm);
            if self.calibration.len() >= RATE as usize / 2 {
                self.floor = Some(rms(&self.calibration));
            }
            return None;
        };
        let gate = (floor * 3.).max(SPEECH_RMS);
        for chunk in pcm.chunks(HOP) {
            let loud = rms(chunk) >= gate;
            if !self.voiced {
                // Keep 200 ms of pre-roll before the first loud frame.
                self.take.extend_from_slice(chunk);
                let keep = RATE as usize / 5;
                if self.take.len() > keep {
                    self.take.drain(..self.take.len() - keep);
                }
                self.voiced = loud;
                continue;
            }
            self.take.extend_from_slice(chunk);
            self.quiet = if loud { 0 } else { self.quiet + chunk.len() };
            let too_long = self.take.len() > RATE as usize * 4;
            if self.quiet >= RATE as usize * 2 / 5 || too_long {
                let take = std::mem::take(&mut self.take);
                self.voiced = false;
                self.quiet = 0;
                if take.len() > RATE as usize * 3 / 5 && !too_long {
                    return Some(take);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic "word": a tone that glides between two pitches, with a
    /// vowel-like second harmonic, surrounded by silence.
    fn word(from: f32, to: f32, seconds: f32, speed: f32) -> Vec<i16> {
        let n = (RATE as f32 * seconds / speed) as usize;
        let mut phase = 0f32;
        let silence = vec![0i16; RATE as usize / 5];
        let voiced: Vec<i16> = (0..n)
            .map(|i| {
                let t = i as f32 / n as f32;
                let hz = from + (to - from) * t;
                phase += 2. * PI * hz / RATE as f32;
                let envelope = (PI * t).sin();
                let s = phase.sin() + 0.5 * (2. * phase).sin() + 0.3 * (3.3 * phase).sin();
                (s * envelope * 8_000.) as i16
            })
            .collect();
        [silence.clone(), voiced, silence].concat()
    }

    #[test]
    fn fft_finds_a_pure_tone() {
        let mut re: Vec<f32> = (0..FFT)
            .map(|n| (2. * PI * 32. * n as f32 / FFT as f32).sin())
            .collect();
        let mut im = vec![0.; FFT];
        fft(&mut re, &mut im);
        let peak = (0..FFT / 2)
            .max_by(|&a, &b| (re[a].hypot(im[a])).total_cmp(&re[b].hypot(im[b])))
            .unwrap();
        assert_eq!(peak, 32);
    }

    #[test]
    fn dtw_tolerates_tempo_but_not_a_different_word() {
        let template = features(mfcc(trim(&word(300., 900., 0.7, 1.))));
        let faster = features(mfcc(trim(&word(300., 900., 0.7, 1.3))));
        let other = features(mfcc(trim(&word(900., 250., 0.7, 1.))));
        let same = dtw(&template, &faster);
        let different = dtw(&template, &other);
        assert!(
            same < different * 0.6,
            "same {same} vs different {different}"
        );
    }

    #[test]
    fn the_listener_wakes_on_the_phrase_and_not_on_silence_or_other_sounds() {
        let phrase = word(300., 900., 0.7, 1.);
        let wake = Arc::new(WakeWord::from_recordings(
            &[phrase.clone(), word(310., 880., 0.7, 1.1)],
            0.15,
        ));
        let mut listener = wake.listener();
        let feed = |listener: &mut Listener, audio: &[i16]| {
            audio.chunks(320).find_map(|chunk| listener.push(chunk))
        };
        assert!(feed(&mut listener, &vec![0; RATE as usize * 2]).is_none());
        assert!(feed(&mut listener, &word(900., 250., 0.7, 1.)).is_none());
        let heard = feed(&mut listener, &word(300., 900., 0.7, 0.9)).expect("wake");
        assert!(heard.len() > RATE as usize / 2);
        // Deaf right after a match.
        assert!(feed(&mut listener, &phrase).is_none());
    }

    #[test]
    fn text_needs_the_name_first_and_forgives_spelling() {
        let wake = WakeWord::new(Some(words("Miss Minutes")), &[], 0.3);
        assert_eq!(
            wake.strip("Miss Minutes, abre Spotify"),
            Some("abre Spotify")
        );
        assert_eq!(
            wake.strip("miss minute abre el explorador"),
            Some("abre el explorador")
        );
        assert_eq!(
            wake.strip("Misminutes: ¿qué hora es?"),
            Some("¿qué hora es?")
        );
        assert_eq!(wake.strip("Mis Minutos abre Chrome"), Some("abre Chrome"));
        assert_eq!(wake.strip("Miss Minutes"), Some(""));
        assert_eq!(wake.strip("abre Spotify"), None);
        assert_eq!(wake.strip("mis notas"), None);
    }

    #[test]
    fn wav_round_trips_and_recorder_cuts_utterances() {
        let dir = std::env::temp_dir().join(format!("deskdive-wake-{}", std::process::id()));
        let path = next_recording(&dir).unwrap();
        assert!(path.ends_with("wake-1.wav"));
        let audio = word(300., 900., 0.7, 1.);
        write_wav(&path, &audio).unwrap();
        assert_eq!(read_wav(&path).unwrap(), audio);
        assert!(next_recording(&dir).unwrap().ends_with("wake-2.wav"));
        let wake = WakeWord::load(&WakeConfig {
            samples: Some(dir.clone()),
            ..WakeConfig::default()
        })
        .unwrap();
        assert!(wake.hears_audio() && !wake.has_phrase());
        fs::remove_dir_all(&dir).unwrap();

        let mut recorder = Recorder::new();
        let mut stream = vec![30i16; RATE as usize];
        stream.extend(word(300., 900., 0.8, 1.));
        stream.extend(vec![30i16; RATE as usize]);
        let takes: Vec<Vec<i16>> = stream
            .chunks(320)
            .filter_map(|c| recorder.push(c))
            .collect();
        assert_eq!(takes.len(), 1);
        let speech = trim(&takes[0]).len();
        assert!(speech > RATE as usize / 2, "{speech}");
    }

    #[test]
    fn config_needs_something_to_listen_for() {
        assert!(WakeWord::load(&WakeConfig::default()).is_err());
        let missing = WakeConfig {
            samples: Some("/nonexistent/deskdive/wake".into()),
            ..WakeConfig::default()
        };
        assert!(matches!(WakeWord::load(&missing), Err(WakeError::Empty(_))));
    }
}

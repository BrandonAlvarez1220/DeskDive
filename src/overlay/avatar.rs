//! A desktop companion drawn in its own click-through window, excluded from
//! capture like the rest of the HUD. Sprites come from a local folder; motion
//! and effects are procedural, so a single still image already comes alive.
use std::{f32::consts::PI, path::Path, sync::Arc, time::Duration};

use image::{RgbaImage, imageops::FilterType};
use tiny_skia::{
    FillRule, FilterQuality, IntSize, LineCap, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke,
    Transform,
};
use tokio::time::Instant;

use super::{HudPhase, OverlayError, PillState};

mod body;
mod face;
use crate::desktop::Rect;
use body::{ArmStyle, Body, DIAL};
use face::{Face, Pose, RigConfig};

/// Logical pixels; physical size multiplies by the display scale.
pub const DEFAULT_HEIGHT: u32 = 160;
const MAX_SPRITE_EDGE: u32 = 512;
const ENTRANCE: f32 = 0.55;
const CELEBRATION: Duration = Duration::from_millis(1_800);

const CREAM: [u8; 4] = [255, 244, 224, 255];
const INK: [u8; 4] = [74, 32, 12, 255];
const GOLD: [u8; 4] = [255, 213, 74, 255];
const ORANGE: [u8; 4] = [255, 138, 31, 255];
const AMBER: [u8; 4] = [255, 176, 32, 255];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mood {
    Idle,
    Listening,
    Thinking,
    Acting,
    Reviewing,
    Paused,
    Celebrating,
}

impl Mood {
    pub const ALL: [Mood; 7] = [
        Mood::Idle,
        Mood::Listening,
        Mood::Thinking,
        Mood::Acting,
        Mood::Reviewing,
        Mood::Paused,
        Mood::Celebrating,
    ];

    /// Sprite file stem inside the avatar folder.
    pub fn file(self) -> &'static str {
        match self {
            Mood::Idle => "idle",
            Mood::Listening => "listening",
            Mood::Thinking => "thinking",
            Mood::Acting => "acting",
            Mood::Reviewing => "reviewing",
            Mood::Paused => "paused",
            Mood::Celebrating => "celebrating",
        }
    }

    /// What the HUD is doing, as the companion should feel it.
    pub fn from_hud(state: Option<&PillState>, phase: Option<HudPhase>) -> Self {
        match state {
            None | Some(PillState::Ready) => Mood::Idle,
            Some(PillState::Listening | PillState::Editing) => Mood::Listening,
            Some(PillState::Reviewing(_)) => Mood::Reviewing,
            Some(PillState::Paused | PillState::Terminated) => Mood::Paused,
            Some(PillState::Running) => match phase {
                None | Some(HudPhase::Thinking | HudPhase::Locating | HudPhase::Checking) => {
                    Mood::Thinking
                }
                Some(_) => Mood::Acting,
            },
        }
    }

    fn busy(self) -> bool {
        matches!(self, Mood::Thinking | Mood::Acting | Mood::Reviewing)
    }
}

/// Premultiplied sprites; `idle` is required and stands in for any other mood.
pub struct AvatarSprites {
    sprites: Vec<(Mood, Pixmap)>,
    /// Eyes and mouth rigged on the idle sprite, when `rig.toml` names them.
    face: Option<Face>,
    /// Arm and clock hands rigged on the idle sprite.
    body: Option<Body>,
}

impl AvatarSprites {
    pub fn load(dir: &Path) -> Result<Self, OverlayError> {
        let mut sprites = Vec::new();
        let mut idle_width = 0;
        for mood in Mood::ALL {
            let path = dir.join(format!("{}.png", mood.file()));
            if !path.is_file() {
                continue;
            }
            let image = image::open(&path)
                .map_err(|e| OverlayError::Unavailable(format!("{}: {e}", path.display())))?;
            if mood == Mood::Idle {
                idle_width = image.width();
            }
            sprites.push((mood, premultiply(image.into_rgba8())?));
        }
        let mut loaded = Self::new(sprites).ok_or_else(|| {
            OverlayError::Unavailable(format!("{} has no idle.png", dir.display()))
        })?;
        let rig = dir.join("rig.toml");
        if rig.is_file() {
            let source = std::fs::read_to_string(&rig)
                .map_err(|e| OverlayError::Unavailable(format!("{}: {e}", rig.display())))?;
            loaded.rig(&source, idle_width)?;
        }
        Ok(loaded)
    }

    /// Rig the idle sprite from `rig.toml` text, in the original image's pixels.
    pub fn rig(&mut self, source: &str, original_width: u32) -> Result<(), OverlayError> {
        let config: RigConfig = toml::from_str(source)
            .map_err(|e| OverlayError::Unavailable(format!("rig.toml: {}", e.message())))?;
        let idle = self.get(Mood::Idle);
        let ratio = idle.width() as f32 / original_width.max(1) as f32;
        let face = Face::detect(idle, &config, ratio);
        if face.is_none() && (!config.eyes.is_empty() || config.mouth.is_some()) {
            return Err(OverlayError::Unavailable(
                "rig.toml boxes do not contain eyes or a mouth".into(),
            ));
        }
        let body = Body::detect(idle, &config.arm, config.clock.as_ref(), ratio)
            .map_err(OverlayError::Unavailable)?;
        (self.face, self.body) = (face, body);
        Ok(())
    }

    /// Rigged eyes and whether a mouth is rigged.
    pub fn face_parts(&self) -> (usize, bool) {
        self.face
            .as_ref()
            .map_or((0, false), |f| (f.eyes(), f.has_mouth()))
    }

    pub fn from_images(images: impl IntoIterator<Item = (Mood, RgbaImage)>) -> Option<Self> {
        let sprites = images
            .into_iter()
            .map(|(mood, image)| premultiply(image).ok().map(|p| (mood, p)))
            .collect::<Option<Vec<_>>>()?;
        Self::new(sprites)
    }

    fn new(sprites: Vec<(Mood, Pixmap)>) -> Option<Self> {
        sprites
            .iter()
            .any(|(m, _)| *m == Mood::Idle)
            .then_some(Self {
                sprites,
                face: None,
                body: None,
            })
    }

    fn get(&self, mood: Mood) -> &Pixmap {
        let find = |m| self.sprites.iter().find(|(s, _)| *s == m).map(|(_, p)| p);
        find(mood).or_else(|| find(Mood::Idle)).unwrap()
    }

    fn aspect(&self) -> f32 {
        let idle = self.get(Mood::Idle);
        idle.width() as f32 / idle.height() as f32
    }
}

fn premultiply(image: RgbaImage) -> Result<Pixmap, OverlayError> {
    let image = if image.width().max(image.height()) > MAX_SPRITE_EDGE {
        let ratio = MAX_SPRITE_EDGE as f32 / image.width().max(image.height()) as f32;
        image::imageops::resize(
            &image,
            ((image.width() as f32 * ratio).round() as u32).max(1),
            ((image.height() as f32 * ratio).round() as u32).max(1),
            FilterType::Lanczos3,
        )
    } else {
        image
    };
    let size = IntSize::from_wh(image.width(), image.height())
        .ok_or_else(|| OverlayError::Unavailable("Empty avatar sprite".into()))?;
    let mut data = image.into_raw();
    for px in data.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    Pixmap::from_vec(data, size)
        .ok_or_else(|| OverlayError::Unavailable("Invalid avatar sprite".into()))
}

#[derive(Clone)]
pub struct AvatarConfig {
    pub sprites: Arc<AvatarSprites>,
    /// Logical sprite height.
    pub height: u32,
}

pub struct Avatar {
    config: AvatarConfig,
    mood: Mood,
    mood_since: Instant,
    born: Instant,
    celebrate_until: Option<Instant>,
    life: Life,
}

/// Small involuntary motions: blinks, glances and speech.
struct Life {
    rng: u64,
    last: Instant,
    blink_at: Instant,
    double_blink: bool,
    gaze: (f32, f32),
    glance: (f32, f32),
    next_glance: Instant,
    focus: Option<(f32, f32)>,
    mouth: f32,
    voice_at: Option<Instant>,
    /// Arm turn in degrees before the per-mood gesture is added.
    arm: f32,
    /// The drawn arm's own direction, to aim the finger from.
    arm_rest: Option<f32>,
    /// How far the clock hands run ahead of the real time, in seconds.
    clock: f32,
}

const BLINK_MS: f32 = 170.;
const SECOND_BLINK: Duration = Duration::from_millis(230);
const VOICE_FLOOR: f32 = 0.012;
const VOICE_HOLD: Duration = Duration::from_millis(350);

impl Life {
    fn new(now: Instant) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9e37_79b9, |d| d.as_nanos() as u64);
        Self {
            rng: seed | 1,
            last: now,
            blink_at: now + Duration::from_millis(1_200),
            double_blink: false,
            gaze: (0., 0.),
            glance: (0., 0.),
            next_glance: now,
            focus: None,
            mouth: 0.,
            voice_at: None,
            arm: 0.,
            arm_rest: None,
            clock: 0.,
        }
    }

    /// xorshift64: plenty for twitches, no dependency.
    fn random(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x >> 40) as f32 / (1u64 << 24) as f32
    }

    fn after(&mut self, now: Instant, from: f32, to: f32) -> Instant {
        now + Duration::from_secs_f32(from + (to - from) * self.random())
    }

    fn advance(&mut self, mood: Mood, changed: bool, now: Instant) {
        let dt = now
            .saturating_duration_since(self.last)
            .as_secs_f32()
            .min(0.2);
        self.last = now;

        // People blink every 2-6 s, sometimes twice, and often on a change of thought.
        if changed && self.random() < 0.5 {
            self.blink_at = now + Duration::from_millis(60);
            self.double_blink = false;
        } else if now >= self.blink_at + Duration::from_millis(600) {
            self.blink_at = self.after(now, 1.8, 5.8);
            self.double_blink = self.random() < 0.2;
        }

        // Eyes jump between fixations (saccades) instead of drifting.
        if now >= self.next_glance {
            self.glance = if self.random() < 0.35 {
                (-0.15, -0.1)
            } else {
                (self.random() * 1.6 - 0.8, self.random() * 1.1 - 0.6)
            };
            self.next_glance = self.after(now, 0.8, 3.2);
        }
        let (gx, gy) = self.glance;
        let goal = match (mood, self.focus) {
            (Mood::Acting | Mood::Reviewing, Some(dir)) => dir,
            (Mood::Acting | Mood::Reviewing, None) => (-0.6, -0.5),
            (Mood::Thinking, _) => (-0.45 + gx * 0.25, -0.85 + gy * 0.15),
            (Mood::Listening, _) => (-0.3 + gx * 0.1, -0.15),
            (Mood::Celebrating, _) => (0., -0.2),
            (Mood::Paused, _) => (0.1, 0.7),
            (Mood::Idle, _) => (gx, gy),
        };
        let k = (dt * 16.).min(1.);
        self.gaze.0 += (goal.0 - self.gaze.0) * k;
        self.gaze.1 += (goal.1 - self.gaze.1) * k;

        // The arm settles into each mood's stance; acting, it points at the work.
        let aim = self
            .focus
            .filter(|(x, y)| x.hypot(*y) > 0.2)
            .zip(self.arm_rest)
            .map(|(dir, rest)| turn(dir.1.atan2(dir.0).to_degrees() - rest).clamp(-70., 40.));
        let stance = match (mood, aim) {
            (Mood::Acting, Some(aim)) => aim,
            (Mood::Listening, _) => 14.,
            (Mood::Thinking, _) => 6.,
            (Mood::Celebrating, _) => 8.,
            (Mood::Paused, _) => -12.,
            _ => 0.,
        };
        self.arm += (stance - self.arm) * (dt * 7.).min(1.);

        // Time flies while she thinks and works, stops while paused, and the
        // hands unwind back to the real time once she rests.
        match mood {
            Mood::Thinking => self.clock += dt * 900.,
            Mood::Acting => self.clock += dt * 300.,
            Mood::Celebrating => self.clock += dt * 3_600.,
            Mood::Paused => self.clock -= dt,
            Mood::Idle => {
                self.clock = (self.clock + DIAL / 2.).rem_euclid(DIAL) - DIAL / 2.;
                self.clock -= self.clock * (dt * 1.5).min(1.);
            }
            Mood::Listening | Mood::Reviewing => {}
        }
    }

    /// `level` is the RMS of the voice reaching the speakers, from 0 to 1.
    fn hear(&mut self, level: f32, now: Instant) {
        let open = ((level - VOICE_FLOOR) / 0.1).clamp(0., 1.).powf(0.7);
        if level > VOICE_FLOOR {
            self.voice_at = Some(now);
        }
        // Open fast, close a little slower, like a jaw.
        let rate = if open > self.mouth { 0.7 } else { 0.45 };
        self.mouth += (open - self.mouth) * rate;
    }

    fn pose(&self, mood: Mood, now: Instant) -> Pose {
        let blink = |start: Instant| {
            if now < start {
                return 0.;
            }
            let ms = now.saturating_duration_since(start).as_secs_f32() * 1_000.;
            match ms {
                t if t < 60. => t / 60.,
                t if t < 100. => 1.,
                t if t < BLINK_MS => (BLINK_MS - t) / (BLINK_MS - 100.),
                _ => 0.,
            }
        };
        let mut lids = blink(self.blink_at);
        if self.double_blink {
            lids = lids.max(blink(self.blink_at + SECOND_BLINK));
        }
        let rest = match mood {
            Mood::Paused => 0.45,
            Mood::Thinking => 0.12,
            _ => 0.,
        };
        let talking = self
            .voice_at
            .is_some_and(|at| now.saturating_duration_since(at) < VOICE_HOLD);
        Pose {
            gaze: self.gaze,
            lids: lids.max(rest),
            mouth: talking.then_some(self.mouth),
        }
    }
}

/// An angle in degrees folded into -180..180.
fn turn(degrees: f32) -> f32 {
    (degrees + 180.).rem_euclid(360.) - 180.
}

/// Where the sprite's feet rest, in canvas pixels, and how tall it stands.
struct Stage {
    width: f32,
    height: f32,
    feet: (f32, f32),
    tall: f32,
}

impl Avatar {
    pub fn new(config: AvatarConfig, now: Instant) -> Self {
        let arm_rest = |config: &AvatarConfig| {
            let body = config.sprites.body.as_ref()?;
            let pointer = body.arms.iter().find(|arm| arm.style == ArmStyle::Pointer);
            pointer.map(|arm| arm.rest)
        };
        Self {
            life: Life {
                arm_rest: arm_rest(&config),
                ..Life::new(now)
            },
            config,
            mood: Mood::Idle,
            mood_since: now,
            born: now,
            celebrate_until: None,
        }
    }

    /// Direction toward what the agent is working on, from -1 to 1 per axis.
    pub fn focus(&mut self, direction: Option<(f32, f32)>) {
        self.life.focus = direction;
    }

    /// Loudness of the assistant's voice as it plays, for lip sync.
    pub fn hear(&mut self, level: f32, now: Instant) {
        self.life.hear(level, now);
    }

    pub fn mood(&self) -> Mood {
        self.mood
    }

    /// Finishing busy work earns a short celebration; any new activity cuts it short.
    pub fn observe(&mut self, target: Mood, now: Instant) {
        if self.celebrate_until.is_some_and(|until| now >= until) {
            self.celebrate_until = None;
        }
        let next = if target == Mood::Idle && self.mood.busy() {
            self.celebrate_until = Some(now + CELEBRATION);
            Mood::Celebrating
        } else if target == Mood::Idle && self.celebrate_until.is_some() {
            Mood::Celebrating
        } else {
            if target != Mood::Idle {
                self.celebrate_until = None;
            }
            target
        };
        let changed = next != self.mood;
        if changed {
            self.mood = next;
            self.mood_since = now;
        }
        self.life.advance(self.mood, changed, now);
    }

    fn stage(&self, scale: f32) -> Stage {
        let tall = self.config.height as f32 * scale;
        let base = (tall * self.config.sprites.aspect() * 1.25).max(tall * 1.35);
        // Extra room on the left, where the arm reaches to point at the screen.
        let width = base + tall * 0.2;
        let height = tall * 1.5;
        Stage {
            width: width.ceil(),
            height: height.ceil(),
            feet: (width - base * 0.58, height - tall * 0.08),
            tall,
        }
    }

    /// Physical window size at this display scale.
    pub fn size(&self, scale: f32) -> (u32, u32) {
        let stage = self.stage(scale);
        (stage.width as u32, stage.height as u32)
    }

    pub fn frame(&self, now: Instant, scale: f32) -> Pixmap {
        let stage = self.stage(scale);
        let mut canvas = Pixmap::new(stage.width as u32, stage.height as u32).unwrap();
        let g = now.saturating_duration_since(self.born).as_secs_f32();
        let t = now.saturating_duration_since(self.mood_since).as_secs_f32();
        let wave = |hz: f32| (2. * PI * g * hz).sin();
        let h = stage.tall;

        // Pose: lift (up is positive), rotation in degrees, squash/stretch.
        let (mut lift, mut rot, mut sx, mut sy, mut opacity) = (0f32, 0f32, 1f32, 1f32, 1f32);
        match self.mood {
            Mood::Idle => {
                let b = wave(1. / 2.8);
                sy = 1. + 0.018 * b;
                sx = 1. - 0.012 * b;
                rot = 1.2 * wave(1. / 6.);
            }
            Mood::Listening => {
                rot = 7. * ease_out((t / 0.3).min(1.)) + 1.5 * wave(1.3);
                lift = 3. * scale * wave(1.3).abs();
            }
            Mood::Thinking => {
                rot = 5. * wave(0.8);
                lift = 2. * scale * wave(1.6);
            }
            Mood::Acting => {
                let p = (g * 2.4).fract();
                let hop = (PI * p).sin();
                let land = (1. - hop).powi(6);
                lift = 0.12 * h * hop;
                sy = 1. - 0.07 * land;
                sx = 1. + 0.06 * land;
                rot = 3. * wave(1.2);
            }
            Mood::Reviewing => {
                let pulse = wave(1.8);
                sx = 1. + 0.02 * pulse;
                sy = sx;
                rot = -4.;
            }
            Mood::Paused => {
                sy = 1. + 0.01 * wave(0.25);
                opacity = 0.6;
            }
            Mood::Celebrating => {
                let p = (t * 1.7).fract();
                let jump = (PI * p).sin();
                lift = 0.22 * h * jump;
                rot = 9. * (2. * PI * t * 1.7).sin();
                let land = (1. - jump).powi(8);
                sy = 1. - 0.08 * land;
                sx = 1. + 0.07 * land;
            }
        }
        // Pop in on launch, and bump slightly on every change of mood.
        let entrance = back_out((g / ENTRANCE).min(1.));
        let bump = if t < 0.18 {
            1. + 0.05 * (PI * t / 0.18).sin()
        } else {
            1.
        };
        let grow = entrance * bump;

        shadow(&mut canvas, &stage, lift / h);

        let sprites = &self.config.sprites;
        let sprite = sprites.get(self.mood);
        // The rig is drawn on the idle art; other moods keep their own pictures.
        let idle = std::ptr::eq(sprite, sprites.get(Mood::Idle));
        let body = sprites.body.as_ref().filter(|_| idle);
        let mut base = body.map(|body| body.stripped.clone());
        if let (Some(base), Some(clock)) = (&mut base, body.and_then(|b| b.clock.as_ref())) {
            clock.draw(base, body::local_seconds() + self.life.clock);
        }
        let plain = base.as_ref().unwrap_or(sprite);
        let rigged = sprites
            .face
            .as_ref()
            .filter(|_| idle)
            .map(|face| face.draw(plain, self.life.pose(self.mood, now)));
        let sprite = rigged.as_ref().unwrap_or(plain);
        let fit = h / sprite.height() as f32;
        let transform = Transform::from_translate(stage.feet.0, stage.feet.1 - lift)
            .pre_rotate(rot)
            .pre_scale(fit * sx * grow, fit * sy * grow)
            .pre_translate(-(sprite.width() as f32) / 2., -(sprite.height() as f32));
        let opacity = opacity * entrance.clamp(0., 1.);
        let ramp = (t / 0.35).min(1.);
        for arm in body.map_or(&[][..], |b| &b.arms[..]) {
            let angle = match arm.style {
                ArmStyle::Pointer => {
                    let gesture = match self.mood {
                        Mood::Idle => 4. * wave(1. / 3.4),
                        Mood::Listening => 3. * wave(1.3),
                        Mood::Thinking => 5. * wave(1.6).abs(),
                        Mood::Acting if self.life.focus.is_some() => 3. * wave(3.),
                        Mood::Acting => 9. * wave(2.4),
                        Mood::Reviewing => 11. * wave(2.2),
                        Mood::Celebrating => 24. * (2. * PI * t * 2.2).sin(),
                        Mood::Paused => 1.5 * wave(0.25),
                    };
                    self.life.arm + gesture * ramp
                }
                // Negative turns lift the hand off the hip; positive would
                // push it into the body, so the hip arm never goes there.
                ArmStyle::Hip => {
                    let lift = match self.mood {
                        Mood::Idle => 1.2 * (1. + wave(1. / 3.4)),
                        Mood::Listening => 6. + 1.5 * wave(1.3),
                        Mood::Thinking => 2. * wave(1.6).abs(),
                        Mood::Acting => 4. * wave(2.4).abs(),
                        // Tapping on the hip while waiting for a Confirm.
                        Mood::Reviewing => 7. * wave(2.5).max(0.).powi(2),
                        Mood::Celebrating => 20. * (2. * PI * t * 2.2).sin().abs(),
                        Mood::Paused => 0.,
                    };
                    -lift * ramp
                }
            };
            arm.draw(&mut canvas, transform, angle, opacity);
        }
        canvas.draw_pixmap(
            0,
            0,
            sprite.as_ref(),
            &PixmapPaint {
                opacity,
                quality: FilterQuality::Bicubic,
                ..Default::default()
            },
            transform,
            None,
        );

        let head = (stage.feet.0, stage.feet.1 - lift - h * grow);
        if g >= ENTRANCE * 0.6 {
            match self.mood {
                Mood::Listening => sound_waves(&mut canvas, head, h, g, scale),
                Mood::Thinking => thought_dots(&mut canvas, head, h, g, scale),
                Mood::Reviewing => attention(&mut canvas, head, h, g, scale),
                Mood::Paused => pause_bars(&mut canvas, head, h, scale),
                Mood::Celebrating => sparkles(&mut canvas, head, h, t, scale),
                Mood::Idle | Mood::Acting => {}
            }
        }
        canvas
    }
}

/// Bottom-right of the work area, clear of the taskbar.
pub fn place(dock: Rect, size: (u32, u32), scale: f32) -> Rect {
    let margin = (16. * scale) as i32;
    Rect {
        x: dock.x + dock.width as i32 - size.0 as i32 - margin,
        y: dock.y + dock.height as i32 - size.1 as i32,
        width: size.0,
        height: size.1,
    }
}

fn ease_out(x: f32) -> f32 {
    1. - (1. - x).powi(3)
}

fn back_out(x: f32) -> f32 {
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.;
    1. + C3 * (x - 1.).powi(3) + C1 * (x - 1.).powi(2)
}

fn paint(rgba: [u8; 4], alpha: f32) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(
        rgba[0],
        rgba[1],
        rgba[2],
        (f32::from(rgba[3]) * alpha.clamp(0., 1.)) as u8,
    );
    paint.anti_alias = true;
    paint
}

fn fill(canvas: &mut Pixmap, path: &tiny_skia::Path, rgba: [u8; 4], alpha: f32) {
    canvas.fill_path(
        path,
        &paint(rgba, alpha),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

fn outline(canvas: &mut Pixmap, path: &tiny_skia::Path, rgba: [u8; 4], alpha: f32, width: f32) {
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    canvas.stroke_path(
        path,
        &paint(rgba, alpha),
        &stroke,
        Transform::identity(),
        None,
    );
}

/// Filled shape with the dark cartoon outline the sprite uses.
fn inked(canvas: &mut Pixmap, path: &tiny_skia::Path, rgba: [u8; 4], alpha: f32, scale: f32) {
    outline(canvas, path, INK, alpha, 3. * scale);
    fill(canvas, path, rgba, alpha);
}

fn shadow(canvas: &mut Pixmap, stage: &Stage, height: f32) {
    let shrink = 1. - 0.5 * height.clamp(0., 1.);
    let w = stage.tall * 0.5 * shrink;
    let h = stage.tall * 0.07 * shrink;
    if let Some(oval) =
        tiny_skia::Rect::from_xywh(stage.feet.0 - w / 2., stage.feet.1 - h / 2., w, h)
            .and_then(PathBuilder::from_oval)
    {
        fill(canvas, &oval, [0, 0, 0, 255], 0.22 * shrink);
    }
}

fn circle(cx: f32, cy: f32, r: f32) -> Option<tiny_skia::Path> {
    PathBuilder::from_circle(cx, cy, r.max(0.5))
}

fn sound_waves(canvas: &mut Pixmap, head: (f32, f32), h: f32, g: f32, scale: f32) {
    let center = (head.0 + h * 0.5, head.1 + h * 0.3);
    for i in 0..3 {
        let p = (g * 0.9 + i as f32 / 3.).fract();
        let r = h * (0.08 + 0.16 * p);
        let alpha = (1. - p) * 0.95;
        let mut pb = PathBuilder::new();
        let steps = 12;
        for s in 0..=steps {
            let a = -0.7 + 1.4 * s as f32 / steps as f32;
            let point = (center.0 + r * a.cos(), center.1 + r * a.sin());
            if s == 0 {
                pb.move_to(point.0, point.1);
            } else {
                pb.line_to(point.0, point.1);
            }
        }
        if let Some(arc) = pb.finish() {
            outline(canvas, &arc, INK, alpha, 5. * scale);
            outline(canvas, &arc, CREAM, alpha, 2.6 * scale);
        }
    }
}

fn thought_dots(canvas: &mut Pixmap, head: (f32, f32), h: f32, g: f32, scale: f32) {
    let spots = [(0.3, 0.06, 0.028), (0.4, -0.04, 0.04), (0.53, -0.16, 0.058)];
    let lit = (g * 2.2) as usize % 4;
    for (i, (dx, dy, r)) in spots.into_iter().enumerate() {
        let alpha = if i < lit { 1. } else { 0.25 };
        if let Some(dot) = circle(head.0 + h * dx, head.1 + h * dy, h * r) {
            inked(canvas, &dot, CREAM, alpha, scale);
        }
    }
}

fn attention(canvas: &mut Pixmap, head: (f32, f32), h: f32, g: f32, scale: f32) {
    let r = h * (0.1 + 0.008 * (2. * PI * g * 1.8).sin());
    let (cx, cy) = (head.0 + h * 0.42, head.1 - h * 0.04);
    if let Some(bubble) = circle(cx, cy, r) {
        inked(canvas, &bubble, AMBER, 1., scale);
    }
    let w = r * 0.26;
    if let Some(bar) = tiny_skia::Rect::from_xywh(cx - w / 2., cy - r * 0.62, w, r * 0.78)
        .map(PathBuilder::from_rect)
    {
        fill(canvas, &bar, INK, 1.);
    }
    if let Some(dot) = circle(cx, cy + r * 0.48, w * 0.6) {
        fill(canvas, &dot, INK, 1.);
    }
}

fn pause_bars(canvas: &mut Pixmap, head: (f32, f32), h: f32, scale: f32) {
    let (w, tall) = (h * 0.045, h * 0.13);
    for dx in [0.36, 0.44] {
        if let Some(bar) = tiny_skia::Rect::from_xywh(head.0 + h * dx, head.1 - h * 0.02, w, tall)
            .map(PathBuilder::from_rect)
        {
            inked(canvas, &bar, CREAM, 0.9, scale);
        }
    }
}

fn star(cx: f32, cy: f32, r: f32, spin: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    for i in 0..8 {
        let a = spin + i as f32 * PI / 4.;
        let radius = if i % 2 == 0 { r } else { r * 0.38 };
        let (x, y) = (cx + radius * a.cos(), cy + radius * a.sin());
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    pb.close();
    pb.finish()
}

fn sparkles(canvas: &mut Pixmap, head: (f32, f32), h: f32, t: f32, scale: f32) {
    let center = (head.0, head.1 + h * 0.35);
    let colors = [GOLD, ORANGE, CREAM];
    for i in 0..8 {
        let p = ((t * 1.1) + i as f32 * 0.37).fract();
        let angle = i as f32 * PI / 4. + 0.4;
        let dist = h * (0.45 + 0.35 * p);
        let r = h * 0.05 * (1. - p * 0.6);
        let alpha = 1. - p;
        let (x, y) = (
            center.0 + dist * angle.cos(),
            center.1 + dist * angle.sin() * 0.8,
        );
        if let Some(s) = star(x, y, r, t * 3. + i as f32) {
            inked(canvas, &s, colors[i % colors.len()], alpha, scale * 0.6);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn sprites() -> Arc<AvatarSprites> {
        let mut idle = RgbaImage::from_pixel(40, 60, Rgba([255, 128, 0, 255]));
        idle.put_pixel(0, 0, Rgba([255, 255, 255, 0]));
        Arc::new(AvatarSprites::from_images([(Mood::Idle, idle)]).unwrap())
    }

    fn avatar(now: Instant) -> Avatar {
        Avatar::new(
            AvatarConfig {
                sprites: sprites(),
                height: 100,
            },
            now,
        )
    }

    #[test]
    fn sprites_require_idle_and_premultiply() {
        let only_busy = RgbaImage::from_pixel(4, 4, Rgba([255, 0, 0, 255]));
        assert!(AvatarSprites::from_images([(Mood::Acting, only_busy)]).is_none());
        let half = RgbaImage::from_pixel(1, 1, Rgba([200, 100, 50, 128]));
        let pixmap = premultiply(half).unwrap();
        let px = pixmap.pixels()[0];
        assert_eq!(
            (px.red(), px.green(), px.blue(), px.alpha()),
            (100, 50, 25, 128)
        );
    }

    #[test]
    fn large_sprites_are_bounded() {
        let big = RgbaImage::from_pixel(2048, 1024, Rgba([1, 2, 3, 255]));
        let pixmap = premultiply(big).unwrap();
        assert_eq!((pixmap.width(), pixmap.height()), (512, 256));
    }

    #[test]
    fn hud_states_map_to_moods() {
        use PillState::*;
        assert_eq!(Mood::from_hud(None, None), Mood::Idle);
        assert_eq!(Mood::from_hud(Some(&Listening), None), Mood::Listening);
        assert_eq!(Mood::from_hud(Some(&Running), None), Mood::Thinking);
        assert_eq!(
            Mood::from_hud(Some(&Running), Some(HudPhase::Clicking)),
            Mood::Acting
        );
        assert_eq!(
            Mood::from_hud(Some(&Running), Some(HudPhase::Locating)),
            Mood::Thinking
        );
        assert_eq!(Mood::from_hud(Some(&Terminated), None), Mood::Paused);
    }

    #[test]
    fn finishing_work_celebrates_then_rests() {
        let start = Instant::now();
        let mut avatar = avatar(start);
        avatar.observe(Mood::Acting, start);
        avatar.observe(Mood::Idle, start + Duration::from_millis(100));
        assert_eq!(avatar.mood(), Mood::Celebrating);
        avatar.observe(Mood::Idle, start + Duration::from_millis(900));
        assert_eq!(avatar.mood(), Mood::Celebrating);
        avatar.observe(Mood::Idle, start + Duration::from_millis(2_000));
        assert_eq!(avatar.mood(), Mood::Idle);
        // Idle to idle never celebrates; new activity interrupts at once.
        avatar.observe(Mood::Thinking, start + Duration::from_millis(2_100));
        avatar.observe(Mood::Idle, start + Duration::from_millis(2_200));
        avatar.observe(Mood::Listening, start + Duration::from_millis(2_300));
        assert_eq!(avatar.mood(), Mood::Listening);
    }

    #[test]
    fn every_mood_draws_inside_a_stable_window() {
        let start = Instant::now();
        let mut avatar = avatar(start);
        let size = avatar.size(1.5);
        for (i, mood) in Mood::ALL.into_iter().enumerate() {
            avatar.observe(mood, start);
            for step in 0..20 {
                let now = start + Duration::from_millis(1_000 + 37 * step + 500 * i as u64);
                let frame = avatar.frame(now, 1.5);
                assert_eq!((frame.width(), frame.height()), size);
                assert!(
                    frame.pixels().iter().any(|p| p.alpha() > 0),
                    "{mood:?} drew nothing"
                );
            }
        }
    }

    #[test]
    fn placement_hugs_the_bottom_right() {
        let dock = Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        };
        let r = place(dock, (200, 240), 1.);
        assert_eq!((r.x, r.y, r.width, r.height), (1704, 800, 200, 240));
    }

    #[test]
    fn blinks_come_and_go() {
        let start = Instant::now();
        let mut life = Life::new(start);
        let mut closed = 0;
        let mut open = 0;
        for step in 0..400 {
            let now = start + Duration::from_millis(step * 20);
            life.advance(Mood::Idle, false, now);
            match life.pose(Mood::Idle, now).lids {
                l if l > 0.95 => closed += 1,
                0. => open += 1,
                _ => {}
            }
        }
        // Eight seconds hold at least one blink, but the eyes stay mostly open.
        assert!(closed > 0, "never blinked");
        assert!(open > 300, "eyes too often closed: {open}");
        assert_eq!(life.pose(Mood::Paused, start).lids, 0.45);
    }

    #[test]
    fn gaze_follows_the_work_and_voice_opens_the_mouth() {
        let start = Instant::now();
        let mut life = Life::new(start);
        life.focus = Some((-1., 0.));
        for step in 1..20 {
            life.advance(
                Mood::Acting,
                false,
                start + Duration::from_millis(step * 40),
            );
        }
        assert!(
            life.gaze.0 < -0.95 && life.gaze.1.abs() < 0.05,
            "{:?}",
            life.gaze
        );

        let now = start + Duration::from_secs(1);
        assert_eq!(life.pose(Mood::Idle, now).mouth, None);
        for _ in 0..6 {
            life.hear(0.2, now);
        }
        let talking = life.pose(Mood::Idle, now).mouth.unwrap();
        assert!(talking > 0.9, "{talking}");
        for _ in 0..12 {
            life.hear(0., now);
        }
        assert!(life.pose(Mood::Idle, now).mouth.unwrap() < 0.01);
        assert_eq!(life.pose(Mood::Idle, now + VOICE_HOLD).mouth, None);
    }
}

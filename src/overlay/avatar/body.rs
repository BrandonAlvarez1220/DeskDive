//! The arms and the clock hands, rigged on the idle sprite.
//!
//! An arm is every sprite pixel in its box that lies outside the body's circle
//! and inside its cut-out outline, when those are given. It is lifted onto its
//! own layer and turned about a shoulder hidden behind the body, so no part of
//! the drawing has to be invented. The hands
//! are drawn from the clock's centre only over skin-coloured pixels, so they
//! pass under the eyes, the mouth and the hour marks.
use serde::Deserialize;
use tiny_skia::{
    Color, ColorU8, FillRule, LineCap, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke,
    Transform,
};

const INK: ColorU8 = ColorU8::from_rgba(74, 32, 12, 255);
/// Seconds on a clock face: twelve hours.
pub(super) const DIAL: f32 = 43_200.;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ArmConfig {
    /// Box holding the whole arm: `[left, top, right, bottom]`.
    pub area: [u32; 4],
    /// Shoulder joint, tucked behind the body: `[x, y]`.
    pub pivot: [f32; 2],
    /// The body's circle, `[x, y, radius]`; the arm is what lies outside it.
    pub body: Option<[f32; 3]>,
    /// A polygon traced around the arm along the body's edge, `[[x, y], ...]`,
    /// for bodies whose edge is not a circle.
    pub outline: Option<Vec<[f32; 2]>>,
    /// Radius of the round shoulder that fills the joint; 7.5 by default.
    pub shoulder: Option<f32>,
    #[serde(default)]
    pub style: ArmStyle,
}

/// How an arm moves.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum ArmStyle {
    /// A free arm: sways, points at the work, wags and waves.
    #[default]
    Pointer,
    /// A hand resting on the hip: lifts away from the body, taps impatiently.
    Hip,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ClockConfig {
    /// Where the hands turn: `[x, y]`.
    pub center: [f32; 2],
    /// Radius of the face the hands may cover.
    pub radius: f32,
}

pub(super) struct Body {
    /// The idle sprite with the arms lifted out.
    pub stripped: Pixmap,
    pub arms: Vec<Arm>,
    pub clock: Option<Clock>,
}

pub(super) struct Arm {
    layer: Pixmap,
    pivot: (f32, f32),
    /// Direction from shoulder to fingertip as drawn, in degrees (y down).
    pub rest: f32,
    pub style: ArmStyle,
    cap: f32,
    color: ColorU8,
    ratio: f32,
}

pub(super) struct Clock {
    center: (f32, f32),
    radius: f32,
    skin: Mask,
    ratio: f32,
}

fn color(pixmap: &Pixmap, x: u32, y: u32) -> Option<ColorU8> {
    pixmap.pixel(x, y).map(|p| p.demultiply())
}

fn orange(c: ColorU8) -> bool {
    c.alpha() > 240 && c.red() > 200 && c.green() > 100 && c.green() < 215 && c.blue() < 150
}

impl Body {
    pub(super) fn detect(
        sprite: &Pixmap,
        arms: &[ArmConfig],
        clock: Option<&ClockConfig>,
        ratio: f32,
    ) -> Result<Option<Self>, String> {
        if arms.is_empty() && clock.is_none() {
            return Ok(None);
        }
        let mut stripped = sprite.clone();
        let arms = arms
            .iter()
            .enumerate()
            .map(|(n, config)| {
                if config.body.is_none() && config.outline.is_none() {
                    return Err(format!(
                        "rig.toml arm {} needs `body` or `outline` to tell it from the body",
                        n + 1
                    ));
                }
                Arm::detect(sprite, &mut stripped, config, ratio)
                    .ok_or_else(|| format!("rig.toml arm {} cuts out no arm", n + 1))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let clock = clock
            .map(|config| {
                Clock::detect(sprite, config, ratio)
                    .ok_or("rig.toml [clock] circle holds no skin to draw hands on")
            })
            .transpose()?;
        Ok(Some(Self {
            stripped,
            arms,
            clock,
        }))
    }
}

impl Arm {
    fn detect(
        sprite: &Pixmap,
        stripped: &mut Pixmap,
        config: &ArmConfig,
        ratio: f32,
    ) -> Option<Self> {
        let (w, h) = (sprite.width(), sprite.height());
        let s = |v: u32| ((v as f32 * ratio).round() as u32).min(w.max(h));
        let [x0, y0, x1, y1] = config.area.map(s);
        let (x1, y1) = (x1.min(w), y1.min(h));
        let pivot = (config.pivot[0] * ratio, config.pivot[1] * ratio);
        // The body's anti-aliased rim spills a pixel or two past its circle.
        let circle = config
            .body
            .map(|[bx, by, br]| (bx * ratio, by * ratio, br * ratio + 1.5 * ratio.max(0.5)));
        let outline: Option<Vec<(f32, f32)>> = config
            .outline
            .as_ref()
            .map(|points| points.iter().map(|[x, y]| (x * ratio, y * ratio)).collect());
        let belongs = |x: f32, y: f32| {
            circle.is_none_or(|(bx, by, cut)| (x - bx).hypot(y - by) > cut)
                && outline.as_ref().is_none_or(|poly| inside(poly, x, y))
        };

        let mut layer = Pixmap::new(w, h)?;
        let (mut count, mut tip, mut far) = (0u32, pivot, 0f32);
        let (mut sum, mut shades) = ([0u32; 3], 0u32);
        for y in y0..y1 {
            for x in x0..x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let i = (y * w + x) as usize;
                let px = sprite.pixels()[i];
                if px.alpha() == 0 || !belongs(fx, fy) {
                    continue;
                }
                layer.pixels_mut()[i] = px;
                stripped.pixels_mut()[i] = tiny_skia::PremultipliedColorU8::TRANSPARENT;
                count += 1;
                let reach = (fx - pivot.0).hypot(fy - pivot.1);
                if px.alpha() > 128 && reach > far {
                    (far, tip) = (reach, (fx, fy));
                }
                let c = px.demultiply();
                if reach < 24. * ratio && orange(c) {
                    sum[0] += u32::from(c.red());
                    sum[1] += u32::from(c.green());
                    sum[2] += u32::from(c.blue());
                    shades += 1;
                }
            }
        }
        if count < 40 || far < 10. * ratio {
            return None;
        }
        let color = if shades > 0 {
            let avg = |v: u32| (v / shades) as u8;
            ColorU8::from_rgba(avg(sum[0]), avg(sum[1]), avg(sum[2]), 255)
        } else {
            ColorU8::from_rgba(250, 150, 50, 255)
        };
        Some(Self {
            layer,
            pivot,
            rest: (tip.1 - pivot.1).atan2(tip.0 - pivot.0).to_degrees(),
            style: config.style,
            cap: config.shoulder.unwrap_or(7.5) * ratio,
            color,
            ratio,
        })
    }

    /// Turn the arm `angle` degrees clockwise about the shoulder and paint it
    /// with the body's `transform`, before the body so the body covers the joint.
    pub(super) fn draw(&self, canvas: &mut Pixmap, transform: Transform, angle: f32, opacity: f32) {
        let turned =
            transform.pre_concat(Transform::from_rotate_at(angle, self.pivot.0, self.pivot.1));
        // A round shoulder fills the gap a turned stump would leave at the rim.
        let mut cap = PathBuilder::new();
        cap.push_circle(self.pivot.0, self.pivot.1, self.cap);
        if let Some(cap) = cap.finish() {
            let alpha = (opacity * 255.).round().clamp(0., 255.) as u8;
            let mut fill = Paint::default();
            fill.set_color_rgba8(
                self.color.red(),
                self.color.green(),
                self.color.blue(),
                alpha,
            );
            fill.anti_alias = true;
            canvas.fill_path(&cap, &fill, FillRule::Winding, turned, None);
            let mut line = fill.clone();
            line.set_color_rgba8(INK.red(), INK.green(), INK.blue(), alpha);
            let stroke = Stroke {
                width: 1.6 * self.ratio.max(0.5),
                ..Stroke::default()
            };
            canvas.stroke_path(&cap, &line, &stroke, turned, None);
        }
        canvas.draw_pixmap(
            0,
            0,
            self.layer.as_ref(),
            &PixmapPaint {
                opacity,
                quality: tiny_skia::FilterQuality::Bicubic,
                ..PixmapPaint::default()
            },
            turned,
            None,
        );
    }
}

/// Even-odd point-in-polygon test.
fn inside(poly: &[(f32, f32)], x: f32, y: f32) -> bool {
    let mut odd = false;
    let mut j = poly.len().wrapping_sub(1);
    for (i, &(xi, yi)) in poly.iter().enumerate() {
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            odd = !odd;
        }
        j = i;
    }
    odd
}

impl Clock {
    fn detect(sprite: &Pixmap, config: &ClockConfig, ratio: f32) -> Option<Self> {
        let (w, h) = (sprite.width(), sprite.height());
        let center = (config.center[0] * ratio, config.center[1] * ratio);
        let radius = config.radius * ratio;
        let mut skin = Mask::new(w, h)?;
        let mut count = 0;
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                if (fx - center.0).hypot(fy - center.1) > radius {
                    continue;
                }
                if color(sprite, x, y).is_some_and(orange) {
                    skin.data_mut()[(y * w + x) as usize] = 255;
                    count += 1;
                }
            }
        }
        (count > 100).then_some(Self {
            center,
            radius,
            skin,
            ratio,
        })
    }

    /// Draw the hands for `seconds` past twelve o'clock.
    pub(super) fn draw(&self, out: &mut Pixmap, seconds: f32) {
        let seconds = seconds.rem_euclid(DIAL);
        let hour = seconds / DIAL * 360.;
        let minute = (seconds / 3_600.).fract() * 360.;
        let width = self.ratio.max(0.4);
        for (angle, length, thick) in [(hour, 0.5, 5.), (minute, 0.74, 3.4)] {
            let (dx, dy) = (angle.to_radians().sin(), -angle.to_radians().cos());
            let reach = self.radius * length;
            let tail = self.radius * 0.1;
            let mut hand = PathBuilder::new();
            hand.move_to(self.center.0 - dx * tail, self.center.1 - dy * tail);
            hand.line_to(self.center.0 + dx * reach, self.center.1 + dy * reach);
            if let Some(hand) = hand.finish() {
                let mut ink = Paint::default();
                ink.set_color(Color::from_rgba8(INK.red(), INK.green(), INK.blue(), 255));
                ink.anti_alias = true;
                let stroke = Stroke {
                    width: thick * width,
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                out.stroke_path(
                    &hand,
                    &ink,
                    &stroke,
                    Transform::identity(),
                    Some(&self.skin),
                );
            }
        }
    }
}

/// Seconds since local midnight, for hands that tell the real time.
pub(super) fn local_seconds() -> f32 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
        // SAFETY: GetLocalTime only writes the SYSTEMTIME it is given.
        let now = unsafe {
            let mut now: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut now);
            now
        };
        f32::from(now.wHour) * 3_600.
            + f32::from(now.wMinute) * 60.
            + f32::from(now.wSecond)
            + f32::from(now.wMilliseconds) / 1_000.
    }
    #[cfg(not(windows))]
    {
        // Elsewhere the companion only appears in previews, where UTC will do.
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0., |d| (d.as_secs_f64() % 86_400.) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An orange disc of radius 30 at (50, 60) with a thin arm rising from
    /// its left edge to (10, 10).
    fn sprite() -> Pixmap {
        let mut p = Pixmap::new(100, 100).unwrap();
        let mut paint = Paint::default();
        paint.set_color_rgba8(250, 160, 60, 255);
        let mut disc = PathBuilder::new();
        disc.push_circle(50., 60., 30.);
        p.fill_path(
            &disc.finish().unwrap(),
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        let mut arm = PathBuilder::new();
        arm.move_to(28., 52.);
        arm.line_to(10., 10.);
        let stroke = Stroke {
            width: 6.,
            ..Stroke::default()
        };
        p.stroke_path(
            &arm.finish().unwrap(),
            &paint,
            &stroke,
            Transform::identity(),
            None,
        );
        p
    }

    fn arm() -> ArmConfig {
        ArmConfig {
            area: [0, 0, 40, 60],
            pivot: [26., 52.],
            body: Some([50., 60., 30.]),
            outline: None,
            shoulder: None,
            style: ArmStyle::Pointer,
        }
    }

    #[test]
    fn the_arm_is_lifted_off_the_body() {
        let sprite = sprite();
        let body = Body::detect(&sprite, &[arm()], None, 1.).unwrap().unwrap();
        let arm = body.arms.into_iter().next().unwrap();
        // The fingertip is up and to the left of the shoulder.
        assert!((arm.rest - (-112.)).abs() < 6., "{}", arm.rest);
        assert_eq!(body.stripped.pixel(14, 20).unwrap().alpha(), 0);
        assert!(arm.layer.pixel(14, 20).unwrap().alpha() > 0);
        // The body itself stays.
        assert_eq!(body.stripped.pixel(50, 60), sprite.pixel(50, 60));
        // Aiming straight left turns the arm counter-clockwise.
        assert!(super::super::turn(180. - arm.rest) < -60.);
    }

    #[test]
    fn turning_the_arm_moves_the_hand() {
        let body = Body::detect(&sprite(), &[arm()], None, 1.)
            .unwrap()
            .unwrap();
        let arm = body.arms.into_iter().next().unwrap();
        let mut still = Pixmap::new(100, 100).unwrap();
        arm.draw(&mut still, Transform::identity(), 0., 1.);
        let mut waved = Pixmap::new(100, 100).unwrap();
        arm.draw(&mut waved, Transform::identity(), 30., 1.);
        assert!(still.pixel(12, 14).unwrap().alpha() > 0);
        assert_eq!(waved.pixel(12, 14).unwrap().alpha(), 0);
    }

    #[test]
    fn hands_point_at_the_time_and_stay_on_skin() {
        let sprite = sprite();
        let clock = ClockConfig {
            center: [50., 60.],
            radius: 28.,
        };
        let body = Body::detect(&sprite, &[], Some(&clock), 1.)
            .unwrap()
            .unwrap();
        let clock = body.clock.unwrap();
        let dark = |p: &Pixmap, x, y| color(p, x, y).unwrap().red() < 150;
        // Three o'clock: the hour hand points right, the minute hand up.
        let mut out = sprite.clone();
        clock.draw(&mut out, 3. * 3_600.);
        assert!(dark(&out, 60, 60));
        assert!(dark(&out, 50, 45));
        assert!(!dark(&out, 40, 60));
        // Nothing lands outside the face.
        assert_eq!(out.pixel(5, 95), sprite.pixel(5, 95));
    }

    #[test]
    fn empty_boxes_are_errors() {
        let sprite = sprite();
        let nowhere = ArmConfig {
            area: [60, 0, 100, 20],
            ..arm()
        };
        assert!(Body::detect(&sprite, &[nowhere], None, 1.).is_err());
        let unbounded = ArmConfig {
            body: None,
            ..arm()
        };
        assert!(Body::detect(&sprite, &[unbounded], None, 1.).is_err());
        assert!(Body::detect(&sprite, &[], None, 1.).unwrap().is_none());
    }

    #[test]
    fn an_outline_cuts_an_arm_from_a_body_that_is_not_round() {
        let sprite = sprite();
        // A triangle around the upper arm only; the body circle is not used.
        let traced = ArmConfig {
            body: None,
            outline: Some(vec![[0., 0.], [40., 0.], [20., 40.], [0., 40.]]),
            style: ArmStyle::Hip,
            ..arm()
        };
        let body = Body::detect(&sprite, &[traced], None, 1.).unwrap().unwrap();
        let arm = &body.arms[0];
        assert_eq!(arm.style, ArmStyle::Hip);
        assert_eq!(body.stripped.pixel(14, 20).unwrap().alpha(), 0);
        // Arm below the outline stays with the body.
        assert!(body.stripped.pixel(24, 46).unwrap().alpha() > 0);
        assert_eq!(arm.layer.pixel(24, 46).unwrap().alpha(), 0);
    }
}

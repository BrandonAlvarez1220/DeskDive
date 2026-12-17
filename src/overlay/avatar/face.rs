//! Eyes and mouth found in the idle sprite and redrawn every frame, so a still
//! cartoon can blink, look around and talk. `rig.toml` only names pixel boxes;
//! each eye's exact shape comes from the sprite's own light sclera pixels.
use serde::Deserialize;
use tiny_skia::{
    Color, ColorU8, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint,
    PathBuilder, Pixmap, Point, SpreadMode, Stroke, Transform,
};

/// Boxes in the idle sprite's original pixels: `[left, top, right, bottom]`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RigConfig {
    #[serde(default)]
    pub eyes: Vec<[u32; 4]>,
    pub mouth: Option<[u32; 4]>,
    #[serde(default)]
    pub arm: Vec<super::body::ArmConfig>,
    pub clock: Option<super::body::ClockConfig>,
}

/// How the face should look in one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Pose {
    /// Gaze from -1 to 1 on each axis; (0, 0) is the drawing's own gaze.
    pub gaze: (f32, f32),
    /// 0 is open, 1 is closed.
    pub lids: f32,
    /// None keeps the drawn mouth; Some(openness from 0 to 1) talks.
    pub mouth: Option<f32>,
}

pub(super) struct Face {
    eyes: Vec<Eye>,
    mouth: Option<Mouth>,
}

struct Eye {
    /// Sclera interior; anything drawn inside stays inside the outline.
    inside: Mask,
    /// Interior grown over the outline, for eyelids.
    lid: Mask,
    /// The face's own shading continued across the eye, to paint lids with.
    plate: Pixmap,
    bounds: (f32, f32, f32, f32),
    iris: (f32, f32),
    iris_radii: (f32, f32),
    tilt: f32,
    sclera: ColorU8,
    iris_color: ColorU8,
    ink: ColorU8,
}

struct Mouth {
    area: tiny_skia::Rect,
    above: ColorU8,
    below: ColorU8,
    ink: ColorU8,
    teeth: ColorU8,
}

fn color(pixmap: &Pixmap, x: u32, y: u32) -> Option<ColorU8> {
    pixmap.pixel(x, y).map(|p| p.demultiply())
}

fn light(c: ColorU8) -> bool {
    c.alpha() > 200
        && c.red() > 215
        && c.green() > 195
        && c.blue() > 170
        && i32::from(c.red()) - i32::from(c.blue()) < 60
}

fn dark(c: ColorU8) -> bool {
    c.alpha() > 200 && c.red() < 130 && c.green() < 80
}

#[derive(Default)]
struct Average([u64; 3], u64);

impl Average {
    fn add(&mut self, c: ColorU8) {
        self.0[0] += u64::from(c.red());
        self.0[1] += u64::from(c.green());
        self.0[2] += u64::from(c.blue());
        self.1 += 1;
    }

    fn get(&self, fallback: ColorU8) -> ColorU8 {
        if self.1 == 0 {
            return fallback;
        }
        let c = |i: usize| (self.0[i] / self.1) as u8;
        ColorU8::from_rgba(c(0), c(1), c(2), 255)
    }
}

const INK: ColorU8 = ColorU8::from_rgba(74, 32, 12, 255);

fn scaled(area: [u32; 4], ratio: f32, sprite: &Pixmap) -> Option<(u32, u32, u32, u32)> {
    let s = |v: u32| (v as f32 * ratio).round() as u32;
    let (x0, y0) = (s(area[0]), s(area[1]));
    let (x1, y1) = (
        s(area[2]).min(sprite.width()),
        s(area[3]).min(sprite.height()),
    );
    (x0 + 4 <= x1 && y0 + 4 <= y1).then_some((x0, y0, x1, y1))
}

impl Face {
    /// `ratio` maps rig coordinates onto the loaded (possibly downscaled) sprite.
    pub(super) fn detect(sprite: &Pixmap, rig: &RigConfig, ratio: f32) -> Option<Self> {
        let eyes: Vec<Eye> = rig
            .eyes
            .iter()
            .filter_map(|area| Eye::detect(sprite, scaled(*area, ratio, sprite)?))
            .collect();
        let mouth = rig
            .mouth
            .and_then(|area| Mouth::detect(sprite, scaled(area, ratio, sprite)?));
        (!eyes.is_empty() || mouth.is_some()).then_some(Self { eyes, mouth })
    }

    pub(super) fn eyes(&self) -> usize {
        self.eyes.len()
    }

    pub(super) fn has_mouth(&self) -> bool {
        self.mouth.is_some()
    }

    pub(super) fn draw(&self, sprite: &Pixmap, pose: Pose) -> Pixmap {
        let mut out = sprite.clone();
        for eye in &self.eyes {
            eye.draw(&mut out, pose);
        }
        if let (Some(mouth), Some(open)) = (&self.mouth, pose.mouth) {
            mouth.draw(&mut out, open.clamp(0., 1.));
        }
        out
    }
}

fn paint(c: ColorU8) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(c.red(), c.green(), c.blue(), c.alpha());
    paint.anti_alias = true;
    paint
}

fn stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }
}

impl Eye {
    fn detect(sprite: &Pixmap, (x0, y0, x1, y1): (u32, u32, u32, u32)) -> Option<Self> {
        let (w, h) = (sprite.width(), sprite.height());
        let mut inside = vec![false; (w * h) as usize];
        let (mut n, mut sx, mut sy, mut sxx, mut syy, mut sxy) = (0f32, 0., 0., 0., 0., 0.);
        let (mut irises, mut ix, mut iy, mut ixx, mut iyy) = (0f32, 0., 0., 0., 0.);
        let (mut sclera, mut iris) = (Average::default(), Average::default());
        let mut bounds = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        // Each row spans from its first to last light pixel, which keeps
        // the iris and its anti-aliased rim but never the outline.
        for y in y0..y1 {
            let row: Vec<u32> = (x0..x1)
                .filter(|&x| color(sprite, x, y).is_some_and(light))
                .collect();
            let (Some(&first), Some(&last)) = (row.first(), row.last()) else {
                continue;
            };
            for x in first..=last {
                inside[(y * w + x) as usize] = true;
                let (fx, fy) = (x as f32, y as f32);
                n += 1.;
                sx += fx;
                sy += fy;
                sxx += fx * fx;
                syy += fy * fy;
                sxy += fx * fy;
                bounds = (
                    bounds.0.min(fx),
                    bounds.1.min(fy),
                    bounds.2.max(fx + 1.),
                    bounds.3.max(fy + 1.),
                );
                let c = color(sprite, x, y)?;
                if light(c) {
                    sclera.add(c);
                } else if dark(c) {
                    iris.add(c);
                    irises += 1.;
                    ix += fx;
                    iy += fy;
                    ixx += fx * fx;
                    iyy += fy * fy;
                }
            }
        }
        if n < 40. || irises < 10. {
            return None;
        }
        let (cx, cy) = (sx / n, sy / n);
        let (vxx, vyy, vxy) = (sxx / n - cx * cx, syy / n - cy * cy, sxy / n - cx * cy);
        // Major-axis angle, reported as a lean from vertical.
        let major = 0.5 * (2. * vxy).atan2(vxx - vyy).to_degrees();
        let tilt = if major < 0. { major + 90. } else { major - 90. };
        let (icx, icy) = (ix / irises, iy / irises);
        let iris_radii = (
            2. * (ixx / irises - icx * icx).max(1.).sqrt() * 1.05,
            // The drawing tucks the iris under the lower lid; restore its height.
            2. * (iyy / irises - icy * icy).max(1.).sqrt() * 1.15,
        );

        let lid: Vec<bool> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let (x, y) = (x as i64, y as i64);
                (-2..=2).any(|dy| {
                    (-2..=2).any(|dx| {
                        let (nx, ny) = (x + dx, y + dy);
                        nx >= 0
                            && ny >= 0
                            && nx < i64::from(w)
                            && ny < i64::from(h)
                            && inside[(ny * i64::from(w) + nx) as usize]
                    })
                })
            })
            .collect();
        let mut skin = Average::default();
        for y in y0..y1 {
            for x in x0..x1 {
                let c = color(sprite, x, y)?;
                if !lid[(y * w + x) as usize] && c.alpha() > 240 && !light(c) && !dark(c) {
                    skin.add(c);
                }
            }
        }
        let skin = skin.get(ColorU8::from_rgba(255, 170, 60, 255));
        let plate = plate(sprite, &lid, (x0, y0, x1, y1), skin)?;
        Some(Self {
            inside: mask(w, h, &inside)?,
            lid: mask(w, h, &lid)?,
            plate,
            bounds,
            iris: (icx, icy),
            iris_radii,
            tilt,
            sclera: sclera.get(ColorU8::from_rgba(245, 235, 218, 255)),
            iris_color: iris.get(INK),
            ink: INK,
        })
    }

    fn draw(&self, out: &mut Pixmap, pose: Pose) {
        let (left, top, right, bottom) = self.bounds;
        let (hw, hh) = ((right - left) / 2., (bottom - top) / 2.);
        if let Some(r) = tiny_skia::Rect::from_ltrb(left, top, right, bottom) {
            out.fill_rect(
                r,
                &paint(self.sclera),
                Transform::identity(),
                Some(&self.inside),
            );
        }
        let (gx, gy) = (pose.gaze.0.clamp(-1., 1.), pose.gaze.1.clamp(-1., 1.));
        let at = (self.iris.0 + gx * hw * 0.4, self.iris.1 + gy * hh * 0.28);
        let (rx, ry) = self.iris_radii;
        let place = Transform::from_translate(at.0, at.1).pre_rotate(self.tilt);
        if let Some(iris) =
            tiny_skia::Rect::from_xywh(-rx, -ry, 2. * rx, 2. * ry).and_then(PathBuilder::from_oval)
        {
            out.fill_path(
                &iris,
                &paint(self.iris_color),
                FillRule::Winding,
                place,
                Some(&self.inside),
            );
        }
        // The catch-light is what makes a cartoon eye read as wet and alive.
        if let Some(glint) = tiny_skia::Rect::from_xywh(-rx * 0.17, -ry * 0.3, rx * 0.34, ry * 0.6)
            .and_then(PathBuilder::from_oval)
        {
            out.fill_path(
                &glint,
                &paint(self.sclera),
                FillRule::Winding,
                place.pre_translate(rx * 0.38, -ry * 0.42).pre_rotate(28.),
                Some(&self.inside),
            );
        }
        let closed = pose.lids.clamp(0., 1.);
        if closed <= 0.02 {
            return;
        }
        // The upper lid slides down most of the way and the lower one rises to
        // meet it, so a closed eye leaves a lash line two thirds down, as cartoons do.
        let meet = top + (bottom - top) * 0.68;
        let edge = top - 2. + closed * (meet - top + 2.);
        let lower = bottom + 2. - closed * (bottom + 2. - meet);
        let sag = (bottom - top) * 0.14 * (1. - closed * 0.4);
        let (l, r) = (left - 4., right + 4.);
        let mut lid = PathBuilder::new();
        lid.move_to(l, top - 6.);
        lid.line_to(r, top - 6.);
        lid.line_to(r, edge);
        lid.quad_to((l + r) / 2., edge + 2. * sag, l, edge);
        lid.close();
        lid.move_to(l, bottom + 6.);
        lid.line_to(r, bottom + 6.);
        lid.line_to(r, lower);
        lid.quad_to((l + r) / 2., lower + 2. * sag, l, lower);
        lid.close();
        if let Some(lid) = lid.finish() {
            let skin = Paint {
                shader: tiny_skia::Pattern::new(
                    self.plate.as_ref(),
                    tiny_skia::SpreadMode::Pad,
                    tiny_skia::FilterQuality::Nearest,
                    1.,
                    Transform::identity(),
                ),
                anti_alias: true,
                ..Paint::default()
            };
            out.fill_path(
                &lid,
                &skin,
                FillRule::Winding,
                Transform::identity(),
                Some(&self.lid),
            );
        }
        let mut line = PathBuilder::new();
        line.move_to(r, edge);
        line.quad_to((l + r) / 2., edge + 2. * sag, l, edge);
        if let Some(line) = line.finish() {
            out.stroke_path(
                &line,
                &paint(self.ink),
                &stroke(2.4),
                Transform::identity(),
                Some(&self.lid),
            );
        }
    }
}

/// Skin for the eyelids: per column, blend the skin just above the eye into
/// the skin just below it, so lids carry the face's gradient instead of a patch.
fn plate(
    sprite: &Pixmap,
    lid: &[bool],
    (x0, y0, x1, y1): (u32, u32, u32, u32),
    fallback: ColorU8,
) -> Option<Pixmap> {
    let (w, h) = (sprite.width(), sprite.height());
    let mut plate = Pixmap::new(w, h)?;
    plate.fill(Color::from_rgba8(
        fallback.red(),
        fallback.green(),
        fallback.blue(),
        255,
    ));
    // Only colours near the face's average count, which skips lashes and
    // their anti-aliased edges.
    let near = |c: ColorU8| {
        let d = |a: u8, b: u8| i32::from(a).abs_diff(i32::from(b));
        c.alpha() > 240
            && d(c.red(), fallback.red())
                + d(c.green(), fallback.green())
                + d(c.blue(), fallback.blue())
                < 60
    };
    let skin_at = |x: u32, y: u32| color(sprite, x, y).filter(|c| near(*c));
    let (top, bottom) = (y0.saturating_sub(4), (y1 + 4).min(h));
    let columns: Vec<(u32, u32, u32, ColorU8, ColorU8)> = (x0.saturating_sub(4)..(x1 + 4).min(w))
        .filter_map(|x| {
            let rows: Vec<u32> = (top..bottom)
                .filter(|&y| lid[(y * w + x) as usize])
                .collect();
            let (&first, &last) = (rows.first()?, rows.last()?);
            // Step past the outline and lashes to the first clean skin.
            let above = (1..=24)
                .filter_map(|d| first.checked_sub(d).and_then(|y| skin_at(x, y)))
                .next()
                .unwrap_or(fallback);
            let below = (1..=24)
                .filter_map(|d| skin_at(x, last + d))
                .next()
                .unwrap_or(fallback);
            Some((x, first, last, above, below))
        })
        .collect();
    // Average neighbouring columns so single stray samples cannot streak.
    let smooth = |i: usize, pick: fn(&(u32, u32, u32, ColorU8, ColorU8)) -> ColorU8| {
        let around = &columns[i.saturating_sub(4)..(i + 5).min(columns.len())];
        let mut sum = Average::default();
        for column in around {
            sum.add(pick(column));
        }
        sum.get(fallback)
    };
    for (i, &(x, first, last, _, _)) in columns.iter().enumerate() {
        let (above, below) = (smooth(i, |c| c.3), smooth(i, |c| c.4));
        let span = (last - first).max(1) as f32;
        for y in first..=last {
            let t = (y - first) as f32 / span;
            let mix = |a: u8, b: u8| f32::from(a) + (f32::from(b) - f32::from(a)) * t;
            let c = Color::from_rgba(
                mix(above.red(), below.red()) / 255.,
                mix(above.green(), below.green()) / 255.,
                mix(above.blue(), below.blue()) / 255.,
                1.,
            )?;
            plate.pixels_mut()[(y * w + x) as usize] = c.premultiply().to_color_u8();
        }
    }
    Some(plate)
}

fn mask(w: u32, h: u32, cells: &[bool]) -> Option<Mask> {
    let mut mask = Mask::new(w, h)?;
    for (dst, &on) in mask.data_mut().iter_mut().zip(cells) {
        *dst = if on { 255 } else { 0 };
    }
    Some(mask)
}

impl Mouth {
    fn detect(sprite: &Pixmap, (x0, y0, x1, y1): (u32, u32, u32, u32)) -> Option<Self> {
        let band = |y: u32| {
            let mut avg = Average::default();
            for x in x0..x1 {
                if let Some(c) = color(sprite, x, y)
                    && c.alpha() > 240
                    && !light(c)
                    && !dark(c)
                {
                    avg.add(c);
                }
            }
            avg
        };
        let above = band(y0.saturating_sub(1));
        let below = band((y1 + 1).min(sprite.height() - 1));
        let mut teeth = Average::default();
        for y in y0..y1 {
            for x in x0..x1 {
                if let Some(c) = color(sprite, x, y)
                    && light(c)
                {
                    teeth.add(c);
                }
            }
        }
        if above.1 == 0 || below.1 == 0 {
            return None;
        }
        let fallback = ColorU8::from_rgba(255, 165, 60, 255);
        Some(Self {
            area: tiny_skia::Rect::from_ltrb(x0 as f32, y0 as f32, x1 as f32, y1 as f32)?,
            above: above.get(fallback),
            below: below.get(fallback),
            ink: INK,
            teeth: teeth.get(ColorU8::from_rgba(250, 240, 225, 255)),
        })
    }

    fn draw(&self, out: &mut Pixmap, open: f32) {
        let a = self.area;
        // Paint the drawn mouth away with the surrounding skin gradient.
        let skin = |c: ColorU8| Color::from_rgba8(c.red(), c.green(), c.blue(), 255);
        let shader = LinearGradient::new(
            Point::from_xy(0., a.top()),
            Point::from_xy(0., a.bottom()),
            vec![
                GradientStop::new(0., skin(self.above)),
                GradientStop::new(1., skin(self.below)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap_or_else(|| tiny_skia::Shader::SolidColor(skin(self.above)));
        let erase = Paint {
            shader,
            ..Paint::default()
        };
        if let Some(r) =
            tiny_skia::Rect::from_ltrb(a.left() - 1., a.top() - 1., a.right() + 1., a.bottom() + 1.)
        {
            out.fill_rect(r, &erase, Transform::identity(), None);
        }

        // An open mouth narrows a little, like an "o".
        let cx = (a.left() + a.right()) / 2.;
        let width = a.width() * 0.8 * (1. - 0.18 * open);
        let line = a.top() + a.height() * 0.32;
        let depth = 1.6 + open * a.height() * 1.15;
        let (l, r) = (cx - width / 2., cx + width / 2.);
        let mut shape = PathBuilder::new();
        shape.move_to(l, line);
        shape.quad_to(cx, line + 2.5, r, line);
        shape.quad_to(cx, line + 2. * depth, l, line);
        shape.close();
        let Some(shape) = shape.finish() else {
            return;
        };
        out.fill_path(
            &shape,
            &paint(ColorU8::from_rgba(96, 22, 18, 255)),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        if open > 0.2 {
            let mut inside = Mask::new(out.width(), out.height()).unwrap();
            inside.fill_path(&shape, FillRule::Winding, true, Transform::identity());
            if let Some(teeth) =
                tiny_skia::Rect::from_xywh(l, line - 1., width, (depth * 0.32).min(4.5))
            {
                out.fill_rect(
                    teeth,
                    &paint(self.teeth),
                    Transform::identity(),
                    Some(&inside),
                );
            }
            if let Some(tongue) = tiny_skia::Rect::from_xywh(
                cx - width * 0.25,
                line + depth * 0.95,
                width * 0.5,
                depth * 0.9,
            )
            .and_then(PathBuilder::from_oval)
            {
                out.fill_path(
                    &tongue,
                    &paint(ColorU8::from_rgba(226, 96, 88, 255)),
                    FillRule::Winding,
                    Transform::identity(),
                    Some(&inside),
                );
            }
        }
        out.stroke_path(
            &shape,
            &paint(self.ink),
            &stroke(2.2),
            Transform::identity(),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 60x60 orange face: one sclera with a dark iris, and a light mouth.
    fn sprite() -> Pixmap {
        let mut p = Pixmap::new(60, 60).unwrap();
        p.fill(Color::from_rgba8(255, 165, 60, 255));
        let mut pb = |c: [u8; 3], x, y, w, h| {
            let mut paint = Paint::default();
            paint.set_color_rgba8(c[0], c[1], c[2], 255);
            let path = PathBuilder::from_oval(tiny_skia::Rect::from_xywh(x, y, w, h).unwrap());
            p.fill_path(
                &path.unwrap(),
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        };
        pb([70, 30, 12], 8., 6., 20., 30.);
        pb([245, 235, 218], 10., 8., 16., 26.);
        pb([70, 30, 12], 14., 16., 8., 14.);
        pb([245, 235, 218], 20., 44., 20., 6.);
        p
    }

    fn rig() -> RigConfig {
        RigConfig {
            eyes: vec![[6, 4, 30, 38]],
            mouth: Some([18, 42, 42, 52]),
            ..RigConfig::default()
        }
    }

    #[test]
    fn finds_the_eye_and_mouth() {
        let face = Face::detect(&sprite(), &rig(), 1.).unwrap();
        assert_eq!(face.eyes(), 1);
        assert!(face.has_mouth());
        let eye = &face.eyes[0];
        assert!(eye.tilt.abs() < 5., "tilt {}", eye.tilt);
        assert!((eye.iris.0 - 18.).abs() < 2. && (eye.iris.1 - 23.).abs() < 2.);
        // The outline itself is never part of the interior.
        let outline = eye.inside.data()[(21 * 60 + 9) as usize];
        assert_eq!(outline, 0);
    }

    #[test]
    fn closed_lids_cover_the_sclera_and_open_ones_restore_it() {
        let sprite = sprite();
        let face = Face::detect(&sprite, &rig(), 1.).unwrap();
        let shut = face.draw(
            &sprite,
            Pose {
                lids: 1.,
                ..Default::default()
            },
        );
        let sclera_point = color(&shut, 13, 12).unwrap();
        assert!(!light(sclera_point), "{sclera_point:?}");
        let open = face.draw(&sprite, Pose::default());
        assert!(light(color(&open, 13, 12).unwrap()));
    }

    #[test]
    fn gaze_moves_the_iris_inside_the_eye() {
        let sprite = sprite();
        let face = Face::detect(&sprite, &rig(), 1.).unwrap();
        let dark_columns = |p: &Pixmap| -> f32 {
            let xs: Vec<u32> = (10..26)
                .filter(|&x| color(p, x, 22).is_some_and(dark))
                .collect();
            xs.iter().sum::<u32>() as f32 / xs.len().max(1) as f32
        };
        let left = face.draw(
            &sprite,
            Pose {
                gaze: (-1., 0.),
                ..Default::default()
            },
        );
        let right = face.draw(
            &sprite,
            Pose {
                gaze: (1., 0.),
                ..Default::default()
            },
        );
        assert!(dark_columns(&left) + 2. < dark_columns(&right));
        // Nothing paints outside the eye and mouth regions.
        assert_eq!(left.pixel(55, 5), sprite.pixel(55, 5));
    }

    #[test]
    fn talking_replaces_the_mouth_and_silence_keeps_it() {
        let sprite = sprite();
        let face = Face::detect(&sprite, &rig(), 1.).unwrap();
        let quiet = face.draw(&sprite, Pose::default());
        assert_eq!(quiet.pixel(30, 47), sprite.pixel(30, 47));
        let talking = face.draw(
            &sprite,
            Pose {
                mouth: Some(1.),
                ..Default::default()
            },
        );
        assert_ne!(talking.pixel(30, 47), sprite.pixel(30, 47));
    }

    #[test]
    fn rig_coordinates_follow_downscaling() {
        let face = Face::detect(&sprite(), &rig(), 0.5);
        // Halved boxes miss the eye entirely in this small fixture.
        assert!(face.is_none_or(|f| f.eyes() == 0));
    }
}

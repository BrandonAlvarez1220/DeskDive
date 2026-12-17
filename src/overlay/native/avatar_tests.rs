use std::sync::Arc;

use image::{Rgba, RgbaImage};

use super::*;
use crate::overlay::{AvatarSprites, Mood};

const DOCK: Rect = Rect {
    x: 0,
    y: 0,
    width: 1920,
    height: 1040,
};

#[derive(Default)]
struct Companion {
    supported: bool,
    frames: Vec<Rect>,
}

impl Surfaces for Companion {
    fn workspace(&self) -> ResultOf<Rect> {
        Ok(DOCK)
    }
    fn avatar_dock(&self) -> ResultOf<Rect> {
        Ok(DOCK)
    }
    fn supports_avatar(&self) -> bool {
        self.supported
    }
    fn draw_avatar(&mut self, frame: &Pixmap, bounds: Rect) -> ResultOf<()> {
        assert_eq!(
            (frame.width(), frame.height()),
            (bounds.width, bounds.height)
        );
        self.frames.push(bounds);
        Ok(())
    }
    fn draw(&mut self, _: Option<&Pixmap>, _: &Pixmap, _: Rect, _: Rect) -> ResultOf<()> {
        Ok(())
    }
    fn set_visible(&mut self, _: bool) -> ResultOf<()> {
        Ok(())
    }
    fn set_editing(&mut self, _: bool) -> ResultOf<()> {
        Ok(())
    }
    fn poll(&mut self) -> ResultOf<Vec<UiInput>> {
        Ok(vec![])
    }
}

fn hud(supported: bool) -> Hud<Companion> {
    let mut hud = Hud::new(
        Companion {
            supported,
            ..Default::default()
        },
        Events::default(),
    );
    let idle = RgbaImage::from_pixel(30, 40, Rgba([255, 140, 0, 255]));
    hud.avatar = Some(Avatar::new(
        AvatarConfig {
            sprites: Arc::new(AvatarSprites::from_images([(Mood::Idle, idle)]).unwrap()),
            height: 80,
        },
        Instant::now(),
    ));
    hud
}

#[test]
fn companion_stands_in_the_bottom_right_and_follows_the_hud() {
    let mut hud = hud(true);
    hud.tick_avatar().unwrap();
    let first = hud.windows.frames[0];
    assert_eq!(first.x + first.width as i32, DOCK.width as i32 - 16);
    assert_eq!(first.y + first.height as i32, DOCK.height as i32);

    // Frames are paced; a second tick within one frame draws nothing.
    hud.tick_avatar().unwrap();
    assert_eq!(hud.windows.frames.len(), 1);

    hud.scene = Some(scene(PillState::Listening));
    hud.avatar_next = Instant::now();
    hud.tick_avatar().unwrap();
    assert_eq!(hud.avatar.as_ref().unwrap().mood(), Mood::Listening);
}

#[test]
fn companion_hides_during_capture_and_skips_unsupported_backends() {
    let mut hud = hud(true);
    hud.hidden = 1;
    hud.tick_avatar().unwrap();
    assert!(hud.windows.frames.is_empty());

    let mut hud = hud_without_window();
    hud.tick_avatar().unwrap();
    assert!(hud.windows.frames.is_empty());
}

fn hud_without_window() -> Hud<Companion> {
    hud(false)
}

fn scene(pill: PillState) -> Scene {
    Scene {
        revision: 1,
        bounds: DOCK,
        shapes: Vec::new(),
        pill,
    }
}

#[test]
fn companion_looks_toward_distant_targets_and_glances_at_near_ones() {
    let bounds = Rect {
        x: 1000,
        y: 600,
        width: 200,
        height: 200,
    };
    let (x, y) = super::look_toward(bounds, (0, 680), 1.);
    assert!((x + 1.).abs() < 1e-3 && y.abs() < 1e-3, "{x} {y}");
    let (x, _) = super::look_toward(bounds, (934, 680), 1.);
    assert!((x + 0.5).abs() < 1e-3, "{x}");
    assert_eq!(super::look_toward(bounds, (1084, 680), 1.), (0., 0.));
}

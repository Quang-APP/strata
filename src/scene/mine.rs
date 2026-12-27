//! The tools, as rooms of a mine: a shaft with a lift, and a chamber for each.

use gpui::{Background, PathBuilder, Window, fill, linear_color_stop, linear_gradient, px};
use strata_core::map::Area;

use super::{STEP, at, paint_line, rect};
use crate::palette::{Color, Palette};

pub const ROOMS: usize = 6;
pub const SURFACE: f32 = 262.0;
const SHAFT: (f32, f32) = (38.0, 30.0);

/// Where the rooms are, in an area as wide as the panel leaves.
pub fn rooms(width: f32, height: f32) -> [Area; ROOMS] {
    let columns = if width >= 760.0 { 3 } else { 2 };
    let rows = ROOMS / columns;
    let (left, top) = (SHAFT.0 + SHAFT.1 + 28.0, SURFACE + 44.0);
    let (across, down) = (18.0, 24.0);
    let w = (width - left - 28.0 - across * (columns - 1) as f32) / columns as f32;
    let h = (height - top - 28.0 - down * (rows - 1) as f32) / rows as f32;
    std::array::from_fn(|ix| Area {
        x: left + (ix % columns) as f32 * (w + across),
        y: top + (ix / columns) as f32 * (h + down),
        w,
        h,
    })
}

/// Halfway between two layouts while the panel slides.
pub fn between(a: &[Area; ROOMS], b: &[Area; ROOMS], amount: f32) -> [Area; ROOMS] {
    let mix = |a: f32, b: f32| a + (b - a) * amount;
    std::array::from_fn(|ix| Area {
        x: mix(a[ix].x, b[ix].x),
        y: mix(a[ix].y, b[ix].y),
        w: mix(a[ix].w, b[ix].w),
        h: mix(a[ix].h, b[ix].h),
    })
}

/// What the little scenes show. Each is a real figure.
#[derive(Clone, Default)]
pub struct Contents {
    /// Which startup apps are on.
    pub levers: Vec<bool>,
    /// Minutes since midnight.
    pub minutes: f32,
    pub autopilot: bool,
    /// Sizes of the latest cleanups, the newest first, as shares of the largest.
    pub cores: Vec<f32>,
    /// 0 unknown, 1 good, 2 watch, 3 failing.
    pub health: u8,
    pub working: [bool; ROOMS],
}

#[derive(Clone)]
pub struct MineScene {
    pub width: f32,
    pub height: f32,
    pub rooms: [Area; ROOMS],
    pub glow: [f32; ROOMS],
    /// Height of the lift's floor.
    pub lift: f32,
    pub clock: f32,
    pub contents: Contents,
}

pub fn paint(window: &mut Window, scene: &MineScene, colors: &Palette) {
    let (w, h) = (scene.width, scene.height);
    let ground = |x: f32| SURFACE + 5.0 * (x * 0.0061 + 0.4).sin() + 3.0 * (x * 0.0147 + 1.2).sin();
    let mut body = PathBuilder::fill();
    body.move_to(at(0.0, h));
    let mut x = 0.0;
    while x <= w + STEP {
        body.line_to(at(x, ground(x)));
        x += STEP;
    }
    body.line_to(at(w + STEP, h));
    body.close();
    if let Ok(path) = body.build() {
        window.paint_path(path, colors.rock.alpha(1.0));
    }
    // Faint beds in the rock, so it reads as the same ground as on the other screens.
    for bed in 0..7 {
        let y = SURFACE + 26.0 + bed as f32 * (h - SURFACE) / 7.0;
        let line: Vec<(f32, f32)> = (0..=(w / 60.0) as usize + 1)
            .map(|ix| ix as f32 * 60.0)
            .map(|x| (x, y + 7.0 * (x * 0.006 + bed as f32 * 1.7).sin()))
            .collect();
        paint_line(window, &line, 7.0, colors.rock.mix(colors.layers[bed], 0.09));
    }
    let mut soil = PathBuilder::stroke(px(3.0));
    soil.move_to(at(0.0, ground(0.0)));
    let mut x = STEP;
    while x <= w + STEP {
        soil.line_to(at(x, ground(x)));
        x += STEP;
    }
    if let Ok(path) = soil.build() {
        window.paint_path(path, colors.rock.mix(Color(0.0, 0.0, 0.0), 0.25).alpha(1.0));
    }

    let hollow = colors.rock.mix(Color(0.0, 0.0, 0.0), 0.45);
    let (shaft, wide) = SHAFT;
    let deepest = scene.rooms.iter().map(|room| room.y + room.h).fold(0.0, f32::max);
    // Tunnels first, then the shaft over their ends.
    let mut floors: Vec<f32> = scene.rooms.iter().map(|room| room.y + room.h).collect();
    floors.dedup_by(|a, b| (*a - *b).abs() < 2.0);
    for floor in floors {
        let right = scene
            .rooms
            .iter()
            .filter(|room| (room.y + room.h - floor).abs() < 2.0)
            .map(|room| room.x)
            .fold(0.0, f32::max);
        window.paint_quad(fill(rect(shaft, floor - 26.0, right + 8.0 - shaft, 26.0), hollow));
        window.paint_quad(fill(rect(shaft, floor - 3.0, right - shaft, 1.5), colors.on_rock.alpha(0.35)));
        let mut x = shaft + wide + 6.0;
        while x < right {
            window.paint_quad(fill(rect(x, floor - 1.5, 5.0, 2.0), colors.on_rock.alpha(0.18)));
            x += 11.0;
        }
    }
    window.paint_quad(fill(rect(shaft, ground(shaft) - 2.0, wide, deepest - ground(shaft) + 2.0), hollow));
    paint_lift(window, scene, ground(shaft + wide / 2.0), deepest, colors);

    for (ix, room) in scene.rooms.iter().enumerate() {
        paint_room(window, room, scene.glow[ix], hollow, colors);
        // The scene sits in the lower right corner, where no text goes.
        let size = (room.h - 62.0).min(room.w * 0.62).min(120.0);
        if size > 34.0 {
            let middle = (room.x + room.w - size * 0.62 - 16.0, room.y + room.h - size / 2.0 - 12.0);
            vignette(window, ix, middle, size, scene, colors);
        }
    }
}

fn paint_lift(window: &mut Window, scene: &MineScene, top: f32, deepest: f32, colors: &Palette) {
    let (shaft, wide) = SHAFT;
    let middle = shaft + wide / 2.0;
    let steel = colors.rock.mix(colors.on_rock, colors.night * 0.45);
    let height = 66.0;
    let mut tower = PathBuilder::stroke(px(2.5));
    for side in [-1.0, 1.0] {
        tower.move_to(at(middle + side * 19.0, top + 1.0));
        tower.line_to(at(middle + side * 7.0, top - height));
    }
    tower.move_to(at(middle - 15.0, top - 24.0));
    tower.line_to(at(middle + 15.0, top - 24.0));
    // The leg that takes the pull of the winch.
    tower.move_to(at(middle + 7.0, top - height));
    tower.line_to(at(middle + 52.0, top + 1.0));
    if let Ok(path) = tower.build() {
        window.paint_path(path, steel.alpha(1.0));
    }
    // The wheel turns with the lift.
    let (r, turn) = (13.0, scene.lift / 13.0);
    let hub = (middle, top - height);
    let mut wheel = PathBuilder::stroke(px(2.5));
    for ix in 0..=24 {
        let angle = ix as f32 * std::f32::consts::TAU / 24.0;
        let to = at(hub.0 + r * angle.cos(), hub.1 + r * angle.sin());
        if ix == 0 { wheel.move_to(to) } else { wheel.line_to(to) }
    }
    for spoke in 0..3 {
        let angle = turn + spoke as f32 * std::f32::consts::PI / 3.0;
        wheel.move_to(at(hub.0 - r * angle.cos(), hub.1 - r * angle.sin()));
        wheel.line_to(at(hub.0 + r * angle.cos(), hub.1 + r * angle.sin()));
    }
    if let Ok(path) = wheel.build() {
        window.paint_path(path, steel.alpha(1.0));
    }
    let cage = 34.0;
    let floor = scene.lift.clamp(top + cage, deepest);
    window.paint_quad(fill(
        rect(middle - 0.75, top - height, 1.5, floor - cage - top + height),
        colors.on_rock.alpha(0.55),
    ));
    let (left, inside) = (shaft + 4.0, wide - 8.0);
    window.paint_quad(fill(rect(left, floor - cage, inside, cage - 1.0), colors.glow.alpha(0.16)));
    for (y, thick) in [(floor - cage, 4.0), (floor - 4.0, 4.0)] {
        window.paint_quad(fill(rect(left, y, inside, thick), colors.on_rock.alpha(0.9)));
    }
    for x in [left, left + inside - 2.0] {
        window.paint_quad(fill(rect(x, floor - cage, 2.0, cage), colors.on_rock.alpha(0.9)));
    }
    window.paint_quad(
        fill(rect(middle - 3.0, floor - cage + 7.0, 6.0, 6.0), colors.glow).corner_radii(px(3.0)),
    );
}

fn paint_room(window: &mut Window, room: &Area, glow: f32, hollow: Color, colors: &Palette) {
    let wall = hollow.mix(colors.rock.mix(colors.on_rock, 0.10), glow * 0.55);
    window.paint_quad(fill(rect(room.x, room.y, room.w, room.h), wall).corner_radii(px(10.0)));
    // Lamp light from the ceiling.
    let light: Background = linear_gradient(
        180.0,
        linear_color_stop(colors.glow.alpha(0.05 + 0.13 * glow), 0.0),
        linear_color_stop(colors.glow.alpha(0.0), 0.75),
    );
    window.paint_quad(fill(rect(room.x, room.y, room.w, room.h), light).corner_radii(px(10.0)));
    window.paint_quad(fill(
        rect(room.x + 6.0, room.y + room.h - 3.0, room.w - 12.0, 1.5),
        colors.on_rock.alpha(0.35),
    ));
}

fn vignette(
    window: &mut Window,
    ix: usize,
    (x, y): (f32, f32),
    size: f32,
    scene: &MineScene,
    colors: &Palette,
) {
    let unit = size / 100.0;
    let to = |px_x: f32, px_y: f32| (x + px_x * unit, y + px_y * unit);
    let strength = 0.75 + 0.25 * scene.glow[ix];
    let tone = |color: Color| colors.rock.mix(color, strength);
    let contents = &scene.contents;
    match ix {
        // Two of the same shell. The second one is hollow: it is the copy.
        0 => {
            let sway = if contents.working[ix] { (scene.clock * 3.0).sin() * 4.0 } else { 0.0 };
            for (side, color, width) in [(-30.0, colors.layers[0], 4.0), (30.0, colors.layers[1], 2.0)] {
                let mut shell = PathBuilder::stroke(px(width * unit.max(0.6)));
                for step in 0..=52 {
                    let turn = step as f32 * 0.35;
                    let r = 1.7 * (turn * 0.155).exp();
                    let (sx, sy) = to(side + r * turn.cos(), 14.0 + r * turn.sin() + sway * side.signum());
                    if step == 0 { shell.move_to(at(sx, sy)) } else { shell.line_to(at(sx, sy)) }
                }
                if let Ok(path) = shell.build() {
                    window.paint_path(path, tone(color).alpha(1.0));
                }
            }
        }
        // Crates.
        1 => {
            for (cx, cy, side, color) in
                [(-34.0, 26.0, 36.0, 3), (6.0, 26.0, 36.0, 2), (-14.0, -11.0, 34.0, 1), (42.0, 32.0, 24.0, 4)]
            {
                let (left, top) = to(cx - side / 2.0, cy - side / 2.0 + 5.0);
                let s = side * unit;
                let body = rect(left, top, s - 2.0, s - 1.0);
                window.paint_quad(fill(body, tone(colors.layers[color])).corner_radii(px(2.0)));
                let dark = colors.rock.alpha(0.4);
                window.paint_quad(fill(rect(left, top + s * 0.30, s - 2.0, 1.5), dark));
                window.paint_quad(fill(rect(left + s * 0.42, top, 1.5, s * 0.30), dark));
            }
        }
        // A lever for each startup app: up is on.
        2 => {
            let count = contents.levers.len().clamp(1, 5);
            for lever in 0..count {
                let on = contents.levers.get(lever).copied().unwrap_or(false);
                let left = (lever as f32 - (count as f32 - 1.0) / 2.0) * 24.0;
                let (bx, by) = to(left - 8.0, 30.0);
                let (w, h) = (16.0 * unit, 14.0 * unit);
                window.paint_quad(fill(rect(bx, by, w, h), tone(colors.muted)).corner_radii(px(2.0)));
                let tip = if on { (left + 7.0, -12.0) } else { (left - 10.0, 6.0) };
                let mut arm = PathBuilder::stroke(px(3.0 * unit.max(0.6)));
                let (ax, ay) = to(left, 30.0);
                let (tx, ty) = to(tip.0, tip.1);
                arm.move_to(at(ax, ay));
                arm.line_to(at(tx, ty));
                if let Ok(path) = arm.build() {
                    window.paint_path(path, tone(colors.on_rock).alpha(1.0));
                }
                let r = 5.5 * unit;
                let knob = if on { tone(colors.layers[2]) } else { tone(colors.muted) };
                window.paint_quad(fill(rect(tx - r, ty - r, r * 2.0, r * 2.0), knob).corner_radii(px(r)));
            }
        }
        // A clock with the right time.
        3 => {
            let (cx, cy) = to(0.0, 2.0);
            let r = 40.0 * unit;
            let face = if contents.autopilot { colors.layers[3] } else { colors.muted };
            window.paint_quad(fill(rect(cx - r, cy - r, r * 2.0, r * 2.0), tone(face)).corner_radii(px(r)));
            let inner = r * 0.86;
            window.paint_quad(
                fill(rect(cx - inner, cy - inner, inner * 2.0, inner * 2.0), colors.rock)
                    .corner_radii(px(inner)),
            );
            for hour in 0..12 {
                let angle = hour as f32 * std::f32::consts::TAU / 12.0;
                let (mx, my) = (cx + inner * 0.80 * angle.sin(), cy - inner * 0.80 * angle.cos());
                window.paint_quad(fill(rect(mx - 1.0, my - 1.0, 2.0, 2.0), colors.on_rock.alpha(0.6)));
            }
            for (part, reach, width) in [(720.0, 0.46, 3.0), (60.0, 0.70, 2.0)] {
                let angle = contents.minutes / part * std::f32::consts::TAU;
                let mut hand = PathBuilder::stroke(px(width));
                hand.move_to(at(cx, cy));
                hand.line_to(at(cx + inner * reach * angle.sin(), cy - inner * reach * angle.cos()));
                if let Ok(path) = hand.build() {
                    window.paint_path(path, tone(colors.on_rock).alpha(1.0));
                }
            }
        }
        // Drill cores in a rack, one for each cleanup, the newest in front.
        4 => {
            for core in 0..6 {
                let long = contents.cores.get(core).copied().unwrap_or(0.0);
                let left = 44.0 - core as f32 * 17.0;
                let full = 78.0;
                let (tx, ty) = to(left - 6.0, 44.0 - full);
                let (w, h) = (12.0 * unit, full * unit);
                window.paint_quad(
                    fill(rect(tx, ty, w, h), colors.on_rock.alpha(0.08)).corner_radii(px(w / 2.0)),
                );
                if long <= 0.0 {
                    continue;
                }
                let part = (h * (0.12 + 0.88 * long)).max(w);
                let top = ty + h - part;
                let color = colors.layers[core % colors.layers.len()];
                window.paint_quad(fill(rect(tx, top, w, part), tone(color)).corner_radii(px(w / 2.0)));
                window.paint_quad(fill(
                    rect(tx, top + part * 0.45, w, (part * 0.12).max(1.5)),
                    colors.rock.alpha(0.35),
                ));
            }
        }
        // A pulse, in the color of the verdict.
        _ => {
            let color = match contents.health {
                1 => colors.layers[2],
                2 => colors.glow,
                3 => colors.magma,
                _ => colors.muted,
            };
            let beat = |t: f32| {
                let t = t.rem_euclid(1.0);
                let bump = |middle: f32, wide: f32, tall: f32| tall * (-((t - middle) / wide).powi(2)).exp();
                bump(0.30, 0.040, -8.0) + bump(0.44, 0.018, 9.0) + bump(0.50, 0.022, -44.0) + bump(0.56, 0.020, 16.0)
                    + bump(0.76, 0.055, -10.0)
            };
            let flat = contents.health == 0;
            let mut line = PathBuilder::stroke(px(2.6 * unit.max(0.6)));
            for step in 0..=90 {
                let t = step as f32 / 90.0;
                let lift = if flat { 0.0 } else { beat(t * 1.35 - scene.clock * 0.35) };
                let (sx, sy) = to(-50.0 + t * 100.0, 12.0 + lift);
                if step == 0 { line.move_to(at(sx, sy)) } else { line.line_to(at(sx, sy)) }
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, tone(color).alpha(1.0));
            }
        }
    }
}

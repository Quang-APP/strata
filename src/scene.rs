//! Paints the landscape. Both screens are one cross-section: free space is the sky, what fills
//! the disk is the ground, and the vitals are the mountains, groundwater and magma next to it.

pub mod blocks;
pub mod mine;

use gpui::{
    Background, BorderStyle, Bounds, PathBuilder, Pixels, Point, Window, fill, linear_color_stop,
    linear_gradient, point, px, quad, size,
};
use strata_core::scan::LAYER_COUNT;

use crate::palette::{Color, DARK, Palette};

/// How far the fault drops the right side of the ground.
const FAULT_DROP: f32 = 20.0;
const STEP: f32 = 14.0;
/// Seconds of history on the vitals screen.
pub const HISTORY: usize = 60;

thread_local! {
    /// Added to every x while a screen is sliding sideways.
    static SHIFT: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

pub fn shifted(x: f32, paint: impl FnOnce()) {
    SHIFT.set(x);
    paint();
    SHIFT.set(0.0);
}

fn at(x: f32, y: f32) -> Point<Pixels> {
    point(px(x + SHIFT.get()), px(y))
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(at(x, y), size(px(w), px(h)))
}

/// Repeatable noise in 0..1.
fn hash(seed: u32) -> f32 {
    let mut value = seed.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    value ^= value >> 15;
    value = value.wrapping_mul(0x85eb_ca6b);
    value ^= value >> 13;
    (value & 0xffff) as f32 / 65535.0
}

/// The shape of the ground. The window uses it to paint, to place labels and to hit-test.
#[derive(Clone, Debug, Default)]
pub struct Ground {
    pub width: f32,
    pub height: f32,
    /// Boundary depths: the surface, then the bottom of each layer.
    pub edges: [f32; LAYER_COUNT + 1],
}

impl Ground {
    fn fold(&self, x: f32) -> f32 {
        9.0 * (x * 0.0046 + 0.9).sin() + 5.0 * (x * 0.0103 + 2.2).sin()
    }

    fn fault_x(&self, y: f32) -> f32 {
        self.width * 0.46 + (y - self.edges[0]) * 0.34
    }

    /// Height of a boundary, on one side of the fault.
    fn edge(&self, ix: usize, x: f32, right: bool) -> f32 {
        let ripple = |ix: usize| {
            let phase = ix as f32 * 2.17;
            3.2 * (x * 0.021 + phase).sin() + 1.8 * (x * 0.047 + phase * 1.7).sin()
        };
        // A layer that thins out takes on the shape of the edge above it, so edges never cross.
        let ix = ix.min(LAYER_COUNT);
        let mut wave = ripple(0);
        for layer in 1..=ix {
            let thickness = self.edges[layer] - self.edges[layer - 1];
            wave += (ripple(layer) - wave) * (thickness / 30.0).clamp(0.0, 1.0);
        }
        self.edges[ix] + self.fold(x) + wave + if right { FAULT_DROP } else { 0.0 }
    }

    pub fn surface(&self, x: f32) -> f32 {
        self.edge(0, x, x > self.fault_x(self.edges[0]))
    }

    /// The layer under a point: `None` in the sky, `LAYER_COUNT` in the bedrock.
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let right = x > self.fault_x(y);
        if y < self.edge(0, x, right) {
            return None;
        }
        (1..=LAYER_COUNT)
            .find(|&ix| self.edges[ix] - self.edges[ix - 1] > 1.0 && y < self.edge(ix, x, right))
            .map(|ix| ix - 1)
            .or(Some(LAYER_COUNT))
    }

    /// Middle of a layer near the left border, where its label goes.
    pub fn label_y(&self, layer: usize) -> f32 {
        let x = 130.0;
        let bottom = if layer < LAYER_COUNT {
            self.edge(layer + 1, x, false)
        } else {
            self.height
        };
        (self.edge(layer.min(LAYER_COUNT), x, false) + bottom) / 2.0
    }

    pub fn thickness(&self, layer: usize) -> f32 {
        if layer < LAYER_COUNT {
            self.edges[layer + 1] - self.edges[layer]
        } else {
            self.height - self.edges[LAYER_COUNT]
        }
    }

    /// Outline of a layer on one side of the fault, between `from` and `to`.
    fn outline(&self, layer: usize, right: bool, from: f32, to: f32) -> Option<gpui::Path> {
        let shift = if right { FAULT_DROP } else { 0.0 };
        let top_fault = self.fault_x(self.edges[layer] + shift);
        let bottom_y = if layer < LAYER_COUNT {
            self.edges[layer + 1]
        } else {
            self.height + 60.0
        };
        let bottom_fault = self.fault_x(bottom_y + shift);
        // The right end leans like the fault, unless it is the border of the window.
        let lean = if to < self.width {
            (bottom_y - self.edges[layer]) * 0.34
        } else {
            0.0
        };
        let span = |fault: f32, to: f32| {
            if right {
                (fault.max(from), to)
            } else {
                (from, fault.min(to))
            }
        };
        let (top, bottom) = (span(top_fault, to), span(bottom_fault, to + lean));
        if top.1 <= top.0 && bottom.1 <= bottom.0 {
            return None;
        }
        let depth = |x: f32| {
            if layer < LAYER_COUNT {
                self.edge(layer + 1, x, right)
            } else {
                self.height + 60.0
            }
        };
        let mut path = PathBuilder::fill();
        let (start, end) = (top.0.min(top.1), top.1.max(top.0));
        path.move_to(at(start, self.edge(layer, start, right)));
        let mut x = start + STEP;
        while x < end {
            path.line_to(at(x, self.edge(layer, x, right)));
            x += STEP;
        }
        path.line_to(at(end, self.edge(layer, end, right)));
        let (start, end) = (bottom.0.min(bottom.1), bottom.1.max(bottom.0));
        path.line_to(at(end, depth(end)));
        let mut x = end - STEP;
        while x > start {
            path.line_to(at(x, depth(x)));
            x -= STEP;
        }
        path.line_to(at(start, depth(start)));
        path.close();
        path.build().ok()
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Band {
    /// Share of the layer that is ticked, as painted.
    pub ticked: f32,
    pub hover: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Grain {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub size: f32,
    pub layer: u8,
    /// Falling grains land on the ground. Rising ones fade into the sky.
    pub rising: bool,
    pub life: f32,
}

#[derive(Clone)]
pub struct Sky {
    pub width: f32,
    pub horizon: f32,
    pub sun_x: f32,
    pub sun_y: f32,
}

pub const SUN_Y: f32 = 104.0;

pub fn paint_sky(window: &mut Window, sky: &Sky, colors: &Palette, pan: f32) {
    let (w, h) = (sky.width, sky.horizon + 60.0);
    window.paint_quad(fill(
        rect(0.0, 0.0, w, h),
        linear_gradient(
            180.0,
            linear_color_stop(colors.sky_top, 0.0),
            linear_color_stop(colors.sky_low, 1.0),
        ),
    ));

    if colors.night > 0.02 {
        for ix in 0..90 {
            let x = hash(ix * 3 + 1) * (w + 80.0) - pan * 40.0;
            let y = hash(ix * 3 + 2).powf(1.4) * (h - 60.0);
            if x < 520.0 && y > 56.0 && y < 262.0 {
                continue;
            }
            let dot = 1.0 + (hash(ix * 3 + 3) * 2.4).floor();
            let alpha = (0.25 + 0.6 * hash(ix * 7)) * colors.night;
            window.paint_quad(
                fill(rect(x, y, dot, dot), colors.ink.alpha(alpha)).corner_radii(px(dot / 2.0)),
            );
        }
    }
    paint_sun(window, sky.sun_x, sky.sun_y, colors);

    for (ix, (lift, reach)) in [(74.0, 0.0052), (40.0, 0.0081)].into_iter().enumerate() {
        let drift = pan * (40.0 + ix as f32 * 60.0);
        // Down to where the lowest ground can start, since each screen has its own horizon.
        let foot = h + 260.0;
        let mut path = PathBuilder::fill();
        path.move_to(at(0.0, foot));
        let mut x = 0.0;
        while x <= w + STEP {
            let u = (x + drift) * reach + ix as f32 * 1.9;
            let y = sky.horizon - lift + 22.0 * u.sin() + 11.0 * (u * 2.3).sin();
            path.line_to(at(x, y));
            x += STEP;
        }
        path.line_to(at(w, foot));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, colors.hills[ix].alpha(1.0));
        }
    }
}

/// The sun sets behind the button's edge as the moon's shadow slides over it.
fn paint_sun(window: &mut Window, x: f32, y: f32, colors: &Palette) {
    let night = colors.night;
    let disc = Color::hex(0xFFF3B8).mix(Color::hex(0xE4EDE8), night);
    for (radius, alpha) in [(46.0, 0.10), (36.0, 0.16)] {
        let alpha = alpha * (1.6 - night);
        window.paint_quad(
            fill(
                rect(x - radius, y - radius, radius * 2.0, radius * 2.0),
                disc.alpha(alpha),
            )
            .corner_radii(px(radius)),
        );
    }
    let r = 24.0;
    // A crescent: the disc, minus a bite that moves in from the upper right.
    let mut path = PathBuilder::fill();
    let bite = 46.0 - 33.0 * night;
    if night < 0.05 {
        path.move_to(at(x + r, y));
        path.arc_to(point(px(r), px(r)), px(0.0), false, true, at(x - r, y));
        path.arc_to(point(px(r), px(r)), px(0.0), false, true, at(x + r, y));
    } else {
        // Where two circles of radius r meet, with centres `bite` apart along the diagonal.
        let along = bite / 2.0;
        let across = (r * r - along * along).max(0.0).sqrt();
        let (ux, uy) = (0.7071, -0.7071);
        let first = at(x + ux * along - uy * across, y + uy * along + ux * across);
        let second = at(x + ux * along + uy * across, y + uy * along - ux * across);
        path.move_to(first);
        path.arc_to(point(px(r), px(r)), px(0.0), true, true, second);
        path.arc_to(point(px(r), px(r)), px(0.0), false, false, first);
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, disc.alpha(1.0));
    }
}

#[derive(Clone)]
pub struct DiskScene {
    pub ground: Ground,
    pub bands: [Band; LAYER_COUNT + 1],
    /// Width of ground that the side panel leaves visible.
    pub visible: f32,
    /// Where each layer's label ends.
    pub labels: [f32; LAYER_COUNT],
    pub rig_x: f32,
    pub drill_y: f32,
    pub turning: f32,
    pub grains: Vec<Grain>,
}

pub fn paint_disk(window: &mut Window, scene: &DiskScene, colors: &Palette) {
    let ground = &scene.ground;
    // Rock behind everything, so no sky shines through the seams.
    let mut body = PathBuilder::fill();
    body.move_to(at(0.0, ground.height));
    let mut x = 0.0;
    while x < ground.width + STEP {
        body.line_to(at(x, ground.surface(x) + 1.0));
        x += STEP / 2.0;
    }
    body.line_to(at(ground.width + STEP, ground.height));
    body.close();
    if let Ok(path) = body.build() {
        window.paint_path(path, colors.rock.alpha(1.0));
    }
    for layer in 0..=LAYER_COUNT {
        if layer < LAYER_COUNT && ground.thickness(layer) < 0.8 {
            continue;
        }
        let band = scene.bands[layer];
        let base = if layer < LAYER_COUNT {
            colors.buried(layer)
        } else {
            colors.rock
        };
        let base = base.mix(colors.on_rock, band.hover * 0.10);
        for right in [false, true] {
            if let Some(path) = ground.outline(layer, right, 0.0, ground.width) {
                window.paint_path(path, base.alpha(1.0));
            }
        }
        if layer < LAYER_COUNT && band.ticked > 0.004 {
            let cut = scene.visible * band.ticked;
            let bright = colors.layers[layer].mix(Color(1.0, 1.0, 1.0), band.hover * 0.22);
            for right in [false, true] {
                if let Some(path) = ground.outline(layer, right, 0.0, cut) {
                    window.paint_path(path, bright.alpha(1.0));
                }
            }
        }
        if layer < LAYER_COUNT {
            let cut = scene.visible * band.ticked;
            paint_texture(window, ground, layer, cut, scene.labels[layer], colors);
        } else {
            paint_basement(window, ground, colors);
        }
    }

    // Topsoil and the fault line.
    let mut soil = PathBuilder::stroke(px(3.0));
    let fault = ground.fault_x(ground.edges[0]);
    let mut x = 0.0;
    soil.move_to(at(0.0, ground.edge(0, 0.0, false)));
    while x < ground.width + STEP {
        let next = x + STEP;
        if x < fault && next >= fault {
            soil.line_to(at(fault, ground.edge(0, fault, false)));
            soil.line_to(at(fault + 6.0, ground.edge(0, fault + 6.0, true)));
        } else if next < fault || x > fault + 6.0 {
            soil.line_to(at(next, ground.edge(0, next, next > fault)));
        }
        x = next;
    }
    if let Ok(path) = soil.build() {
        window.paint_path(path, colors.rock.alpha(1.0));
    }
    let mut crack = PathBuilder::stroke(px(1.5));
    crack.move_to(at(fault, ground.edge(0, fault, false)));
    let foot = ground.height + 20.0;
    crack.line_to(at(ground.fault_x(foot), foot));
    if let Ok(path) = crack.build() {
        window.paint_path(path, colors.rock.alpha(0.8));
    }

    paint_rig(window, scene, colors);
    for grain in &scene.grains {
        let color = colors.layers[grain.layer as usize % LAYER_COUNT];
        let alpha = if grain.rising {
            (grain.life * 1.6).min(1.0)
        } else {
            1.0
        };
        window.paint_quad(
            fill(
                rect(grain.x, grain.y, grain.size, grain.size),
                color.alpha(alpha),
            )
            .corner_radii(px(grain.size * 0.3)),
        );
    }
}

/// Each layer carries the pattern geologists draw for its rock.
fn paint_texture(
    window: &mut Window,
    ground: &Ground,
    layer: usize,
    cut: f32,
    // The label ends here. No mark runs through its text.
    clear_to: f32,
    colors: &Palette,
) {
    let label = ground.label_y(layer);
    if ground.thickness(layer) < 16.0 {
        return;
    }
    let (dx, dy) = [
        (26.0, 13.0),
        (15.0, 8.5),
        (44.0, 13.0),
        (30.0, 9.0),
        (0.0, 0.0),
        (22.0, 13.0),
        (58.0, 24.0),
    ][layer];
    if layer == 4 {
        return paint_hatch(window, ground, layer, colors);
    }
    let from = ground.edges[layer] - 20.0;
    let to = ground.edges[layer + 1] + FAULT_DROP + 20.0;
    let mut row = 0;
    let mut y = (from / dy).floor() * dy;
    while y < to {
        let stagger = if row % 2 == 0 { 0.0 } else { dx / 2.0 };
        let mut x = stagger - dx;
        let mut column = 0u32;
        while x < ground.width {
            let seed = (row as u32) << 12 ^ column ^ (layer as u32) << 24;
            let (r1, r2) = (hash(seed), hash(seed ^ 0xABCD));
            let bright = x < cut;
            let tone = if bright {
                DARK.alpha(0.24)
            } else {
                colors.layers[layer].alpha(0.30)
            };
            // A mark is painted only when all of it is inside the layer.
            let fits = |x: f32, y: f32, w: f32, h: f32| {
                let right = x > ground.fault_x(y);
                x + w > 0.0
                    && !(x < clear_to && x + w > 24.0 && (y + h / 2.0 - label).abs() < 14.0)
                    && right == (x + w > ground.fault_x(y + h))
                    && [x, x + w].iter().all(|&x| {
                        y > ground.edge(layer, x, right) + 2.0
                            && y + h < ground.edge(layer + 1, x, right) - 2.0
                    })
            };
            let mut mark = |x: f32, y: f32, w: f32, h: f32, radius: f32| {
                if fits(x, y, w, h) {
                    window.paint_quad(fill(rect(x, y, w, h), tone).corner_radii(px(radius)));
                }
            };
            match layer {
                // Loose rubble.
                0 => {
                    let s = 3.0 + r1 * 6.0;
                    mark(x + r2 * 14.0, y + r1 * 4.0, s * 1.4, s, s * 0.45);
                }
                // Sand.
                1 => mark(x + r1 * 5.0, y + r2 * 3.0, 2.0, 2.0, 1.0),
                // Limestone blocks.
                2 => {
                    mark(x, y, dx, 1.2, 0.0);
                    mark(x, y, 1.2, dy, 0.0);
                }
                // Shale.
                3 => mark(x + r1 * 8.0, y, 11.0 + r2 * 8.0, 1.6, 0.8),
                // Crystals.
                5 => {
                    mark(x, y + 3.0, 7.0, 1.5, 0.0);
                    mark(x + 2.75, y + 0.25, 1.5, 7.0, 0.0);
                }
                // Boulders.
                _ => {
                    let s = 9.0 + r1 * 11.0;
                    let x = x + r2 * 22.0;
                    if fits(x, y, s, s) {
                        window.paint_quad(quad(
                            rect(x, y, s, s),
                            px(s / 2.0),
                            gpui::transparent_black(),
                            px(1.5),
                            tone,
                            BorderStyle::Solid,
                        ));
                    }
                }
            }
            x += dx;
            column += 1;
        }
        y += dy;
        row += 1;
    }
}

/// Diagonal hatching marks the layer that Strata may not touch.
fn paint_hatch(window: &mut Window, ground: &Ground, layer: usize, colors: &Palette) {
    for right in [false, true] {
        if let Some(path) = ground.outline(layer, right, 0.0, ground.width) {
            window.paint_path(
                path,
                gpui::pattern_slash(colors.layers[layer].alpha(0.34), 1.6, 9.0),
            );
        }
    }
}

fn paint_basement(window: &mut Window, ground: &Ground, colors: &Palette) {
    let top = ground.edges[LAYER_COUNT];
    for ix in 0..70u32 {
        let x = hash(ix * 5 + 11) * ground.width;
        let y = top + 34.0 + hash(ix * 5 + 12) * (ground.height - top);
        let length = 5.0 + hash(ix * 5 + 13) * 16.0;
        if x < 260.0 {
            continue;
        }
        window.paint_quad(fill(rect(x, y, length, 1.4), colors.on_rock.alpha(0.10)));
    }
    // An ammonite, for whoever looks closely.
    let (cx, cy) = (ground.width * 0.40, ground.height - 30.0);
    if cy - 26.0 > top + 24.0 {
        let mut shell = PathBuilder::stroke(px(1.6));
        for ix in 0..=54 {
            let turn = ix as f32 * 0.35;
            let r = 1.2 * (turn * 0.158).exp();
            let to = at(cx + r * turn.cos(), cy + r * turn.sin());
            if ix == 0 {
                shell.move_to(to)
            } else {
                shell.line_to(to)
            }
        }
        if let Ok(path) = shell.build() {
            window.paint_path(path, colors.on_rock.alpha(0.26));
        }
    }
}

/// A drilling rig marks the layer in focus. Its pipe carries the dust out during a cleanup.
fn paint_rig(window: &mut Window, scene: &DiskScene, colors: &Palette) {
    let x = scene.rig_x;
    let foot = scene.ground.surface(x);
    let steel = colors.rock.mix(colors.on_rock, colors.night * 0.45);
    let depth = scene.drill_y.max(foot + 4.0);

    window.paint_quad(fill(
        rect(x - 3.5, foot - 56.0, 7.0, depth - foot + 56.0),
        steel,
    ));
    // Joints slide along the pipe while it turns.
    let gap = 22.0;
    let mut y = foot - 52.0 + scene.turning.rem_euclid(gap);
    while y < depth - 4.0 {
        window.paint_quad(fill(rect(x - 3.5, y, 7.0, 2.0), colors.on_rock.alpha(0.55)));
        y += gap;
    }
    let mut bit = PathBuilder::fill();
    bit.move_to(at(x - 8.0, depth - 3.0));
    bit.line_to(at(x + 8.0, depth - 3.0));
    bit.line_to(at(x, depth + 11.0));
    bit.close();
    if let Ok(path) = bit.build() {
        window.paint_path(path, colors.on_rock.alpha(1.0));
    }

    let height = 78.0;
    let mut tower = PathBuilder::stroke(px(2.0));
    for side in [-1.0, 1.0] {
        tower.move_to(at(x + side * 20.0, foot + 2.0));
        tower.line_to(at(x + side * 4.0, foot - height));
    }
    let half = |level: f32| 20.0 - 16.0 * level;
    for step in 0..4 {
        let (low, high) = (step as f32 / 4.0, (step + 1) as f32 / 4.0);
        let flip = if step % 2 == 0 { 1.0 } else { -1.0 };
        tower.move_to(at(x - flip * half(low), foot - height * low));
        tower.line_to(at(x + flip * half(high), foot - height * high));
        tower.move_to(at(x - half(high), foot - height * high));
        tower.line_to(at(x + half(high), foot - height * high));
    }
    if let Ok(path) = tower.build() {
        window.paint_path(path, steel.alpha(1.0));
    }
    window.paint_quad(fill(rect(x - 7.0, foot - height - 5.0, 14.0, 6.0), steel));
    // The site hut, with a light on at night.
    let hut = x + 34.0;
    let floor = scene.ground.surface(hut + 14.0) + 3.0;
    window.paint_quad(fill(rect(hut, floor - 21.0, 30.0, 21.0), steel));
    window.paint_quad(fill(rect(hut - 3.0, floor - 24.0, 36.0, 4.0), steel));
    let lamp = colors.sky_low.mix(colors.glow, colors.night);
    window.paint_quad(fill(rect(hut + 6.0, floor - 15.0, 8.0, 7.0), lamp));
}

#[derive(Clone, Default)]
pub struct VitalsScene {
    pub width: f32,
    pub height: f32,
    /// Oldest first. One entry a second.
    pub cores: Vec<Vec<f32>>,
    pub memory: Vec<f32>,
    pub cached: Vec<f32>,
    pub gpu: Option<Vec<f32>>,
    /// Seconds from the left border to the right one.
    pub span: f32,
    /// How far the newest sample has slid into view, 0 to 1.
    pub slide: f32,
    pub clock: f32,
    /// How hard it rains and how much rises: downloads and uploads, 0 to 1.
    pub rain: f32,
    pub mist: f32,
    /// 1 when the screen is in place. The weather is gone before it leaves.
    pub settled: f32,
}

/// Depths that the landscape and the labels share.
#[derive(Clone, Copy)]
pub struct VitalsLayout {
    pub ridge_top: f32,
    pub ridge_foot: f32,
    pub lake: (f32, f32),
    pub chamber: (f32, f32),
}

impl VitalsLayout {
    /// Without a GPU to show, the groundwater gets its room.
    pub fn new(height: f32, gpu: bool) -> Self {
        let foot = (height * 0.55).max(372.0);
        let strip = 50.0;
        let axis = 30.0;
        let room = height - foot - strip * 2.0 - axis - 8.0;
        let lake = foot + 8.0 + strip;
        let water = if gpu { room * 0.5 } else { room };
        let chamber = lake + water + strip;
        VitalsLayout {
            ridge_top: 268.0,
            ridge_foot: foot,
            lake: (lake, lake + water),
            chamber: (chamber, chamber + room - water),
        }
    }
}

pub fn paint_vitals(window: &mut Window, scene: &VitalsScene, colors: &Palette) {
    let layout = VitalsLayout::new(scene.height, scene.gpu.is_some());
    let (w, h) = (scene.width, scene.height);
    let dx = w / scene.span;
    // `now` is at the right border. The newest sample slides in from beyond it.
    let start = |len: usize| scene.span + 2.0 - len as f32 - scene.slide;

    paint_weather(window, scene, layout.ridge_top + 40.0, colors);

    // One ridge per core, the first at the back.
    let count = scene.cores.len().max(1);
    let depth = layout.ridge_foot - layout.ridge_top;
    let room = (depth * 0.30).min(70.0);
    for (ix, history) in scene.cores.iter().enumerate() {
        let near = if count > 1 {
            ix as f32 / (count - 1) as f32
        } else {
            1.0
        };
        let base = layout.ridge_top + room * 0.6 + (depth - room * 0.6) * near;
        let peak = room * (0.9 + 0.5 * near);
        let rock = colors.hills[0]
            .mix(colors.hills[1], (near * 2.0).min(1.0))
            .mix(colors.rock, ((near - 0.15) / 0.85).max(0.0).powf(0.8));
        // The hills are scenery. The coloured part on top of them is the load.
        let hill = |x: f32| {
            let u = x * 0.0085 + ix as f32 * 1.7;
            base - (3.0 + 5.0 * (1.0 - near)) * (u.sin() + 0.6 * (u * 2.3 + 1.0).sin())
        };
        let mut land = Vec::with_capacity(64);
        let mut x = -STEP;
        while x < w + STEP * 2.0 {
            land.push((x, hill(x)));
            x += STEP;
        }
        let mut line: Vec<(f32, f32)> = history
            .iter()
            .enumerate()
            .map(|(ix, load)| {
                let x = (ix as f32 + start(history.len())) * dx;
                (x, hill(x) - load * peak)
            })
            .collect();
        if let Some(&(x, _)) = line.first() {
            // The land rises to the first reading.
            line.insert(0, (x - dx, hill(x - dx)));
        }
        let foot = if ix + 1 == count { h } else { base + room };
        // Tinted by height, like the relief on a map: the higher the load, the hotter.
        let highest = history.iter().copied().fold(0.0, f32::max).max(0.02);
        let summit = line.iter().map(|point| point.1).fold(base, f32::min);
        let valley = ((base + 6.0 - summit) / (foot - summit).max(1.0)).clamp(0.02, 1.0);
        let tint = linear_gradient(
            180.0,
            linear_color_stop(colors.heat(highest).mix(rock, 0.12), 0.0),
            linear_color_stop(colors.heat(0.0).mix(rock, 0.62), valley),
        );
        paint_area(window, &line, foot, tint);
        paint_area(window, &land, foot, rock.alpha(1.0).into());
        paint_line(
            window,
            &line,
            1.4,
            rock.mix(colors.paper, 0.72 - 0.5 * colors.night),
        );
    }

    window.paint_quad(fill(rect(0.0, layout.ridge_foot + 6.0, w, h), colors.rock));
    let hollow = colors.rock.mix(Color(0.0, 0.0, 0.0), 0.45);
    let ripple = |x: f32, size: f32| {
        size * ((x * 0.035 + scene.clock * 1.7).sin() + 0.6 * (x * 0.061 - scene.clock * 1.1).sin())
    };
    let area = |values: &[f32], bounds: (f32, f32), size: f32| -> Vec<(f32, f32)> {
        let first = start(values.len()) * dx;
        let rise = [(first - dx, bounds.1)];
        let line = values.iter().enumerate().map(|(ix, value)| {
            let x = (ix as f32 + start(values.len())) * dx;
            let wave = if *value > 0.01 { ripple(x, size) } else { 0.0 };
            (x, bounds.1 - value * (bounds.1 - bounds.0) + wave)
        });
        rise.into_iter().chain(line).collect()
    };

    paint_cave(window, w, layout.lake, hollow, 0.3);
    let cached = area(&scene.cached, layout.lake, 1.1);
    paint_area(
        window,
        &cached,
        layout.lake.1,
        colors.shallow.alpha(0.42).into(),
    );
    let water = area(&scene.memory, layout.lake, 1.3);
    paint_area(
        window,
        &water,
        layout.lake.1,
        linear_gradient(
            180.0,
            linear_color_stop(colors.water, 0.0),
            linear_color_stop(colors.water.mix(colors.rock, 0.5), 1.0),
        ),
    );
    paint_line(window, &water, 2.0, colors.shallow);
    paint_scale(window, w, layout.lake, colors);
    paint_cave(window, w, (layout.lake.1, layout.lake.1), colors.rock, 0.3);

    if let Some(gpu) = &scene.gpu {
        paint_cave(window, w, layout.chamber, hollow, 1.9);
        let magma = area(gpu, layout.chamber, 1.8);
        // Heat haze above the melt.
        for (lift, alpha) in [(16.0, 0.10), (8.0, 0.16)] {
            let haze: Vec<(f32, f32)> = magma
                .iter()
                .map(|(x, y)| (*x, (y - lift).max(layout.chamber.0)))
                .collect();
            paint_area(
                window,
                &haze,
                layout.chamber.1,
                colors.magma.alpha(alpha).into(),
            );
        }
        paint_area(
            window,
            &magma,
            layout.chamber.1,
            linear_gradient(
                180.0,
                linear_color_stop(colors.magma.mix(colors.glow, 0.35), 0.0),
                linear_color_stop(colors.magma.mix(colors.rock, 0.55), 1.0),
            ),
        );
        paint_line(window, &magma, 2.5, colors.glow);
        paint_scale(window, w, layout.chamber, colors);
        paint_cave(
            window,
            w,
            (layout.chamber.1, layout.chamber.1),
            colors.rock,
            1.9,
        );
    }

    for part in 0..=4 {
        let x = (w - 1.0) * part as f32 / 4.0;
        window.paint_quad(fill(
            rect(x, layout.chamber.1 + 8.0, 1.0, 5.0),
            colors.on_rock.alpha(0.5),
        ));
    }
}

/// Plain ground from the horizon down, for a screen that puts something else on it.
pub fn paint_floor(window: &mut Window, w: f32, h: f32, horizon: f32, colors: &Palette) {
    let mut ground = PathBuilder::fill();
    ground.move_to(at(0.0, h));
    let mut x = 0.0;
    while x <= w + STEP {
        ground.line_to(at(x, horizon + 4.0 * (x * 0.0066 + 1.1).sin() + 2.0 * (x * 0.017).sin()));
        x += STEP;
    }
    ground.line_to(at(w + STEP, h));
    ground.close();
    if let Ok(path) = ground.build() {
        window.paint_path(path, colors.rock.alpha(1.0));
    }
}

/// While the folders are measured: waves that go down from a truck, as in a seismic survey.
pub fn paint_survey(window: &mut Window, w: f32, h: f32, horizon: f32, clock: f32, colors: &Palette) {
    let from = (w * 0.5, horizon);
    let reach = (w * 0.5).hypot(h - horizon);
    for bed in 0..LAYER_COUNT {
        let y = horizon + 40.0 + bed as f32 * (h - horizon - 40.0) / LAYER_COUNT as f32;
        let line: Vec<(f32, f32)> = (0..=(w / 60.0) as usize + 1)
            .map(|ix| ix as f32 * 60.0)
            .map(|x| (x, y + 9.0 * (x * 0.006 + bed as f32 * 1.7).sin()))
            .collect();
        paint_line(window, &line, 9.0, colors.rock.mix(colors.layers[bed], 0.16));
    }
    for wave in 0..5 {
        let part = (clock * 0.22 + wave as f32 / 5.0).fract();
        let r = 20.0 + part * reach;
        let mut arc = PathBuilder::stroke(px(2.0));
        for step in 0..=40 {
            let angle = std::f32::consts::PI * (0.04 + 0.92 * step as f32 / 40.0);
            let to = at(from.0 + r * angle.cos(), from.1 + r * angle.sin());
            if step == 0 { arc.move_to(to) } else { arc.line_to(to) }
        }
        if let Ok(path) = arc.build() {
            let fade = (1.0 - part) * (part * 12.0).min(1.0) * 0.8;
            window.paint_path(path, colors.glow.alpha(fade));
        }
    }
    let steel = colors.rock.mix(colors.on_rock, colors.night * 0.45);
    let (x, y) = (from.0, horizon - 3.0);
    window.paint_quad(fill(rect(x - 24.0, y - 16.0, 34.0, 11.0), steel).corner_radii(px(2.0)));
    window.paint_quad(fill(rect(x + 12.0, y - 20.0, 13.0, 15.0), steel).corner_radii(px(3.0)));
    for wheel in [-16.0, 2.0, 18.0] {
        window.paint_quad(fill(rect(x + wheel - 4.0, y - 7.0, 8.0, 8.0), steel).corner_radii(px(4.0)));
    }
}

/// The network is the weather: rain comes down, mist goes up.
fn paint_weather(window: &mut Window, scene: &VitalsScene, foot: f32, colors: &Palette) {
    // A narrow window has no sky to spare beside the figures.
    let size = scene.settled;
    if scene.width < 720.0 || size < 0.02 {
        return;
    }
    let middle = scene.width * 0.735;
    let base = 128.0;
    let cloud = colors.hills[0].mix(colors.paper, 0.45 - 0.40 * colors.night);
    let cloud = cloud.mix(colors.hills[1], scene.rain * 0.6);
    if scene.rain > 0.01 {
        let drops = (6.0 + scene.rain * 60.0) as u32;
        for drop in 0..drops {
            let speed = 150.0 + 90.0 * hash(drop * 3 + 2);
            let way = foot - base;
            let fallen = (hash(drop * 3 + 1) * way + scene.clock * speed).rem_euclid(way);
            let x = middle - 52.0 + hash(drop * 3) * 104.0 - fallen * 0.10;
            let long = 7.0 + 9.0 * scene.rain;
            let fade = (fallen / 20.0).min(1.0) * 0.75 * size;
            window.paint_quad(fill(rect(x, base + fallen, 1.5, long), colors.water.alpha(fade)));
        }
    }
    if scene.mist > 0.01 {
        for wisp in 0..(2.0 + scene.mist * 12.0) as u32 {
            let way = foot - 40.0 - base;
            let risen = (hash(wisp * 5 + 1) * way + scene.clock * (22.0 + 16.0 * hash(wisp * 5 + 2)))
                .rem_euclid(way);
            let x = middle + 66.0 + hash(wisp * 5) * 56.0 + 5.0 * (risen * 0.07 + wisp as f32).sin();
            let fade = (risen / way * (1.0 - risen / way) * 4.0) * 0.55 * size;
            window.paint_quad(
                fill(rect(x, foot - 40.0 - risen, 4.0, 4.0), colors.ink.alpha(fade)).corner_radii(px(2.0)),
            );
        }
    }
    let drift = 3.0 * (scene.clock * 0.25).sin();
    for (dx, dy, r) in [(-34.0, -10.0, 19.0), (-6.0, -20.0, 27.0), (28.0, -11.0, 21.0)] {
        let (dx, dy, r) = (dx * size, dy * size, r * size);
        let (x, y) = (middle + dx + drift - r, base + dy - r);
        window.paint_quad(fill(rect(x, y, r * 2.0, r * 2.0), cloud).corner_radii(px(r)));
    }
    window.paint_quad(
        fill(rect(middle - 56.0 * size + drift, base - 17.0 * size, 112.0 * size, 24.0 * size), cloud)
            .corner_radii(px(12.0 * size)),
    );
}

/// A hollow in the rock. With no height it repaints the uneven floor over what is above it.
fn paint_cave(window: &mut Window, w: f32, (top, bottom): (f32, f32), color: Color, seed: f32) {
    let wall =
        |x: f32, phase: f32| 2.4 * (x * 0.013 + phase).sin() + 1.4 * (x * 0.041 + phase).sin();
    let floor = |x: f32| bottom + wall(x, seed + 2.0);
    let mut path = PathBuilder::fill();
    let mut x = 0.0;
    path.move_to(at(0.0, floor(0.0)));
    if top == bottom {
        while x < w + STEP {
            path.line_to(at(x, floor(x)));
            x += STEP;
        }
        path.line_to(at(w, bottom + 8.0));
        path.line_to(at(0.0, bottom + 8.0));
    } else {
        while x < w + STEP {
            path.line_to(at(x, top - 3.0 + wall(x, seed)));
            x += STEP;
        }
        path.line_to(at(w, bottom + 6.0));
        path.line_to(at(0.0, bottom + 6.0));
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color.alpha(1.0));
    }
}

fn paint_scale(window: &mut Window, w: f32, (top, bottom): (f32, f32), colors: &Palette) {
    let middle = (top + bottom) / 2.0;
    let mut x = 0.0;
    while x < w {
        window.paint_quad(fill(rect(x, middle, 4.0, 1.0), colors.on_rock.alpha(0.20)));
        x += 12.0;
    }
}

/// Smooth, and never above or below the samples it joins.
fn curve(path: &mut PathBuilder, line: &[(f32, f32)]) {
    for pair in line.windows(2) {
        let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
        let middle = (x0 + x1) / 2.0;
        path.cubic_bezier_to(at(x1, y1), at(middle, y0), at(middle, y1));
    }
}

fn paint_area(window: &mut Window, line: &[(f32, f32)], foot: f32, color: Background) {
    let (Some(first), Some(last)) = (line.first(), line.last()) else {
        return;
    };
    let mut path = PathBuilder::fill();
    path.move_to(at(first.0, foot));
    path.line_to(at(first.0, first.1));
    curve(&mut path, line);
    path.line_to(at(last.0, foot));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn paint_line(window: &mut Window, line: &[(f32, f32)], width: f32, color: Color) {
    let Some(first) = line.first() else {
        return;
    };
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(at(first.0, first.1));
    curve(&mut path, line);
    if let Ok(path) = path.build() {
        window.paint_path(path, color.alpha(1.0));
    }
}

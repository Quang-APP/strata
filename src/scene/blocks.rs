//! The disk map: every folder a slab of rock, as large as the space it takes.

use gpui::{App, ContentMask, Font, FontWeight, PathBuilder, SharedString, TextAlign, TextRun, Window, fill, font, px};
use strata_core::map::{Area, Map, lay_out};

use super::{at, rect};
use crate::{
    format,
    palette::{Color, DARK, Palette},
    widgets::TEXT,
};

const HEADER: f32 = 24.0;

#[derive(Clone, Debug)]
pub struct Block {
    /// `None` stands for everything too small to have a block of its own.
    pub node: Option<usize>,
    pub area: Area,
    pub name: SharedString,
    pub size: SharedString,
    pub is_dir: bool,
    pub hue: usize,
    /// 0 for what is in the folder shown, 1 for what is inside that.
    pub depth: usize,
    place: usize,
    /// It holds other blocks, so its name goes in a strip on top.
    header: bool,
}

/// Two levels of the map at once: the folder's own blocks, and what is in the larger ones.
pub fn blocks(map: &Map, folder: usize, area: Area) -> Vec<Block> {
    let mut out = Vec::new();
    for (hue, (node, area)) in placed(map, folder, area).into_iter().enumerate() {
        let inner = Area {
            x: area.x + 3.0,
            y: area.y + HEADER,
            w: area.w - 6.0,
            h: area.h - HEADER - 3.0,
        };
        let header = node.is_some_and(|node| map.nodes[node].is_dir && map.nodes[node].count > 0)
            && inner.w > 74.0
            && inner.h > 34.0;
        out.push(block(map, folder, node, area, hue, 0, hue, header));
        if let (true, Some(node)) = (header, node) {
            for (place, (child, area)) in placed(map, node, inner).into_iter().enumerate() {
                out.push(block(map, node, child, area, hue, 1, place, false));
            }
        }
    }
    out
}

fn placed(map: &Map, folder: usize, area: Area) -> Vec<(Option<usize>, Area)> {
    let node = &map.nodes[folder];
    let mut sizes: Vec<(Option<usize>, u64)> = map
        .children(folder)
        .iter()
        .enumerate()
        .map(|(ix, child)| (Some(node.first as usize + ix), child.size))
        .collect();
    // What would be smaller than a few pixels joins the rest.
    let least = (node.size as f64 / f64::from((area.w * area.h).max(1.0)) * 60.0) as u64;
    let kept = sizes.iter().take(160).take_while(|(_, size)| *size >= least).count();
    let rest = node.rest + sizes[kept..].iter().map(|(_, size)| size).sum::<u64>();
    sizes.truncate(kept);
    if rest > least {
        let at = sizes.partition_point(|(_, size)| *size >= rest);
        sizes.insert(at, (None, rest));
    }
    let areas = lay_out(&sizes.iter().map(|(_, size)| *size).collect::<Vec<_>>(), area);
    sizes.into_iter().map(|(node, _)| node).zip(areas).filter(|(_, area)| area.w > 2.0 && area.h > 2.0).collect()
}

#[allow(clippy::too_many_arguments)]
fn block(
    map: &Map,
    folder: usize,
    node: Option<usize>,
    area: Area,
    hue: usize,
    depth: usize,
    place: usize,
    header: bool,
) -> Block {
    let (name, size, is_dir) = match node {
        Some(node) => {
            let node = &map.nodes[node];
            (node.name.clone().into(), node.size, node.is_dir)
        }
        None => {
            let listed: u64 = map.children(folder).iter().map(|child| child.size).sum();
            let rest = map.nodes[folder].size.saturating_sub(listed);
            ("Smaller items".into(), rest, false)
        }
    };
    let size = if node.is_some() { format::bytes(size).into() } else { SharedString::default() };
    Block { node, area, name, size, is_dir, hue, depth, place, header }
}

/// Where a point falls: the innermost block.
pub fn hit(blocks: &[Block], x: f32, y: f32) -> Option<usize> {
    blocks.iter().rposition(|block| block.node.is_some() && block.area.holds(x, y))
}

pub struct BlocksScene {
    pub blocks: Vec<Block>,
    pub hover: Option<usize>,
    /// Which ones are picked to go. Empty if none is.
    pub picked: Vec<bool>,
    /// Shows `from` where `to` is, and everything else moved along.
    pub from: Area,
    pub to: Area,
    pub opacity: f32,
    /// How clear the names are, so that two layers never show theirs together.
    pub words: f32,
    /// 0 to 1 while the blocks come up for the first time.
    pub appear: f32,
}

/// Paints layers of blocks over each other, and nothing outside `area`.
pub fn paint(window: &mut Window, cx: &mut App, area: Area, layers: &[BlocksScene], colors: &Palette) {
    let mask = ContentMask { bounds: rect(area.x, area.y, area.w, area.h) };
    window.with_content_mask(Some(mask), |window| {
        for layer in layers {
            paint_layer(window, cx, area, layer, colors);
        }
    });
}

fn paint_layer(window: &mut Window, cx: &mut App, clip: Area, scene: &BlocksScene, colors: &Palette) {
    let (from, to) = (scene.from, scene.to);
    let (sx, sy) = (to.w / from.w.max(1.0), to.h / from.h.max(1.0));
    let count = scene.blocks.iter().filter(|block| block.depth == 0).count().max(1) as f32;
    // The block inside a hovered one stays readable, so only the hovered one lights up.
    for (ix, block) in scene.blocks.iter().enumerate() {
        let mut area = Area {
            x: to.x + (block.area.x - from.x) * sx,
            y: to.y + (block.area.y - from.y) * sy,
            w: block.area.w * sx,
            h: block.area.h * sy,
        };
        let outside = area.x > clip.x + clip.w
            || area.y > clip.y + clip.h
            || area.x + area.w < clip.x
            || area.y + area.h < clip.y;
        if outside {
            continue;
        }
        // The largest come up first.
        let up = (scene.appear * 1.8 - block.hue as f32 / count * 0.8).clamp(0.0, 1.0);
        let opacity = scene.opacity * up;
        if opacity <= 0.01 {
            continue;
        }
        area.y += (1.0 - up) * 26.0;
        let picked = scene.picked.get(ix).copied().unwrap_or(false);
        let mut color = tint(block, colors, scene.hover == Some(ix));
        if picked {
            color = color.mix(colors.rock, 0.62);
        }
        let (w, h) = ((area.w - 2.0).max(1.0), (area.h - 2.0).max(1.0));
        let round = if block.depth == 0 { 6.0f32 } else { 4.0 }.min(w / 3.0).min(h / 3.0);
        let bounds = rect(area.x + 1.0, area.y + 1.0, w, h);
        window.paint_quad(fill(bounds, color.alpha(opacity)).corner_radii(px(round)));
        if picked {
            window.paint_quad(
                fill(bounds, gpui::pattern_slash(colors.on_rock.alpha(0.20 * opacity), 2.0, 9.0))
                    .corner_radii(px(round)),
            );
            if block.depth == 0 || w.min(h) > 26.0 {
                tick(window, area.x + area.w - 16.0, area.y + 13.0, colors, opacity);
            }
        }
        if block.node.is_none() {
            window.paint_quad(
                fill(bounds, gpui::pattern_slash(colors.on_rock.alpha(0.12 * opacity), 1.2, 8.0))
                    .corner_radii(px(round)),
            );
        }
        if scene.words > 0.01 {
            let area = if picked { Area { w: area.w - 18.0, ..area } } else { area };
            label(window, cx, block, area, color, opacity * scene.words, colors);
        }
    }
}

/// The mark of a picked block, in its corner.
fn tick(window: &mut Window, x: f32, y: f32, colors: &Palette, opacity: f32) {
    window.paint_quad(fill(rect(x - 8.0, y - 8.0, 16.0, 16.0), colors.on_rock.alpha(opacity)).corner_radii(px(8.0)));
    let mut line = PathBuilder::stroke(px(2.0));
    line.move_to(at(x - 3.6, y + 0.2));
    line.line_to(at(x - 1.0, y + 3.0));
    line.line_to(at(x + 3.8, y - 2.8));
    if let Ok(line) = line.build() {
        window.paint_path(line, colors.rock.alpha(opacity));
    }
}

fn tint(block: &Block, colors: &Palette, hover: bool) -> Color {
    let base = if block.node.is_none() {
        colors.rock.mix(colors.on_rock, 0.14)
    } else {
        let layer = colors.layers[block.hue % colors.layers.len()];
        match (block.depth, block.header, block.is_dir) {
            (0, true, _) => layer.mix(colors.rock, 0.52),
            (0, false, true) => layer,
            // A single file among folders.
            (0, false, false) => layer.mix(colors.rock, 0.22),
            // Neighbours differ a little, so their borders show.
            _ => layer.mix(colors.rock, [0.0, 0.12, 0.06][block.place % 3]),
        }
    };
    if hover { base.mix(Color(1.0, 1.0, 1.0), 0.26) } else { base }
}

fn label(
    window: &mut Window,
    cx: &mut App,
    block: &Block,
    area: Area,
    color: Color,
    opacity: f32,
    colors: &Palette,
) {
    let room = area.w - 16.0;
    if room < 30.0 || area.h < 20.0 {
        return;
    }
    let ink = ink_on(color, colors);
    let large = block.depth == 0 && !block.header && room > 150.0 && area.h > 70.0;
    let size = if large { 16.0 } else { 12.5 };
    let bold = block.depth == 0;
    let y = if block.header { area.y + 4.0 } else { area.y + 6.0 };
    let used = text(window, cx, &block.name, size, bold, ink, opacity, area.x + 8.0, y, room);
    if block.header {
        if used + 76.0 < room {
            let x = area.x + 16.0 + used;
            text(window, cx, &block.size, 12.0, false, ink, opacity * 0.8, x, y, room - used);
        }
    } else if area.h > 40.0 {
        text(window, cx, &block.size, 12.0, false, ink, opacity * 0.85, area.x + 8.0, y + size * 1.35, room);
    }
}

/// Dark or light, whichever reads better on this color.
pub fn ink_on(color: Color, colors: &Palette) -> Color {
    let light = color.0 * 0.30 + color.1 * 0.59 + color.2 * 0.11;
    if light > 0.44 { DARK } else { colors.on_rock }
}

fn face(bold: bool) -> Font {
    let mut font = font(TEXT);
    if bold {
        font.weight = FontWeight::SEMIBOLD;
    }
    font
}

/// One line, cut to what fits. Returns how wide it is.
#[allow(clippy::too_many_arguments)]
pub fn text(
    window: &mut Window,
    cx: &mut App,
    text: &SharedString,
    size: f32,
    bold: bool,
    color: Color,
    opacity: f32,
    x: f32,
    y: f32,
    room: f32,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let shape = |window: &mut Window, text: SharedString| {
        let run = TextRun {
            len: text.len(),
            font: face(bold),
            color: color.alpha(opacity),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window.text_system().shape_line(text, px(size), &[run], None)
    };
    // Names of files may hold a line break.
    let clean: SharedString = if text.contains(char::is_control) {
        text.replace(char::is_control, " ").into()
    } else {
        text.clone()
    };
    let mut line = shape(window, clean.clone());
    let mut width = f32::from(line.width());
    if width > room {
        let letters = clean.chars().count();
        let keep = ((letters as f32 * room / width) as usize).saturating_sub(1);
        if keep < 3 {
            return 0.0;
        }
        let short: String = clean.chars().take(keep).chain(['…']).collect();
        line = shape(window, short.into());
        width = f32::from(line.width());
    }
    let _ = line.paint(at(x, y), px(size * 1.35), TextAlign::Left, None, window, cx);
    width
}

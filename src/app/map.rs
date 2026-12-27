//! The Map screen: which folders take the space, and a way down into them.

use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
};

use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    MouseButton, MouseDownEvent, MouseMoveEvent, NavigationDirection, ParentElement as _, Role, StatefulInteractiveElement as _,
    Styled as _, canvas, div, prelude::FluentBuilder as _, px,
};
use strata_core::map::{self, Area, Map};

use super::{MARGIN, Strata, picks::Picks};
use crate::{
    format,
    palette::Palette,
    scene::{self, blocks::{self, Block, BlocksScene}},
    widgets::{DISPLAY, Icon, Spring, button, icon, quiet},
};

pub const HORIZON: f32 = 236.0;

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Down,
    Up,
}

/// One folder opening out of another, or closing back into it.
pub(super) struct Dive {
    outer: Vec<Block>,
    inner: Vec<Block>,
    /// Where the inner folder is among the outer blocks.
    door: Area,
    way: Way,
}

pub struct MapPage {
    pub(super) map: Option<Arc<Map>>,
    pub(super) whole: bool,
    failed: bool,
    progress: Arc<map::Progress>,
    working: bool,
    /// The folder shown.
    pub(super) at: usize,
    pub(super) blocks: Vec<Block>,
    area: Area,
    pub(super) dive: Option<Dive>,
    zoom: Spring,
    appear: Spring,
    pointer: Option<(f32, f32)>,
    hover: Option<usize>,
    clock: f32,
    pub(super) picks: Picks,
}

impl MapPage {
    pub fn new() -> Self {
        MapPage {
            map: None,
            whole: false,
            failed: false,
            progress: Arc::default(),
            working: false,
            at: 0,
            blocks: Vec::new(),
            area: Area::default(),
            dive: None,
            zoom: Spring::calm(1.0, 0.002),
            appear: Spring::calm(0.0, 0.002),
            pointer: None,
            hover: None,
            clock: 0.0,
            picks: Picks::new(),
        }
    }

    pub(super) fn hovered(&self) -> Option<usize> {
        self.hover.and_then(|ix| self.blocks[ix].node)
    }

    /// Moves on by `dt` seconds. Returns whether it is still moving.
    pub fn step(&mut self, dt: f32, still: bool, width: f32, height: f32) -> bool {
        let area = Area {
            x: MARGIN - 6.0,
            y: HORIZON + 16.0,
            w: width - (MARGIN - 6.0) * 2.0,
            h: height - HORIZON - 16.0 - 44.0,
        };
        if area != self.area {
            self.area = area;
            self.dive = None;
            self.picks.stop();
            self.lay_out();
        }
        if still {
            self.zoom.jump(self.zoom.target);
            self.appear.jump(self.appear.target);
        }
        let moving = self.zoom.step(dt) | self.appear.step(dt) | self.picks.step(dt, still);
        if self.dive.is_some() && !moving {
            self.dive = None;
        }
        self.hover = match (self.pointer, &self.dive) {
            (Some((x, y)), None) if !self.picks.asking => blocks::hit(&self.blocks, x, y),
            _ => None,
        };
        if let Some(menu) = &self.picks.menu {
            // The block that the menu is about stays lit.
            self.hover = self.blocks.iter().position(|block| block.node == Some(menu.node));
        }
        if self.working {
            self.clock += dt;
        }
        moving || (self.working && !still)
    }

    pub(super) fn lay_out(&mut self) {
        self.blocks = match &self.map {
            Some(map) if self.area.w > 0.0 => blocks::blocks(map, self.at, self.area),
            _ => Vec::new(),
        };
        self.hover = None;
    }

    pub(super) fn go(&mut self, to: usize) {
        let Some(map) = self.map.clone() else {
            return;
        };
        if to == self.at || !map.nodes[to].is_dir {
            return;
        }
        self.picks.stop();
        let (from, before) = (self.at, std::mem::take(&mut self.blocks));
        self.at = to;
        self.lay_out();
        let find = |blocks: &[Block], node: usize| {
            blocks.iter().find(|block| block.node == Some(node)).map(|block| block.area)
        };
        // Down into a block that is on screen, or up out of the folder shown.
        self.dive = if map.trail(to).contains(&from) {
            let middle = Area {
                x: self.area.x + self.area.w * 0.4,
                y: self.area.y + self.area.h * 0.4,
                w: self.area.w * 0.2,
                h: self.area.h * 0.2,
            };
            let door = find(&before, to).unwrap_or(middle);
            self.zoom.jump(0.0);
            self.zoom.target = 1.0;
            Some(Dive { outer: before, inner: self.blocks.clone(), door, way: Way::Down })
        } else {
            let trail = map.trail(from);
            let door = trail.iter().rev().find_map(|&node| find(&self.blocks, node));
            self.zoom.jump(1.0);
            self.zoom.target = 0.0;
            door.map(|door| Dive { outer: self.blocks.clone(), inner: before, door, way: Way::Up })
        };
        if self.dive.is_none() {
            self.zoom.jump(1.0);
            self.zoom.target = 1.0;
        }
    }

    fn scenes(&self) -> Vec<BlocksScene> {
        let layer = |blocks: &Vec<Block>, from: Area, to: Area, opacity: f32, words: f32, hover| BlocksScene {
            blocks: blocks.clone(),
            hover,
            picked: self.picks.marks(self.map.as_deref(), blocks),
            from,
            to,
            opacity,
            words,
            appear: self.appear.value(),
        };
        let Some(dive) = &self.dive else {
            let mut scene = layer(&self.blocks, self.area, self.area, 1.0, 1.0, self.hover);
            self.picks.settle(&mut scene.blocks);
            return vec![scene];
        };
        let part = self.zoom.value().clamp(0.0, 1.0);
        let mix = |a: f32, b: f32| a + (b - a) * part;
        let (door, full) = (dive.door, self.area);
        let now = Area {
            x: mix(door.x, full.x),
            y: mix(door.y, full.y),
            w: mix(door.w, full.w),
            h: mix(door.h, full.h),
        };
        let ease = |from: f32, to: f32| ((part - from) / (to - from)).clamp(0.0, 1.0);
        let inner = match dive.way {
            Way::Down => ease(0.0, 0.4),
            Way::Up => ease(0.35, 0.75),
        };
        vec![
            layer(&dive.outer, door, now, 1.0, 1.0 - ease(0.1, 0.4), None),
            layer(&dive.inner, full, now, inner, ease(0.4, 0.8), None),
        ]
    }
}

impl Strata {
    pub(super) fn open_map(&mut self, cx: &mut Context<Self>) {
        if self.map.map.is_none() && !self.map.working {
            self.measure(cx);
        }
    }

    fn measure(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.env.clone() else {
            return;
        };
        let page = &mut self.map;
        page.progress.cancel.store(true, Relaxed);
        page.progress = Arc::default();
        page.working = true;
        page.failed = false;
        page.map = None;
        page.at = 0;
        page.dive = None;
        page.blocks = Vec::new();
        page.hover = None;
        page.picks.clear();
        page.appear.jump(0.0);
        page.appear.target = 0.0;
        let progress = page.progress.clone();
        let root = if page.whole { map::disk_root(&env.home) } else { env.home };
        cx.spawn(async move |this, cx| {
            let work = progress.clone();
            let map = cx.background_executor().spawn(async move { map::build(&root, &work) }).await;
            let _ = this.update(cx, |this, cx| {
                // A later one may have started since.
                if !Arc::ptr_eq(&this.map.progress, &progress) {
                    return;
                }
                this.map.working = false;
                this.map.failed = map.is_none();
                this.map.map = map.map(Arc::new);
                this.map.lay_out();
                this.map.appear.target = 1.0;
                super::give_back_memory();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_root(&mut self, whole: bool, cx: &mut Context<Self>) {
        if self.map.whole != whole {
            self.map.whole = whole;
            self.measure(cx);
        }
    }

    pub(super) fn map_up(&mut self, cx: &mut Context<Self>) {
        if let Some(map) = &self.map.map
            && self.map.at != 0
        {
            let parent = map.nodes[self.map.at].parent as usize;
            self.map.go(parent);
            cx.notify();
        }
    }

    fn click_map(&mut self, x: f32, y: f32, picks: bool, cx: &mut Context<Self>) {
        // Where the click is, not where the pointer last was: a tap has no pointer.
        let (Some(map), Some(node)) = (&self.map.map, self.node_at(x, y)) else {
            return;
        };
        if picks {
            return self.toggle_pick(node, cx);
        }
        if map.nodes[node].is_dir {
            self.map.go(node);
        } else {
            crate::desktop::reveal(map.path(node));
        }
        cx.notify();
    }

    pub(super) fn map_view(&self, shift: f32, width: f32, height: f32, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let page = &self.map;
        let area = page.area;
        let scenes = page.scenes();
        let palette = *colors;
        let survey = page.working.then_some(page.clock);
        let ink = colors.ink;
        let node = page.map.as_ref().map(|map| &map.nodes[page.at]);
        let (figure, about) = match (node, page.working) {
            (Some(node), _) => (
                format::bytes(node.size),
                if page.at == 0 && page.whole {
                    format!("on the whole disk, {} files", format::count(node.files.into()))
                } else if page.at == 0 {
                    format!("in your home folder, {} files", format::count(node.files.into()))
                } else {
                    format!("in {}, {} files", node.name, format::count(node.files.into()))
                },
            ),
            (None, true) => (
                format::bytes(page.progress.bytes.load(Relaxed)),
                format!("in {} files so far", format::count(page.progress.files.load(Relaxed))),
            ),
            _ if page.failed => ("Map".into(), "This folder can't be read.".into()),
            _ => ("Map".into(), String::new()),
        };
        div()
            .absolute()
            .top_0()
            .left(px(shift))
            .w(px(width))
            .h(px(height))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let x: f32 = bounds.origin.x.into();
                        scene::shifted(x, || {
                            scene::paint_floor(window, width, height, HORIZON, &palette);
                            if let Some(clock) = survey {
                                scene::paint_survey(window, width, height, HORIZON, clock, &palette);
                            }
                            blocks::paint(window, cx, area, &scenes, &palette);
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .id("map")
                    .absolute()
                    .left(px(area.x))
                    .top(px(area.y))
                    .w(px(area.w))
                    .h(px(area.h))
                    .when(page.hover.is_some(), |map| map.cursor(CursorStyle::PointingHand))
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        let at = (event.position.x.into(), event.position.y.into());
                        this.map.pointer = Some(at);
                        if this.map.dive.is_none() && blocks::hit(&this.map.blocks, at.0, at.1) != this.map.hover {
                            cx.notify();
                        }
                    }))
                    .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                        if !inside && this.map.pointer.take().is_some() {
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        let at = event.position();
                        let held = event.modifiers();
                        this.click_map(at.x.into(), at.y.into(), held.control || held.platform, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            this.open_menu(event.position.x.into(), event.position.y.into(), cx)
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Navigate(NavigationDirection::Back),
                        cx.listener(|this, _: &MouseDownEvent, _, cx| this.map_up(cx)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(px(MARGIN))
                    .top(px(66.0))
                    .child(
                        div()
                            .font_family(DISPLAY)
                            .text_size(px(80.0))
                            .line_height(px(76.0))
                            .whitespace_nowrap()
                            .child(figure),
                    )
                    .child(div().pl(px(1.0)).pt(px(4.0)).text_size(px(16.0)).whitespace_nowrap().child(about)),
            )
            .child(self.map_trail(colors, cx))
            .child(
                div()
                    .absolute()
                    .right(px(MARGIN - 6.0))
                    .top(px(HORIZON - 44.0))
                    .flex()
                    .items_center()
                    .p(px(3.0))
                    .rounded(px(8.0))
                    .bg(colors.paper.alpha(0.55))
                    .children([("map-home", "Home folder", false), ("map-disk", "Whole disk", true)].map(
                        |(id, label, whole)| {
                            let active = page.whole == whole;
                            div()
                                .id(id)
                                .role(Role::Button)
                                .aria_label(label)
                                .aria_selected(active)
                                .tab_index(0)
                                .h(px(30.0))
                                .px(px(14.0))
                                .flex()
                                .items_center()
                                .rounded(px(6.0))
                                .cursor(CursorStyle::PointingHand)
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ink.alpha(if active { 1.0 } else { 0.75 }))
                                .when(active, |choice| choice.bg(colors.paper.alpha(1.0)))
                                .focus_visible(move |style| style.border_2().border_color(ink.alpha(0.6)))
                                .on_click(cx.listener(move |this, _, _, cx| this.choose_root(whole, cx)))
                                .child(label)
                        },
                    )),
            )
            .child(self.map_foot(colors, cx))
            .children(self.map_menu(width, height, colors, cx))
    }

    /// The way from the root to the folder shown. Each step is a way back.
    fn map_trail(&self, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let ink = colors.ink;
        let row = div()
            .absolute()
            .left(px(MARGIN - 8.0))
            .top(px(HORIZON - 42.0))
            .h(px(28.0))
            .max_w(px(self.map.area.w - 270.0))
            .overflow_hidden()
            .flex()
            .items_center()
            .whitespace_nowrap()
            .text_size(px(14.0));
        let Some(map) = &self.map.map else {
            return row;
        };
        let trail = map.trail(self.map.at);
        let last = trail.len() - 1;
        // A deep path keeps its ends.
        let hidden = if trail.len() > 6 { 1..trail.len() - 4 } else { 0..0 };
        let mut steps: Vec<AnyElement> = Vec::new();
        for (ix, &node) in trail.iter().enumerate() {
            if hidden.contains(&ix) {
                if ix == hidden.start {
                    steps.push(div().px(px(4.0)).child("…").into_any_element());
                }
                continue;
            }
            if ix > 0 {
                steps.push(icon(Icon::Chevron, 12.0, colors.muted).into_any_element());
            }
            let name = match (ix, self.map.whole) {
                (0, false) => "Home".to_string(),
                (0, true) => "Disk".to_string(),
                _ => map.nodes[node].name.clone(),
            };
            steps.push(
                div()
                    .id(("step", ix))
                    .role(Role::Button)
                    .aria_label(name.clone())
                    .tab_index(0)
                    .px(px(8.0))
                    .h(px(26.0))
                    .max_w(px(180.0))
                    .flex()
                    .items_center()
                    .rounded(px(5.0))
                    .font_weight(if ix == last { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .when(ix != last, |step| {
                        step.cursor(CursorStyle::PointingHand)
                            .hover(move |style| style.bg(ink.alpha(0.10)))
                            .focus_visible(move |style| style.border_2().border_color(ink.alpha(0.6)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.map.go(node);
                                cx.notify();
                            }))
                    })
                    .child(div().truncate().child(name))
                    .into_any_element(),
            );
        }
        row.children(steps)
    }

    /// What is under the pointer, or how this works.
    fn map_foot(&self, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let page = &self.map;
        let hovered = page
            .hover
            .and_then(|ix| page.blocks[ix].node)
            .zip(page.map.as_ref())
            .map(|(node, map)| (map.path(node), &map.nodes[node]));
        let row = div()
            .absolute()
            .left(px(MARGIN))
            .right(px(MARGIN - 6.0))
            .bottom(px(5.0))
            .h(px(32.0))
            .flex()
            .items_center()
            .gap(px(14.0))
            .whitespace_nowrap()
            .text_size(px(13.5))
            .text_color(colors.on_rock.alpha(0.9));
        let row = match self.picks_foot(row, colors, cx) {
            Ok(done) => return done,
            Err(row) => row,
        };
        let night = Palette { ink: colors.on_rock, ..*colors };
        let shown: Option<PathBuf> = page.map.as_ref().map(|map| map.path(page.at));
        let text = match hovered {
            Some((path, node)) => format!("{}   {}", format::bytes(node.size), path.display()),
            None if page.working => "Measuring every folder. Nothing is changed.".into(),
            None => match page.map.as_ref().map_or(0, |map| map.unreadable) {
                0 => "Click a folder to go in. Right-click to remove something. Ctrl and click picks several.".into(),
                hidden => format!(
                    "Click to go in, right-click to remove. {} only the system may read are not counted.",
                    format::plural(hidden as usize, "folder that", "folders that")
                ),
            },
        };
        row.child(div().flex_1().min_w_0().truncate().child(text)).when_some(shown, |row, path| {
            let small = |id, label: &'static str| {
                quiet(button(id, label), &night).h(px(28.0)).px(px(12.0)).text_size(px(13.0))
            };
            row.child(small("map-again", "Measure again").on_click(cx.listener(|this, _, _, cx| this.measure(cx))))
                .child(
                    small("map-open", "Open this folder")
                        .on_click(move |_, _, _| crate::desktop::open(path.clone())),
                )
        })
    }
}

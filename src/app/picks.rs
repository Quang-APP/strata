//! Removing things right on the map: picking them, the menu of a block, and the question before
//! anything goes.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

use gpui::{
    Context, CursorStyle, Div, FontWeight, InteractiveElement as _, MouseButton, MouseDownEvent,
    ParentElement as _, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use strata_core::{
    autopilot, clean,
    map::{Area, Map},
    scan::{self, BIN, Item, Layer},
    state::{self, How},
};

use super::{Panel, Strata, View, map::MapPage, sheet_card, sheet_scrim, two_lines};
use crate::{
    format,
    palette::Palette,
    scene::blocks::{self, Block},
    widgets::{DISPLAY, Spring, button, quiet, solid},
};

/// What a right click on a block offers.
pub struct Menu {
    pub node: usize,
    x: f32,
    y: f32,
    /// Why it can't be removed here.
    refusal: Option<String>,
}

/// The question before anything goes.
struct Ask {
    /// The node of each item is at the same place in `nodes`.
    items: Vec<Item>,
    nodes: Vec<usize>,
    /// How many were picked too, but have to stay.
    refused: usize,
    /// When "Delete for good" was pressed the first time.
    for_good: Option<Instant>,
}

/// What came of it.
struct Notice {
    text: String,
    /// It went to the Trash, so its space is still taken.
    in_trash: bool,
    since: Instant,
}

const NOTICE: Duration = Duration::from_secs(12);

pub struct Picks {
    /// Nodes picked to go. None is inside another.
    nodes: Vec<usize>,
    pub menu: Option<Menu>,
    /// Stays while the sheet fades out.
    ask: Option<Ask>,
    pub asking: bool,
    sheet: Spring,
    removing: Option<Arc<clean::Progress>>,
    notice: Option<Notice>,
    /// Where each block was before something went, while the others move up.
    before: HashMap<usize, Area>,
    settle: Spring,
}

impl Picks {
    pub fn new() -> Self {
        Picks {
            nodes: Vec::new(),
            menu: None,
            ask: None,
            asking: false,
            sheet: Spring::lively(0.0, 0.002),
            removing: None,
            notice: None,
            before: HashMap::new(),
            settle: Spring::calm(1.0, 0.002),
        }
    }

    /// The map is about to change, so nothing on it is picked any more.
    pub fn clear(&mut self) {
        self.nodes.clear();
        (self.menu, self.asking) = (None, false);
        self.settle.jump(1.0);
    }

    /// The blocks are elsewhere from now on.
    pub fn stop(&mut self) {
        self.menu = None;
        self.settle.jump(1.0);
    }

    pub fn step(&mut self, dt: f32, still: bool) -> bool {
        self.sheet.target = f32::from(self.asking);
        if still {
            self.sheet.jump(self.sheet.target);
            self.settle.jump(self.settle.target);
        }
        let moving = self.sheet.step(dt) | self.settle.step(dt);
        if !self.asking && self.sheet.value() < 0.01 {
            self.ask = None;
        }
        moving
    }

    /// Whether this node goes, by itself or with a folder around it.
    fn has(&self, map: &Map, node: usize) -> bool {
        !self.nodes.is_empty() && map.trail(node).iter().any(|at| self.nodes.contains(at))
    }

    /// Which of the blocks are picked. Empty if none is.
    pub fn marks(&self, map: Option<&Map>, blocks: &[Block]) -> Vec<bool> {
        match map {
            Some(map) if !self.nodes.is_empty() => {
                blocks.iter().map(|block| block.node.is_some_and(|node| self.has(map, node))).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Moves the blocks to where they are on the way to their new places.
    pub fn settle(&self, blocks: &mut [Block]) {
        let part = self.settle.value().clamp(0.0, 1.0);
        if part >= 1.0 {
            return;
        }
        let mix = |a: f32, b: f32| a + (b - a) * part;
        for block in blocks {
            if let Some(old) = block.node.and_then(|node| self.before.get(&node)) {
                let to = block.area;
                block.area =
                    Area { x: mix(old.x, to.x), y: mix(old.y, to.y), w: mix(old.w, to.w), h: mix(old.h, to.h) };
            }
        }
    }
}

impl MapPage {
    /// The path of a node as the rest of the system writes it.
    pub(super) fn path(&self, node: usize) -> PathBuf {
        let path = self.map.as_ref().map_or_else(PathBuf::new, |map| map.path(node));
        // The writable half of a Mac's disk shows up at the root too, and the home folder is there.
        match path.strip_prefix("/System/Volumes/Data") {
            Ok(rest) if cfg!(target_os = "macos") => PathBuf::from("/").join(rest),
            _ => path,
        }
    }

    /// Shows the map that is left once something went.
    fn take(&mut self, map: Map, places: &[Option<usize>], old: &Map) {
        // The folder shown may be gone itself. Then the closest one around it that is left.
        self.at = old.trail(self.at).iter().rev().find_map(|&node| places[node]).unwrap_or(0);
        let before: HashMap<usize, Block> =
            self.blocks.iter().filter_map(|block| Some((places[block.node?]?, block.clone()))).collect();
        self.map = Some(Arc::new(map));
        self.dive = None;
        self.lay_out();
        for block in &mut self.blocks {
            // Each keeps its color, so the eye can follow it.
            let old = block.node.and_then(|node| before.get(&node));
            if let Some(old) = old.filter(|old| old.depth == block.depth) {
                block.hue = old.hue;
            }
        }
        self.picks.before = before.into_iter().map(|(node, block)| (node, block.area)).collect();
        self.picks.settle.jump(0.0);
        self.picks.settle.target = 1.0;
    }
}

impl Strata {
    /// Esc: out of the question, then the menu, then the picks, then the folder.
    pub(super) fn leave_map(&mut self, cx: &mut Context<Self>) {
        let picks = &mut self.map.picks;
        if picks.asking {
            picks.asking = false;
        } else if picks.menu.take().is_none() {
            if picks.nodes.is_empty() || picks.removing.is_some() {
                return self.map_up(cx);
            }
            picks.nodes.clear();
        }
        cx.notify();
    }

    pub(super) fn node_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.map.dive.is_some() || self.map.picks.asking {
            return None;
        }
        blocks::hit(&self.map.blocks, x, y).and_then(|ix| self.map.blocks[ix].node)
    }

    fn refusal(&self, node: usize) -> Option<String> {
        clean::pick(self.env.as_ref()?, &self.map.path(node), 0).err()
    }

    pub(super) fn open_menu(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        if let Some(node) = self.node_at(x, y) {
            let refusal = self.refusal(node);
            self.map.picks.menu = Some(Menu { node, x, y, refusal });
            cx.notify();
        }
    }

    /// Picks a block to go, or lets it stay after all.
    pub(super) fn toggle_pick(&mut self, node: usize, cx: &mut Context<Self>) {
        let Some(map) = self.map.map.clone() else {
            return;
        };
        if self.map.picks.removing.is_some() {
            return;
        }
        if self.map.picks.has(&map, node) {
            let trail = map.trail(node);
            self.map.picks.nodes.retain(|pick| !trail.contains(pick));
        } else if let Some(reason) = self.refusal(node) {
            self.tell(format!("{} has to stay. {reason}.", map.nodes[node].name), false, cx);
        } else {
            // What is inside it goes with it.
            self.map.picks.nodes.retain(|&pick| !map.trail(pick).contains(&node));
            self.map.picks.nodes.push(node);
        }
        cx.notify();
    }

    fn tell(&mut self, text: String, in_trash: bool, cx: &mut Context<Self>) {
        self.map.picks.notice = Some(Notice { text, in_trash, since: Instant::now() });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE + Duration::from_millis(50)).await;
            let _ = this.update(cx, |this, cx| {
                let notice = &mut this.map.picks.notice;
                if notice.as_ref().is_some_and(|notice| notice.since.elapsed() >= NOTICE) {
                    *notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Asks before this block goes, or what is picked, or else what is under the pointer.
    pub(super) fn ask_to_remove(&mut self, only: Option<usize>, cx: &mut Context<Self>) {
        let (Some(env), Some(map)) = (self.env.clone(), self.map.map.clone()) else {
            return;
        };
        let hovered = self.map.hovered();
        let picks = &mut self.map.picks;
        if picks.removing.is_some() || picks.asking {
            return;
        }
        picks.menu = None;
        let nodes = match only {
            Some(node) => vec![node],
            None if !picks.nodes.is_empty() => picks.nodes.clone(),
            None => hovered.into_iter().collect(),
        };
        let mut ask = Ask { items: Vec::new(), nodes: Vec::new(), refused: 0, for_good: None };
        let mut why = None;
        for node in nodes {
            match clean::pick(&env, &self.map.path(node), map.nodes[node].size) {
                Ok(item) => {
                    ask.items.push(item);
                    ask.nodes.push(node);
                }
                Err(reason) => {
                    ask.refused += 1;
                    why = Some(format!("{} has to stay. {reason}.", map.nodes[node].name));
                }
            }
        }
        if !ask.items.is_empty() {
            let picks = &mut self.map.picks;
            (picks.ask, picks.asking, picks.notice) = (Some(ask), true, None);
        } else if let Some(why) = why {
            self.tell(why, false, cx);
        }
        cx.notify();
    }

    fn remove_picks(&mut self, for_good: bool, cx: &mut Context<Self>) {
        let (Some(env), Some(old)) = (self.env.clone(), self.map.map.clone()) else {
            return;
        };
        let picks = &mut self.map.picks;
        let Some(ask) = &mut picks.ask else {
            return;
        };
        if !picks.asking || picks.removing.is_some() {
            return;
        }
        if for_good {
            // The second press counts, and not one that was part of a double click.
            let since = *ask.for_good.get_or_insert_with(Instant::now);
            if since.elapsed() < Duration::from_millis(500) {
                return cx.notify();
            }
        }
        let (items, nodes) = (ask.items.clone(), ask.nodes.clone());
        picks.asking = false;
        picks.nodes = nodes.clone();
        let progress: Arc<clean::Progress> = Arc::default();
        picks.removing = Some(progress.clone());
        cx.spawn(async move |this, cx| {
            let map = old.clone();
            let work = cx.background_executor().spawn(async move {
                let gone = clean::run_picks(&env, &items, for_good, &progress);
                let mut entry = autopilot::entry(How::Map, &[], &gone, &progress);
                let mut left = Vec::new();
                for (node, item) in nodes.into_iter().zip(&items) {
                    if gone.contains(&item.path) {
                        *entry.what.entry(item.name.clone()).or_insert(0) += item.size;
                        left.push(node);
                    }
                }
                let _ = state::remember(&entry);
                let skipped = progress.skipped.lock().unwrap();
                let kept = skipped.first().map(|item| format!("{} stayed. {}.", item.name, item.reason));
                (map.without(&left), entry, kept)
            });
            let ((map, places), entry, kept) = work.await;
            let _ = this.update(cx, |this, cx| {
                let page = &mut this.map;
                page.picks.removing = None;
                page.picks.nodes.clear();
                // Unless it was measured again meanwhile.
                if page.map.as_ref().is_some_and(|now| Arc::ptr_eq(now, &old)) {
                    page.take(map, &places, &old);
                }
                let mut text = match (entry.trashed, entry.freed) {
                    (0, 0) => String::new(),
                    (0, freed) => format!("{} deleted for good. ", format::bytes(freed)),
                    (trashed, _) => {
                        format!("{} moved to {BIN}. It frees up once you empty that. ", format::bytes(trashed))
                    }
                };
                text += kept.as_deref().unwrap_or_default();
                this.tell(text.trim_end().to_string(), entry.trashed > 0, cx);
                this.tools.history = state::history();
                this.read_disk();
                // The layers on the Disk screen may have lost something too.
                this.start_scan(true, cx);
                super::give_back_memory();
            });
        })
        .detach();
        cx.notify();
    }

    fn press_remove(&mut self, for_good: bool, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus.clone(), cx);
        self.remove_picks(for_good, cx);
    }

    // ---- What shows

    pub(super) fn map_menu(&self, width: f32, height: f32, colors: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        const WIDTH: f32 = 248.0;
        const ROW: f32 = 34.0;
        let page = &self.map;
        let map = page.map.as_ref()?;
        let menu = page.picks.menu.as_ref()?;
        let node = menu.node;
        let shown = map.nodes.get(node)?;
        let ink = colors.ink;
        let row = |id: &'static str, label: SharedString| {
            div()
                .id(id)
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .h(px(ROW))
                .px(px(12.0))
                .flex()
                .items_center()
                .rounded(px(6.0))
                .cursor(CursorStyle::PointingHand)
                .hover(move |style| style.bg(ink.alpha(0.08)))
                .child(div().truncate().child(label))
        };
        let mut rows: Vec<Stateful<Div>> = Vec::new();
        if menu.refusal.is_none() {
            rows.push(row("menu-remove", "Remove".into()).font_weight(FontWeight::SEMIBOLD).on_click(
                cx.listener(move |this, _, _, cx| this.ask_to_remove(Some(node), cx)),
            ));
            let label = if page.picks.has(map, node) { "Unpick" } else { "Pick, to remove several" };
            rows.push(row("menu-pick", label.into()).on_click(cx.listener(move |this, _, _, cx| {
                this.map.picks.menu = None;
                this.toggle_pick(node, cx);
            })));
        }
        if shown.is_dir {
            rows.push(row("menu-in", "Go in".into()).on_click(cx.listener(move |this, _, _, cx| {
                this.map.picks.menu = None;
                this.map.go(node);
                cx.notify();
            })));
        }
        let path = page.path(node);
        rows.push(row("menu-show", "Show in Files".into()).on_click(cx.listener(move |this, _, _, cx| {
            this.map.picks.menu = None;
            crate::desktop::reveal(path.clone());
            cx.notify();
        })));
        if page.at != 0 {
            let up = map.nodes[page.at].parent as usize;
            let name = match (up, page.whole) {
                (0, true) => "Disk",
                (0, false) => "Home",
                _ => &map.nodes[up].name,
            };
            rows.push(row("menu-up", format!("Back to {name}").into()).on_click(cx.listener(|this, _, _, cx| {
                this.map.picks.menu = None;
                this.map_up(cx);
            })));
        }
        let tall = 66.0 + rows.len() as f32 * ROW + if menu.refusal.is_some() { 52.0 } else { 0.0 };
        let close = |this: &mut Self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
            this.map.picks.menu = None;
            cx.notify();
        };
        let about = if shown.is_dir {
            format!("{}, {}", format::bytes(shown.size), format::plural(shown.files as usize, "file", "files"))
        } else {
            format::bytes(shown.size)
        };
        let card = div()
            .absolute()
            .left(px(menu.x.min(width - WIDTH - 12.0)))
            .top(px(menu.y.min(height - tall - 12.0)))
            .w(px(WIDTH))
            .p(px(6.0))
            .rounded(px(10.0))
            .bg(colors.paper.alpha(1.0))
            .shadow_lg()
            .occlude()
            .text_size(px(14.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(12.0))
                    .pt(px(6.0))
                    .pb(px(8.0))
                    .flex()
                    .child(two_lines(shown.name.clone(), about, colors)),
            )
            .children(menu.refusal.as_ref().map(|reason| {
                div()
                    .px(px(12.0))
                    .pb(px(8.0))
                    .text_size(px(13.0))
                    .line_height(px(18.0))
                    .text_color(colors.muted.alpha(1.0))
                    .child(format!("Strata can't remove this. {reason}."))
            }))
            .children(rows);
        let around = div().absolute().size_full().occlude();
        Some(
            around
                .on_mouse_down(MouseButton::Left, cx.listener(close))
                .on_mouse_down(MouseButton::Right, cx.listener(close))
                .child(card),
        )
    }

    /// The question before anything goes. It covers the whole window.
    pub(super) fn map_sheet(&self, height: f32, colors: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        const SHOWN: usize = 5;
        let picks = &self.map.picks;
        let ask = picks.ask.as_ref()?;
        let open = picks.sheet.value().clamp(0.0, 1.1);
        let size = format::bytes(ask.items.iter().map(|item| item.size).sum());
        let mut order: Vec<&Item> = ask.items.iter().collect();
        order.sort_by_key(|item| std::cmp::Reverse(item.size));
        let rows = order.iter().take(SHOWN).map(|item| {
            let path = match &self.env {
                Some(env) => scan::display_path(&item.path, &env.home),
                None => item.path.display().to_string(),
            };
            let size = div().flex_none().font_weight(FontWeight::SEMIBOLD).text_size(px(15.0));
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .h(px(46.0))
                .child(two_lines(item.name.clone(), path, colors))
                .child(size.child(format::bytes(item.size)))
        });
        let rows: Vec<Div> = rows.collect();
        let more = ask.items.len().saturating_sub(SHOWN);
        let sure = ask.for_good.is_some();
        let muted = || div().text_size(px(13.5)).line_height(px(20.0)).text_color(colors.muted.alpha(1.0));
        let mut note = if sure {
            "This can't be undone, not even from the Trash.".replace("the Trash", BIN_NAME)
        } else {
            format!("From {BIN_NAME} you can still get it back, but the space frees up only once you empty it.")
        };
        if ask.refused > 0 {
            note += &format!(" {} can't be removed and will stay.", format::plural(ask.refused, "pick", "picks"));
        }
        let keep = quiet(button("map-keep", "Keep"), colors).on_click(cx.listener(|this, _, window, cx| {
            window.focus(&this.focus.clone(), cx);
            this.map.picks.asking = false;
            cx.notify();
        }));
        let snug = |button: Stateful<Div>| button.flex_1().px(px(8.0)).whitespace_nowrap();
        let buttons = div().flex().gap(px(10.0));
        let buttons = if sure {
            // What does no harm is where the first press was.
            let delete = solid(button("map-delete-yes", "Yes, delete for good"), colors);
            buttons.child(keep.flex_1()).child(snug(delete).on_click(cx.listener(|this, _, window, cx| this.press_remove(true, window, cx))))
        } else {
            let trash = solid(button("map-trash", format!("Move to {BIN}")), colors);
            let delete = quiet(button("map-delete", "Delete for good"), colors);
            buttons
                .child(snug(trash).on_click(cx.listener(|this, _, window, cx| this.press_remove(false, window, cx))))
                .child(snug(delete).on_click(cx.listener(|this, _, window, cx| this.press_remove(true, window, cx))))
                .child(keep.flex_none().w(px(80.0)))
        };
        let title = if sure { format!("Delete {size}?") } else { format!("Remove {size}?") };
        let card = sheet_card(open, height, colors)
            .child(div().font_family(DISPLAY).text_size(px(34.0)).line_height(px(40.0)).child(title))
            .child(
                div()
                    .pt(px(12.0))
                    .pb(px(8.0))
                    .children(rows)
                    .when(more > 0, |list| list.child(muted().pt(px(6.0)).child(format!("and {more} more")))),
            )
            .child(muted().pt(px(8.0)).pb(px(22.0)).child(note))
            .child(buttons);
        let around = sheet_scrim(open).on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.map.picks.asking = false;
                cx.notify();
            }),
        );
        Some(around.child(card))
    }

    /// The foot of the map while something is picked, goes, or just went.
    pub(super) fn picks_foot(&self, row: Div, colors: &Palette, cx: &mut Context<Self>) -> Result<Div, Div> {
        let picks = &self.map.picks;
        let night = Palette { ink: colors.on_rock, ..*colors };
        let small = |button: Stateful<Div>| button.h(px(28.0)).px(px(12.0)).text_size(px(13.0));
        let say = |text: String| div().flex_1().min_w_0().truncate().child(text);
        if let Some(progress) = &picks.removing {
            let text = match progress.freed.load(Relaxed) {
                0 => "Removing".to_string(),
                done => format!("Removing, {} so far", format::bytes(done)),
            };
            let progress = progress.clone();
            let stop = small(quiet(button("map-stop", "Stop"), &night));
            return Ok(row.child(say(text)).child(stop.on_click(move |_, _, _| progress.cancel.store(true, Relaxed))));
        }
        if let (false, Some(map)) = (picks.nodes.is_empty(), &self.map.map) {
            let size = picks.nodes.iter().map(|&node| map.nodes[node].size).sum();
            let light = Palette { ink: colors.on_rock, paper: colors.rock, ..*colors };
            let text = format!("{} picked, {}", picks.nodes.len(), format::bytes(size));
            return Ok(row
                .child(say(text).font_weight(FontWeight::SEMIBOLD))
                .child(small(quiet(button("map-unpick", "Unpick all"), &night)).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.map.picks.nodes.clear();
                        cx.notify();
                    },
                )))
                .child(
                    small(solid(button("map-remove", "Remove"), &light))
                        .on_click(cx.listener(|this, _, _, cx| this.ask_to_remove(None, cx))),
                ));
        }
        let Some(notice) = &picks.notice else {
            return Err(row);
        };
        let open = small(quiet(button("map-empty", format!("Open {BIN}")), &night));
        Ok(row.child(say(notice.text.clone())).when(notice.in_trash, |row| {
            row.child(open.on_click(cx.listener(|this, _, _, cx| {
                this.map.picks.notice = None;
                this.show(View::Disk, cx);
                this.open_panel(Some(Panel::Layer(Layer::Trash as usize)), cx);
            })))
        }))
    }
}

const BIN_NAME: &str = if cfg!(windows) { "the Recycle Bin" } else { "the Trash" };

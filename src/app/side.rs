//! The panel at the side: how wide it is, the grip that pulls it in and out, and scroll bars.

use std::{cell::RefCell, collections::HashMap};

use gpui::{
    ClickEvent, Context, CursorStyle, Div, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Role, ScrollHandle, Stateful, StatefulInteractiveElement as _,
    Styled as _, UniformList, UniformListScrollHandle, canvas, div, fill, point, prelude::FluentBuilder as _, px,
};

use super::{Panel, Strata, View};
use crate::{
    palette::Palette,
    scene,
    widgets::{Icon, Spring, icon},
};

pub const NARROW: f32 = 330.0;
const WIDE: f32 = 820.0;
/// What the scenery beside the panel needs at least.
const SCENERY: f32 = 540.0;
/// Pulled in further than this, the panel closes.
const SHUT: f32 = 190.0;
const THUMB: f32 = 36.0;

/// What the pointer holds while its button is down.
enum Held {
    Side {
        /// Where the pointer and the edge of the panel were at first.
        pointer: f32,
        shown: f32,
        moved: bool,
    },
    Bar {
        handle: ScrollHandle,
        /// From the top of the thumb to the pointer.
        grab: f32,
    },
}

pub struct Side {
    /// As chosen. A small window may leave less.
    chosen: f32,
    pub width: f32,
    /// The process list, which has nothing to open it but the grip.
    pub processes: bool,
    pub unfold: Spring,
    held: Option<Held>,
    lists: RefCell<HashMap<(&'static str, usize), UniformListScrollHandle>>,
    panes: RefCell<HashMap<&'static str, ScrollHandle>>,
}

impl Side {
    pub fn new(width: f32, processes: bool) -> Self {
        Side {
            chosen: width,
            width,
            processes,
            unfold: Spring::calm(f32::from(processes), 0.002),
            held: None,
            lists: RefCell::default(),
            panes: RefCell::default(),
        }
    }

    pub fn step(&mut self, dt: f32, still: bool, window: f32) -> bool {
        self.width = self.chosen.clamp(NARROW, WIDE.min(window - SCENERY).max(NARROW));
        self.unfold.target = f32::from(self.processes);
        if still {
            self.unfold.jump(self.unfold.target);
        }
        self.unfold.step(dt)
    }

    /// Remembers how far a list is scrolled, also while it is closed.
    pub fn list(&self, name: &'static str, part: usize) -> UniformListScrollHandle {
        self.lists.borrow_mut().entry((name, part)).or_default().clone()
    }

    pub fn pane(&self, name: &'static str) -> ScrollHandle {
        self.panes.borrow_mut().entry(name).or_default().clone()
    }
}

/// Where the thumb is, from the top of the bar, and how long it is. None if everything fits.
fn thumb(handle: &ScrollHandle) -> Option<(f32, f32)> {
    let height = f32::from(handle.bounds().size.height);
    let hidden = f32::from(handle.max_offset().y);
    if height < THUMB * 1.5 || hidden < 1.0 {
        return None;
    }
    let long = (height * height / (height + hidden)).max(THUMB);
    let part = (-f32::from(handle.offset().y) / hidden).clamp(0.0, 1.0);
    Some(((height - long) * part, long))
}

/// Scrolls so that the top of the thumb is at `top`.
fn scroll_to(handle: &ScrollHandle, top: f32) {
    if let Some((_, long)) = thumb(handle) {
        let room = f32::from(handle.bounds().size.height) - long;
        let part = (top / room.max(1.0)).clamp(0.0, 1.0);
        handle.set_offset(point(handle.offset().x, handle.max_offset().y * -part));
    }
}

impl Strata {
    /// A long list with its scroll bar.
    pub(super) fn listed(
        &self,
        name: &'static str,
        part: usize,
        list: UniformList,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let handle = self.side.list(name, part);
        let list = list.track_scroll(&handle).flex_1();
        let handle = handle.0.borrow().base_handle.clone();
        self.with_bar(name, handle, list, colors, cx)
    }

    /// Anything else that scrolls, with its bar.
    pub(super) fn paned(
        &self,
        name: &'static str,
        pane: Stateful<Div>,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let handle = self.side.pane(name);
        let pane = pane.track_scroll(&handle);
        self.with_bar(name, handle, pane, colors, cx)
    }

    /// Puts a scroll bar beside something that scrolls with this handle.
    fn with_bar(
        &self,
        name: &'static str,
        handle: ScrollHandle,
        body: impl IntoElement,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let ink = colors.ink;
        let held = matches!(&self.side.held, Some(Held::Bar { .. }));
        let group = name;
        let seen = handle.clone();
        let paint = move |strong: f32| {
            let handle = seen.clone();
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    // By now the list knows how long it is.
                    if let Some((top, long)) = thumb(&handle) {
                        let (x, y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                        let thumb = scene::rect(x + 4.0, y + top + 2.0, 6.0, long - 4.0);
                        window.paint_quad(fill(thumb, ink.alpha(strong)).corner_radii(px(3.0)));
                    }
                },
            )
            .absolute()
            .size_full()
        };
        let bar = div()
            .id((name, 1usize))
            .group(group)
            .absolute()
            .top_0()
            .right_0()
            .w(px(12.0))
            .h_full()
            .child(paint(if held { 0.55 } else { 0.28 }))
            .child(div().absolute().size_full().invisible().group_hover(group, |style| style.visible()).child(paint(0.25)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let Some((top, long)) = thumb(&handle) else {
                        return;
                    };
                    cx.stop_propagation();
                    let at = f32::from(event.position.y - handle.bounds().origin.y);
                    let grab = if (top..top + long).contains(&at) {
                        at - top
                    } else {
                        // Beside the thumb, it comes to the pointer.
                        scroll_to(&handle, at - long / 2.0);
                        long / 2.0
                    };
                    this.side.held = Some(Held::Bar { handle: handle.clone(), grab });
                    cx.notify();
                }),
            );
        div().relative().flex_1().min_h_0().flex().flex_col().child(body).child(bar)
    }

    /// Whether the panel of this screen is out.
    fn side_is_open(&self) -> bool {
        match self.view {
            View::Disk => self.panel.is_some(),
            View::Map => false,
            View::Vitals => self.side.processes,
            View::Tools => self.tools.open.is_some(),
        }
    }

    pub(super) fn open_side(&mut self, open: bool, cx: &mut Context<Self>) {
        if open == self.side_is_open() {
            return;
        }
        match self.view {
            View::Disk => {
                let last = match self.last_panel {
                    Panel::Skipped if self.outcome.is_none() => Panel::InUse,
                    last => last,
                };
                self.open_panel(open.then_some(last), cx);
            }
            View::Map => {}
            View::Vitals => {
                self.side.processes = open;
                self.ending = None;
                self.save_side();
                self.refresh_gpu_selection();
            }
            View::Tools => {
                let last = self.tools.last();
                self.open_tool(open.then_some(last), cx);
            }
        }
        cx.notify();
    }

    fn save_side(&mut self) {
        let panel=self.side.chosen.round() as u16;
        let processes=self.side.processes;
        let before=self.tools.settings.clone();
        match strata_core::state::Settings::update(|settings| {
            if before.panel!=panel {settings.panel=panel;}
            if before.processes!=processes {settings.processes=processes;}
            Ok(())
        }){
            Ok(settings)=>{
                self.side.chosen=settings.panel.into();
                self.side.processes=settings.processes;
                self.tools.settings=settings;
                self.preference_error=None;
            }
            Err(error)=>{
                self.side.chosen=before.panel.into();
                self.side.processes=before.processes;
                self.preference_error=Some(format!("Could not save panel preferences: {error}").into());
            }
        }
    }

    /// The edge of the panel, to pull it wider, narrower, in or out. A click opens and closes it.
    /// `shown` is how much of the panel is in sight.
    pub(super) fn grip(
        &self,
        view: View,
        shown: f32,
        width: f32,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let ink = colors.ink;
        let open = self.side_is_open();
        let held = matches!(&self.side.held, Some(Held::Side { .. }));
        let out = shown > 24.0;
        let label = if open { "Close the panel, or pull it wider" } else { "Open the panel" };
        // The outermost pixels belong to the edge of the window.
        let left = if out { width - shown - 8.0 } else { width - 24.0 };
        div()
            .id("grip")
            .group("grip")
            .role(Role::Button)
            .aria_label(label)
            .absolute()
            .left(px(left))
            .top(px(super::BAR + 6.0))
            .bottom(px(6.0))
            .w(px(if out { 16.0 } else { 18.0 }))
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .cursor(CursorStyle::ResizeLeftRight)
            // It comes last and goes first when the screen changes.
            .opacity(((self.settled(view) - 0.7) / 0.3).clamp(0.0, 1.0))
            .child(if out {
                div()
                    .w(px(6.0))
                    .h(px(56.0))
                    .rounded(px(3.0))
                    .bg(colors.paper.mix(ink, if held { 0.80 } else { 0.50 }).alpha(1.0))
                    .group_hover("grip", |style| style.h(px(76.0)))
            } else {
                div()
                    .size_full()
                    .h(px(64.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .bg(colors.paper.alpha(0.92))
                    .child(icon(Icon::Back, 14.0, ink))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let shown = if this.side_is_open() { this.side.width } else { 0.0 };
                    this.side.held = Some(Held::Side { pointer: event.position.x.into(), shown, moved: false });
                    cx.notify();
                }),
            )
            // Pressed and let go before the next frame, or by a screen reader.
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.side.held = None;
                let open = !this.side_is_open();
                this.open_side(open, cx);
            }))
    }

    /// Covers the window while the pointer holds something, so nothing else takes its moves.
    pub(super) fn hold(&self, cx: &mut Context<Self>) -> Option<Div> {
        let held = self.side.held.as_ref()?;
        Some(
            div()
                .absolute()
                .size_full()
                .occlude()
                .when(matches!(held, Held::Side { .. }), |cover| cover.cursor(CursorStyle::ResizeLeftRight))
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.pull(event.position.x.into(), event.position.y.into(), cx);
                    } else {
                        this.let_go(cx);
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if let Some(Held::Side { moved: false, .. }) = this.side.held {
                        let open = !this.side_is_open();
                        this.open_side(open, cx);
                    }
                    this.let_go(cx);
                })),
        )
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        if let Some(Held::Side { moved: true, .. }) = self.side.held.take() {
            self.side.chosen = self.side.width;
            self.save_side();
        }
        cx.notify();
    }

    fn pull(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        match &mut self.side.held {
            Some(Held::Bar { handle, grab }) => {
                scroll_to(handle, y - f32::from(handle.bounds().origin.y) - *grab);
            }
            Some(Held::Side { pointer, shown, moved }) => {
                *moved |= (x - *pointer).abs() > 3.0;
                if !*moved {
                    return;
                }
                let wanted = *shown + *pointer - x;
                if wanted >= SHUT {
                    self.side.chosen = wanted.clamp(NARROW, WIDE);
                }
                self.open_side(wanted >= SHUT, cx);
            }
            None => return,
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_window_leaves_less() {
        let mut side = Side::new(700.0, true);
        side.step(0.016, false, 1600.0);
        assert_eq!(side.width, 700.0);
        side.step(0.016, false, 940.0);
        assert_eq!(side.width, 400.0);
        side.step(0.016, false, 1600.0);
        assert_eq!(side.width, 700.0, "and gives it back");
    }
}

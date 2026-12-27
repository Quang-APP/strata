//! Small shared pieces: springs, icons, buttons and tick boxes.

use gpui::{
    CursorStyle, Div, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    PathBuilder, Role, SharedString, SpringConfig, SpringState, Stateful,
    StatefulInteractiveElement as _, Styled as _, Toggled, canvas, div, point,
    prelude::FluentBuilder as _, px,
};

use crate::palette::{Color, Palette};

pub const DISPLAY: &str = "Anybody";
pub const TEXT: &str = "Geologica";

/// Quick, with a hint of overshoot.
const LIVELY: SpringConfig = SpringConfig::new(170.0, 21.0, 1.0);
/// Arrives without passing the target.
const CALM: SpringConfig = SpringConfig::new(90.0, 19.0, 1.0);

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    state: SpringState,
    config: SpringConfig,
    pub target: f32,
    /// Differences smaller than this can't be seen.
    epsilon: f32,
}

impl Spring {
    pub fn lively(value: f32, epsilon: f32) -> Self {
        Self::new(value, epsilon, LIVELY)
    }

    pub fn calm(value: f32, epsilon: f32) -> Self {
        Self::new(value, epsilon, CALM)
    }

    fn new(value: f32, epsilon: f32, config: SpringConfig) -> Self {
        Spring {
            state: SpringState {
                position: value,
                velocity: 0.0,
            },
            config,
            target: value,
            epsilon,
        }
    }

    pub fn value(&self) -> f32 {
        self.state.position
    }

    pub fn jump(&mut self, value: f32) {
        self.target = value;
        self.state.position = value;
        self.state.velocity = 0.0;
    }

    /// Moves on by `dt` seconds. Returns whether it is still moving.
    pub fn step(&mut self, dt: f32) -> bool {
        if self
            .config
            .is_settled(self.state, self.target, self.epsilon)
        {
            self.jump(self.target);
            return false;
        }
        self.state = self.config.step(self.state, self.target, dt);
        true
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Check,
    Dash,
    Close,
    Minimize,
    Maximize,
    Chevron,
    Open,
    Reload,
    Back,
    Expand,
}

/// Icons are strokes on a 16 px grid, drawn here so the app needs no SVG files.
pub fn icon(kind: Icon, size: f32, color: Color) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let unit = size / 16.0;
            let at = |x: f32, y: f32| bounds.origin + point(px(x * unit), px(y * unit));
            let mut path = PathBuilder::stroke(px((1.7 * unit).max(1.4)));
            let mut line = |points: &[(f32, f32)]| {
                for (ix, &(x, y)) in points.iter().enumerate() {
                    if ix == 0 {
                        path.move_to(at(x, y));
                    } else {
                        path.line_to(at(x, y));
                    }
                }
            };
            match kind {
                Icon::Check => line(&[(3.0, 8.5), (6.5, 12.0), (13.0, 4.5)]),
                Icon::Dash => line(&[(4.0, 8.0), (12.0, 8.0)]),
                Icon::Close => {
                    line(&[(4.0, 4.0), (12.0, 12.0)]);
                    line(&[(12.0, 4.0), (4.0, 12.0)]);
                }
                Icon::Minimize => line(&[(3.5, 11.5), (12.5, 11.5)]),
                Icon::Maximize => line(&[
                    (3.5, 3.5),
                    (12.5, 3.5),
                    (12.5, 12.5),
                    (3.5, 12.5),
                    (3.5, 2.8),
                ]),
                Icon::Chevron => line(&[(6.0, 3.5), (10.5, 8.0), (6.0, 12.5)]),
                Icon::Back => line(&[(10.0, 3.5), (5.5, 8.0), (10.0, 12.5)]),
                Icon::Expand => {
                    line(&[(9.5, 3.0), (13.0, 3.0), (13.0, 6.5)]);
                    line(&[(6.5, 13.0), (3.0, 13.0), (3.0, 9.5)]);
                    line(&[(13.0, 3.0), (9.3, 6.7)]);
                    line(&[(3.0, 13.0), (6.7, 9.3)]);
                }
                Icon::Open => {
                    line(&[
                        (7.0, 3.5),
                        (3.5, 3.5),
                        (3.5, 12.5),
                        (12.5, 12.5),
                        (12.5, 9.0),
                    ]);
                    line(&[(9.5, 3.0), (13.0, 3.0), (13.0, 6.5)]);
                    line(&[(13.0, 3.0), (7.5, 8.5)]);
                }
                Icon::Reload => {
                    let points: Vec<(f32, f32)> = (0..=20)
                        .map(|ix| {
                            let turn = -0.9 + ix as f32 * 0.25;
                            (8.0 + 5.2 * turn.cos(), 8.0 + 5.2 * turn.sin())
                        })
                        .collect();
                    line(&points);
                    line(&[(12.2, 0.8), (11.6, 4.2), (8.2, 3.6)]);
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color.alpha(1.0));
            }
        },
    )
    .size(px(size))
    .flex_none()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tick {
    Off,
    Some,
    On,
}

/// The square alone. The row around it takes the click.
pub fn tick_box(state: Tick, ink: Color, inside: Color) -> Div {
    let filled = state != Tick::Off;
    div()
        .size(px(18.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border(px(1.6))
        .border_color(ink.alpha(if filled { 1.0 } else { 0.65 }))
        .bg(ink.alpha(if filled { 1.0 } else { 0.0 }))
        .children(match state {
            Tick::Off => None,
            Tick::Some => Some(icon(Icon::Dash, 14.0, inside)),
            Tick::On => Some(icon(Icon::Check, 14.0, inside)),
        })
}

pub fn toggled(state: Tick) -> Toggled {
    match state {
        Tick::Off => Toggled::False,
        Tick::Some => Toggled::Mixed,
        Tick::On => Toggled::True,
    }
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(44.0))
        .px(px(20.0))
        .rounded(px(6.0))
        .cursor(CursorStyle::PointingHand)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_size(px(15.0))
        .whitespace_nowrap()
        .child(label)
}

pub fn solid(button: Stateful<Div>, colors: &Palette) -> Stateful<Div> {
    let (ink, paper) = (colors.ink, colors.paper);
    let ring = colors.layers[3];
    button
        .bg(ink.alpha(1.0))
        .text_color(paper.alpha(1.0))
        .hover(move |style| style.bg(ink.mix(ring, 0.28).alpha(1.0)))
        .active(move |style| style.bg(ink.mix(ring, 0.45).alpha(1.0)))
        .focus_visible(move |style| style.border_2().border_color(ring.alpha(1.0)))
}

pub fn quiet(button: Stateful<Div>, colors: &Palette) -> Stateful<Div> {
    let ink = colors.ink;
    let ring = colors.layers[3];
    button
        .bg(ink.alpha(0.08))
        .text_color(ink.alpha(1.0))
        .hover(move |style| style.bg(ink.alpha(0.15)))
        .active(move |style| style.bg(ink.alpha(0.22)))
        .focus_visible(move |style| style.border_2().border_color(ring.alpha(1.0)))
}

/// A square button that shows only an icon.
pub fn icon_button(
    id: impl Into<ElementId>,
    label: &'static str,
    kind: Icon,
    color: Color,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .size(px(34.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .cursor(CursorStyle::PointingHand)
        .hover(move |style| style.bg(color.alpha(0.12)))
        .active(move |style| style.bg(color.alpha(0.2)))
        .child(icon(kind, 16.0, color))
}

/// A sliding switch. The row around it takes the click.
pub fn switch(on: bool, colors: &Palette) -> Div {
    let track = if on { colors.layers[2].mix(colors.ink, 0.22) } else { colors.muted.mix(colors.paper, 0.45) };
    div()
        .w(px(38.0))
        .h(px(22.0))
        .flex_none()
        .rounded(px(11.0))
        .p(px(3.0))
        .flex()
        .bg(track.alpha(1.0))
        .when(on, |track| track.justify_end())
        .child(div().size(px(16.0)).rounded(px(8.0)).bg(colors.paper.alpha(1.0)))
}

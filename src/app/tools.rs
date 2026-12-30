//! The Tools screen: six rooms of a mine, and a panel for the one that is open.

use std::{
    cell::Cell,
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, Bounds, ClipboardItem, ContentMask, Context, Corners, CursorStyle, Div, ElementInputHandler,
    EntityInputHandler, FontWeight, InteractiveElement as _, IntoElement as _, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point, RenderImage, Role, SharedString,
    ShapedLine, Stateful, StatefulInteractiveElement as _, Styled as _, TextAlign, TextRun,
    UTF16Selection, Window, canvas, div, fill, font, point, prelude::FluentBuilder as _, px, size, uniform_list,
};
use strata_core::{
    apps::{self, App, Plan},
    autopilot::{self, Clock},
    background::{self, Job},
    clean,
    copies::{self, Group},
    health::{self, Drive, Kind, Verdict},
    icons::{Icons, Picture},
    scan::BIN,
    startup,
    state::{self, Entry, Every, How, Settings},
    tray,
};

use super::{MARGIN, Strata, View, panel_frame, search::SearchText, size_bar, two_lines};
use crate::{
    format,
    palette::Palette,
    scene::{self, blocks::ink_on, mine::{self, Contents, MineScene, ROOMS}},
    widgets::{DISPLAY, TEXT, Icon, Spring, Tick, button, icon_button, quiet, solid, switch, tick_box, toggled},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Copies,
    Apps,
    Startup,
    Autopilot,
    History,
    Health,
}

impl Tool {
    pub const ALL: [Tool; ROOMS] =
        [Tool::Copies, Tool::Apps, Tool::Startup, Tool::Autopilot, Tool::History, Tool::Health];

    fn title(self) -> &'static str {
        match self {
            Tool::Copies => "Duplicates",
            Tool::Apps => "Apps",
            Tool::Startup => "Startup",
            Tool::Autopilot => "Autopilot",
            Tool::History => "History",
            Tool::Health => "Disk health",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Tool::Copies => {
                "Files over 1 MB in your own folders with exactly the same content. Projects and app data \
                 are left out."
            }
            Tool::Apps => {
                "Supported apps use their own uninstaller. Settings and data stay unless selected."
            }
            Tool::Startup => "What starts by itself when you log in. Switching it off removes nothing.",
            Tool::Autopilot => "What Strata does while its window is closed. All of it is off until you say so.",
            Tool::History => "What Strata removed, and when.",
            Tool::Health => "What the disks say about themselves. A warning comes before most failures, not all.",
        }
    }
}

/// How something ended, for a line in the panel.
#[derive(Clone)]
struct Note {
    good: bool,
    text: SharedString,
}

impl Note {
    fn new(good: bool, text: impl Into<SharedString>) -> Option<Self> {
        Some(Note { good, text: text.into() })
    }
}

#[derive(Default)]
struct Copies {
    looking: Option<Arc<copies::Progress>>,
    groups: Option<Vec<Group>>,
    /// The list as rows: a group, or a copy in it.
    rows: Vec<(usize, Option<usize>)>,
    removing: bool,
    removal_progress: Option<Arc<clean::Progress>>,
    note: Option<Note>,
}

#[derive(Default)]
struct Apps {
    list: Option<Arc<Vec<App>>>,
    loading: bool,
    search: SearchText,
    search_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    rows: Arc<Vec<usize>>,
    largest: u64,
    chosen: Option<usize>,
    plan: Option<Plan>,
    /// When "Uninstall" was pressed the first time.
    asking: Option<Instant>,
    removing: bool,
    note: Option<Note>,
    /// A safe command to copy when the desktop cannot authenticate. Never executed here.
    terminal: Option<String>,
    /// The icons found so far, by where the app comes from. None if an app has none.
    icons: HashMap<String, Option<Arc<RenderImage>>>,
    /// The icon of the chosen app, for the larger place above its details.
    portrait: Option<Arc<RenderImage>>,
}

impl Apps {
    fn refresh_rows(&mut self) {
        let query = self.search.text().to_lowercase();
        self.rows = Arc::new(self.list.as_ref().map_or_else(Vec::new, |list| {
            list.iter().enumerate().filter_map(|(ix, app)| {
                (query.is_empty() || app.name.to_lowercase().contains(&query)).then_some(ix)
            }).collect()
        }));
    }
    fn list_changed(&mut self) {
        self.largest = self.list.as_ref().and_then(|list| list.iter().filter_map(|app| app.size).max()).unwrap_or(1).max(1);
        self.refresh_rows();
    }
    fn clear_search(&mut self) {
        self.search.clear();
        self.refresh_rows();
    }

    fn uninstall_error(&mut self, error: apps::UninstallError) {
        self.terminal = None;
        match error {
            apps::UninstallError::Cancelled => {
                self.note = Note::new(false, "Uninstall cancelled. Leftovers were kept.");
            }
            apps::UninstallError::Authentication { reason, terminal } => {
                self.note = Note::new(false, format!("{reason}. Leftovers were kept. You can use a terminal to review the removal yourself."));
                self.terminal = Some(terminal);
            }
            apps::UninstallError::PlanChanged(mut current) => {
                // Keep the person's leftover selection, but require another
                // explicit confirmation of the new native package plan.
                if let Some(old) = self.plan.take() {
                    current.leftovers = old.leftovers;
                }
                self.plan = Some(current);
                self.note = Note::new(false, "The package removal plan changed. Review it again; leftovers were kept.");
            }
            apps::UninstallError::Failed(reason) => {
                // Package managers can report failure after some changes; don't claim
                // nothing was removed. We never clean leftovers on an unverified removal.
                self.note = Note::new(false, format!("Could not confirm uninstall. Leftovers were kept. {reason}"));
            }
        }
    }
}

#[cfg(test)]
mod uninstall_ui_tests {
    use super::*;

    #[test]
    fn errors_only_offer_a_terminal_for_auth_and_require_a_new_plan() {
        let mut state = Apps::default();
        state.uninstall_error(apps::UninstallError::Authentication {
            reason: "no agent".into(), terminal: "sudo /usr/bin/snap remove example".into(),
        });
        assert_eq!(state.terminal.as_deref(), Some("sudo /usr/bin/snap remove example"));
        assert!(state.note.as_ref().unwrap().text.to_string().contains("no agent"));

        state.uninstall_error(apps::UninstallError::Cancelled);
        assert!(state.terminal.is_none());
        assert!(state.note.as_ref().unwrap().text.to_string().contains("cancelled"));

        state.plan = Some(Plan { also: vec!["old".into()], ..Default::default() });
        state.uninstall_error(apps::UninstallError::PlanChanged(Plan {
            also: vec!["new".into()], ..Default::default()
        }));
        assert_eq!(state.plan.as_ref().unwrap().also, ["new"]);
        assert!(state.terminal.is_none());
        assert!(state.note.as_ref().unwrap().text.to_string().contains("Review it again"));

        state.uninstall_error(apps::UninstallError::Failed("package manager error".into()));
        assert!(state.terminal.is_none());
        assert!(state.note.as_ref().unwrap().text.to_string().contains("Could not confirm uninstall"));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod search_ui_tests {
    use super::*;

    fn app(name: &str, package: &str, bytes: u64) -> App {
        App { name: name.into(), note: String::new(), size: Some(bytes), keys: vec![],
            publisher: None, icons: vec![], source: apps::platform::Source::Apt { package: package.into() } }
    }

    #[test]
    fn search_rows_follow_current_query_and_installed_list() {
        let mut state = Apps::default();
        state.search.replace(None, "pa");
        state.refresh_rows(); // typing even before asynchronous listing completes
        assert!(state.rows.is_empty());
        state.list = Some(Arc::new(vec![app("Paint", "paint", 10),
            app("Terminal", "terminal", 50), app("Paint Studio", "studio", 40)]));
        state.list_changed();
        assert_eq!(state.rows.as_slice(), [0, 2]);
        assert_eq!(state.largest, 50);

        state.search.select_all();
        state.search.replace(None, "TERMINAL");
        state.refresh_rows();
        assert_eq!(state.rows.as_slice(), [1]);

        state.search.erase(true);
        state.refresh_rows();
        assert_eq!(state.rows.as_slice(), [1]);
        state.search.replace(None, "x");
        state.refresh_rows();
        assert!(state.rows.is_empty());
        state.clear_search();
        assert_eq!(state.rows.as_slice(), [0, 1, 2]);

        // An uninstall changes the list without allowing a stale row index to
        // refer to another app. Rebuilding is synchronous to the list update.
        state.list = Some(Arc::new(vec![app("Terminal", "terminal", 50)]));
        state.list_changed();
        assert_eq!(state.rows.as_slice(), [0]);
    }
}

/// How wide the icons are in the list, and above the details of an app.
const ICON: f32 = 32.0;
const PORTRAIT: f32 = 44.0;

fn source_key(app: &App) -> String {
    format!("{:?}", app.source)
}

fn to_image(picture: Picture) -> Option<Arc<RenderImage>> {
    let pixels = image::RgbaImage::from_raw(picture.side, picture.side, picture.pixels)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

pub struct Tools {
    /// Pixels of the screen to one of the layout.
    pub scale: f32,
    /// How much of the panel is out.
    pub out: f32,
    pub open: Option<Tool>,
    shown: Tool,
    pointer: Option<(f32, f32)>,
    hover: Option<usize>,
    glow: [Spring; ROOMS],
    pub slide: Spring,
    lift: Spring,
    rooms: [strata_core::map::Area; ROOMS],
    clock: f32,
    pub settings: Settings,
    copies: Copies,
    apps: Apps,
    startup: Option<Vec<startup::Entry>>,
    startup_note: Option<Note>,
    autopilot_note: Option<Note>,
    pub(super) history: Vec<Entry>,
    drives: Option<Vec<Drive>>,
}

impl Tools {
    pub fn new(settings: Settings) -> Self {
        Tools {
            scale: 1.0,
            out: 0.0,
            open: None,
            shown: Tool::Copies,
            pointer: None,
            hover: None,
            glow: [Spring::lively(0.0, 0.01); ROOMS],
            slide: Spring::calm(0.0, 0.002),
            lift: Spring::calm(mine::SURFACE + 34.0, 0.4),
            rooms: Default::default(),
            clock: 0.0,
            settings,
            copies: Copies::default(),
            apps: Apps::default(),
            startup: None,
            startup_note: None,
            autopilot_note: None,
            history: Vec::new(),
            drives: None,
        }
    }

    /// Moves on by `dt` seconds. Returns whether it is still moving.
    pub fn step(&mut self, dt: f32, still: bool, width: f32, height: f32, panel: f32, settled: f32) -> bool {
        self.slide.target = f32::from(self.open.is_some());
        self.out = self.slide.value().clamp(0.0, 1.0) * settled;
        let slide = self.out;
        self.rooms = mine::between(&mine::rooms(width, height), &mine::rooms(width - panel, height), slide);
        self.hover = self
            .pointer
            .and_then(|(x, y)| self.rooms.iter().position(|room| room.holds(x, y)));
        let chosen = self.open.map(|tool| tool as usize);
        for (ix, glow) in self.glow.iter_mut().enumerate() {
            glow.target = f32::from(self.hover == Some(ix) || chosen == Some(ix));
        }
        let stop = self.hover.or(chosen);
        self.lift.target = stop.map_or(mine::SURFACE + 36.0, |ix| self.rooms[ix].y + self.rooms[ix].h - 3.0);
        let mut moving = false;
        for spring in self.glow.iter_mut().chain([&mut self.slide, &mut self.lift]) {
            if still {
                spring.jump(spring.target);
            }
            moving |= spring.step(dt);
        }
        // The pulse in the last room beats while someone looks at it, and the shells sway while
        // the search runs.
        let alive = !still && (self.hover == Some(5) || chosen == Some(5) || self.copies.looking.is_some());
        if alive {
            self.clock += dt;
        }
        moving || alive || self.copies.looking.is_some()
    }

    /// The tool that was open last.
    pub(super) fn last(&self) -> Tool {
        self.shown
    }

    fn contents(&self) -> Contents {
        let largest = self.history.iter().map(|entry| entry.freed + entry.trashed).max().unwrap_or(1).max(1);
        let mut working = [false; ROOMS];
        working[0] = self.copies.looking.is_some();
        Contents {
            levers: self.startup.iter().flatten().map(|entry| entry.on).collect(),
            minutes: super::minutes_today(),
            autopilot: autopilot::supports_scheduling()&&self.settings.cleans_alone(),
            cores: self
                .history
                .iter()
                .take(6)
                .map(|entry| (entry.freed + entry.trashed) as f32 / largest as f32)
                .collect(),
            health: match self.verdict() {
                None | Some(Verdict::Unknown) => 0,
                Some(Verdict::Good) => 1,
                Some(Verdict::Watch) => 2,
                Some(Verdict::Failing) => 3,
            },
            working,
        }
    }

    pub fn history_changed(&mut self) {
        self.history = state::history();
    }

    fn verdict(&self) -> Option<Verdict> {
        self.drives.as_ref()?.iter().map(|drive| drive.verdict().0).max()
    }

    /// The line under the name of each room.
    fn fact(&self, tool: Tool) -> String {
        match tool {
            Tool::Copies => match (&self.copies.looking, &self.copies.groups) {
                (Some(_), _) => "Looking".into(),
                (None, Some(groups)) if groups.is_empty() => "None found".into(),
                (None, Some(groups)) => format!("{} to win back", format::bytes(wasted(groups))),
                _ => "Find files you have twice".into(),
            },
            Tool::Apps => match &self.apps.list {
                Some(list) => format!("{} installed", list.len()),
                None => "Uninstall without leftovers".into(),
            },
            Tool::Startup => match &self.startup {
                Some(list) if list.is_empty() => "Nothing starts by itself".into(),
                Some(list) => format!("{} of {} on", list.iter().filter(|entry| entry.on).count(), list.len()),
                None => "Starts at login".into(),
            },
            Tool::Autopilot if !autopilot::supports_scheduling() => "Manual cleanup".into(),
            Tool::Autopilot => match (self.settings.every, self.settings.below) {
                (Some(Every::Week), _) => "Cleans every week".into(),
                (Some(Every::Month), _) => "Cleans every month".into(),
                (None, Some(below)) => format!("Cleans below {below}% free"),
                (None, None) if self.settings.tray => "Tray icon on".into(),
                _ => "Off".into(),
            },
            Tool::History => match self.history.len() {
                0 => "Nothing yet".into(),
                count => format::plural(count, "cleanup", "cleanups"),
            },
            Tool::Health => match self.verdict() {
                None if self.drives.is_none() => "Asking the disks".into(),
                None | Some(Verdict::Unknown) => "No readings here".into(),
                Some(Verdict::Good) => "All good".into(),
                Some(Verdict::Watch) => "Worth watching".into(),
                Some(Verdict::Failing) => "Failing".into(),
            },
        }
    }
}

fn wasted(groups: &[Group]) -> u64 {
    groups.iter().map(|group| group.size * (group.copies.len() as u64 - 1)).sum()
}

fn rows_of(groups: &[Group]) -> Vec<(usize, Option<usize>)> {
    groups
        .iter()
        .enumerate()
        .flat_map(|(ix, group)| {
            std::iter::once((ix, None)).chain((0..group.copies.len()).map(move |copy| (ix, Some(copy))))
        })
        .collect()
}

fn shape_search(search: &SearchText, color: gpui::Hsla, window: &Window) -> ShapedLine {
    let text = if search.is_empty() { SharedString::from("Type to search") } else { SharedString::from(search.text().to_owned()) };
    window.text_system().shape_line(text.clone(), px(14.0), &[TextRun {
        len: text.len(), font: font(TEXT), color, ..Default::default()
    }], None)
}
fn search_shift(line: &ShapedLine, cursor: usize, width: Pixels) -> Pixels {
    let needed = line.x_for_index(cursor) + px(3.0) - width;
    if needed <= px(0.0) { return px(0.0); }
    // Scroll to a glyph boundary so a long query doesn't leave a partial
    // character at the left edge of the field. The caret still fits.
    line.runs.iter().flat_map(|run| run.glyphs.iter())
        .map(|glyph| glyph.position.x).filter(|x| *x >= needed)
        .fold(line.width, |edge, x| edge.min(x))
}

impl EntityInputHandler for Strata {
    fn accepts_text_input(&self, window: &mut Window, _: &mut Context<Self>) -> bool {
        self.app_search_available() && self.search_focus.is_focused(window)
    }
    fn text_for_range(&mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>,
                      _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        if !self.app_search_available() { return None; }
        let search = &self.tools.apps.search;
        let bytes = search.from_utf16(range);
        *adjusted = Some(search.to_utf16(bytes.clone()));
        Some(search.text()[bytes].to_owned())
    }
    fn selected_text_range(&mut self, _: bool, window: &mut Window,
                           cx: &mut Context<Self>) -> Option<UTF16Selection> {
        if !self.accepts_text_input(window, cx) { return None; }
        let search = &self.tools.apps.search;
        Some(UTF16Selection { range: search.to_utf16(search.selection()), reversed: search.reversed() })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.app_search_available().then(|| self.tools.apps.search.marked_utf16()).flatten()
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.tools.apps.search.unmark();
        cx.notify();
    }
    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str,
                             window: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_text_input(window, cx) { return; }
        let search = &mut self.tools.apps.search;
        let before = search.text().to_owned();
        search.replace(range, text);
        if before != search.text() { self.tools.apps.refresh_rows(); }
        cx.notify();
    }
    fn replace_and_mark_text_in_range(&mut self, range: Option<Range<usize>>, text: &str,
        selected: Option<Range<usize>>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_text_input(window, cx) { return; }
        let search = &mut self.tools.apps.search;
        let before = search.text().to_owned();
        search.mark(range, text, selected);
        if before != search.text() { self.tools.apps.refresh_rows(); }
        cx.notify();
    }
    fn bounds_for_range(&mut self, range: Range<usize>, bounds: Bounds<Pixels>,
                        window: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        if !self.app_search_available() { return None; }
        let search = &self.tools.apps.search;
        let line = shape_search(search, Default::default(), window);
        let shift = search_shift(&line, search.head(), bounds.size.width);
        let bytes = search.from_utf16(range);
        let x = |i| (line.x_for_index(i)-shift).max(px(0.0)).min(bounds.size.width);
        let (x1, x2) = (x(bytes.start), x(bytes.end));
        Some(Bounds::new(point(bounds.origin.x+x1.min(x2), bounds.origin.y),
            size((x2-x1).max(px(1.0)),bounds.size.height)))
    }
    fn character_index_for_point(&mut self, point: Point<Pixels>, window: &mut Window,
                                 _: &mut Context<Self>) -> Option<usize> {
        if !self.app_search_available() { return None; }
        let byte = self.search_index_at(point, window);
        Some(self.tools.apps.search.to_utf16(byte..byte).start)
    }
    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.accepts_text_input(window, cx) {
            self.tools.apps.search.set_selection_utf16(range);
            cx.notify();
        }
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        self.app_search_available().then(|| self.tools.apps.search.text().encode_utf16().count())
    }
}

// ---- What the tools do

impl Strata {
    pub(super) fn open_tools(&mut self, cx: &mut Context<Self>) {
        self.tools.history = state::history();
        match Settings::load_checked(){
            Ok(settings)=>{
                if let Some(night)=settings.night{self.night.target=f32::from(night);}
                self.tools.settings=settings;
            }
            Err(error)=>self.preference_error=Some(format!("Could not read preferences: {error}").into()),
        }
        cx.spawn(async move |this, cx| {
            let entries = cx.background_executor().spawn(async { startup::list() }).await;
            let _ = this.update(cx, |this, cx| {
                this.tools.startup = Some(entries);
                cx.notify();
            });
            let drives = cx.background_executor().spawn(async { health::drives() }).await;
            let _ = this.update(cx, |this, cx| {
                this.tools.drives = Some(drives);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_tool(&mut self, tool: Option<Tool>, cx: &mut Context<Self>) {
        self.tools.open = tool;
        if let Some(tool) = tool {
            self.tools.shown = tool;
            if tool == Tool::Apps {
                self.load_apps(cx);
            }
        }
        cx.notify();
    }

    /// Esc: out of an app, then out of the panel.
    pub(super) fn leave_tool(&mut self, cx: &mut Context<Self>) {
        let apps = &mut self.tools.apps;
        if self.tools.open == Some(Tool::Apps) && !apps.removing {
            if apps.chosen.take().is_some() {
                (apps.plan, apps.asking) = (None, None);
                return cx.notify();
            }
            if !apps.search.is_empty() {
                apps.clear_search();
                return cx.notify();
            }
        }
        self.open_tool(None, cx);
    }

    fn app_search_available(&self) -> bool {
        self.view == View::Tools && self.tools.open == Some(Tool::Apps)
            && self.tools.apps.chosen.is_none() && !self.tools.apps.removing
    }

    pub(super) fn focus_tool_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.app_search_available() {
            window.focus(&self.focus, cx);
            return;
        }
        if self.search_focus.is_focused(window) { return; }
        // Open Apps and return from details with the search ready to type.
        // GPUI must first mount the field and its native input handler; focusing
        // a newly remounted handle in the old rendered frame can lose input.
        // Keep the root ready for the very first key, then focus after rendering.
        window.focus(&self.focus, cx);
        cx.on_next_frame(window, |this, window, cx| {
            if this.app_search_available() && this.focus.is_focused(window) {
                window.focus(&this.search_focus, cx);
                cx.notify();
            }
        });
    }

    /// Consume editing shortcuts here, but let printable keys propagate to
    /// the platform's text input handler, including native IME commits.
    pub(super) fn app_search_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.app_search_available() { return false; }
        let direct = !self.search_focus.is_focused(window);
        if direct && !self.focus.is_focused(window) { return false; }
        if direct { window.focus(&self.search_focus, cx); }
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let search = &mut self.tools.apps.search;
        let before = search.text().to_owned();
        let handled = if (mods.control || mods.platform) && !mods.alt {
            match key {
                "a" => { search.select_all(); true }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        search.replace(None, &text);
                    }
                    true
                }
                "c" | "x" => {
                    if !search.selection().is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(search.selected_text().to_owned()));
                        if key == "x" { search.erase(true); }
                    }
                    true
                }
                _ => false,
            }
        } else if !mods.control && !mods.platform && !mods.alt {
            match key {
                "backspace" => { search.erase(true); true }
                "delete" => { search.erase(false); true }
                "left" | "right" | "home" | "end" => { search.move_caret(key, mods.shift); true }
                // Filtering is live. Enter must not activate any uninstall control.
                "enter" => true,
                _ if direct => {
                    // The just-focused field may not have painted its native handler yet.
                    if let Some(text) = event.keystroke.key_char.as_deref() {
                        search.replace(None, text);
                        true
                    } else { false }
                }
                _ => false,
            }
        } else { false };
        if handled {
            if before != search.text() {
                self.tools.apps.refresh_rows();
                window.notify_text_input_changed(&self.search_focus);
            }
            window.notify_text_selection_changed(&self.search_focus);
            cx.stop_propagation();
            cx.notify();
        } else if direct { cx.notify(); }
        // No global "1", "2", "n" or other app shortcut while editing.
        // Unhandled printable input remains available for the native handler.
        true
    }

    fn look_for_copies(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.env.clone() else {
            return;
        };
        let progress = Arc::<copies::Progress>::default();
        self.tools.copies = Copies { looking: Some(progress.clone()), ..Copies::default() };
        cx.spawn(async move |this, cx| {
            let work = progress.clone();
            let groups = cx.background_executor().spawn(async move { copies::find(&env, &work) }).await;
            let _ = this.update(cx, |this, cx| {
                this.tools.copies.looking = None;
                if !progress.cancel.load(Relaxed) {
                    this.tools.copies.rows = rows_of(&groups);
                    this.tools.copies.groups = Some(groups);
                }
                super::give_back_memory();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ticks every copy but the first of each group, or none if they all are already.
    fn tick_copies(&mut self, cx: &mut Context<Self>) {
        for group in self.tools.copies.groups.iter_mut().flatten() {
            for (ix, copy) in group.copies.iter_mut().enumerate() {
                copy.ticked = ix > 0;
            }
        }
        cx.notify();
    }

    fn untick_copies(&mut self, cx: &mut Context<Self>) {
        for copy in self.tools.copies.groups.iter_mut().flatten().flat_map(|group| &mut group.copies) {
            copy.ticked = false;
        }
        cx.notify();
    }

    fn remove_copies(&mut self, cx: &mut Context<Self>) {
        let (Some(env), Some(groups)) = (self.env.clone(), self.tools.copies.groups.clone()) else {
            return;
        };
        if self.tools.copies.removing {
            return;
        }
        self.tools.copies.removing = true;
        let progress=Arc::new(clean::Progress::default());
        self.tools.copies.removal_progress=Some(progress.clone());
        cx.spawn(async move |this, cx| {
            let (gone, entry, kept, stopped) = cx
                .background_executor()
                .spawn(async move {
                    let gone = copies::remove(&env, &groups, &progress);
                    let mut entry = autopilot::entry(How::Copies, &[], &gone, &progress);
                    entry.what.insert(format::plural(gone.len(), "copy", "copies"), entry.trashed);
                    let _ = state::remember(&entry);
                    let kept = progress.skipped.lock().unwrap().first().map(|skipped| skipped.reason.clone());
                    (gone, entry, kept, progress.cancel.load(Relaxed))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let copies = &mut this.tools.copies;
                copies.removing = false;
                copies.removal_progress=None;
                if let Some(groups) = &mut copies.groups {
                    for group in groups.iter_mut() {
                        group.copies.retain(|copy| !gone.contains(&copy.path));
                    }
                    groups.retain(|group| group.copies.len() > 1);
                    copies.rows = rows_of(groups);
                }
                let moved = format!("{}{} moved to {BIN}.", if stopped {"Stopped. "}else{""}, format::bytes(entry.trashed));
                copies.note = match kept {
                    Some(reason) => {
                        Note::new(false, format!("{moved} {} stayed: {reason}.", format::count(entry.kept.into())))
                    }
                    None => Note::new(true, moved),
                };
                this.tools.history = state::history();
                this.read_disk();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_apps(&mut self, cx: &mut Context<Self>) {
        if self.tools.apps.loading || self.tools.apps.list.is_some() {
            return;
        }
        self.tools.apps.loading = true;
        cx.spawn(async move |this, cx| {
            let list = cx.background_executor().spawn(async { apps::list() }).await;
            let _ = this.update(cx, |this, cx| {
                this.tools.apps.loading = false;
                this.tools.apps.list = Some(Arc::new(list));
                this.tools.apps.list_changed();
                this.load_icons(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The largest apps are on top, so theirs come first. A few at a time, so that they show early.
    fn load_icons(&mut self, cx: &mut Context<Self>) {
        let Some(list) = self.tools.apps.list.clone() else {
            return;
        };
        let side = (ICON * self.tools.scale).round() as u32;
        cx.spawn(async move |this, cx| {
            let apps = list.clone();
            let icons = cx.background_executor().spawn(async move { Icons::new(&apps, side) }).await;
            let icons = Arc::new(icons);
            const STEP: usize = 12;
            for from in (0..list.len()).step_by(STEP) {
                let (apps, icons) = (list.clone(), icons.clone());
                let found = cx
                    .background_executor()
                    .spawn(async move {
                        let part = apps.iter().skip(from).take(STEP);
                        part.map(|app| (source_key(app), icons.load(app).and_then(to_image))).collect::<Vec<_>>()
                    })
                    .await;
                let going = this.update(cx, |this, cx| {
                    this.tools.apps.icons.extend(found);
                    cx.notify();
                });
                if going.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// The icon of an app, or its first letter while there is none.
    fn app_icon(&self, app: &App, image: Option<&Arc<RenderImage>>, side: f32, colors: &Palette) -> Div {
        let place = div().flex_none().size(px(side));
        if let Some(image) = image.cloned() {
            return place.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        // On whole pixels of the screen the icon stays as sharp as its file.
                        let scale = window.scale_factor();
                        let whole = |at: gpui::Pixels| px((f32::from(at) * scale).round() / scale);
                        let at = point(whole(bounds.origin.x), whole(bounds.origin.y));
                        let bounds = Bounds { origin: at, size: size(px(side), px(side)) };
                        let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
                    },
                )
                .size_full(),
            );
        }
        let sum = app.name.bytes().fold(0usize, |sum, byte| sum * 31 % 997 + usize::from(byte));
        let color = colors.layers[sum % colors.layers.len()];
        let letter = app.name.chars().find(|letter| letter.is_alphanumeric()).unwrap_or('?');
        place
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(side * 0.22))
            .bg(color.alpha(1.0))
            .text_color(ink_on(color, colors).alpha(1.0))
            .font_family(DISPLAY)
            .text_size(px(side * 0.56))
            .line_height(px(side * 0.6))
            .child(letter.to_uppercase().to_string())
    }

    fn choose_app(&mut self, ix: usize, cx: &mut Context<Self>) {
        let (Some(env), Some(list)) = (self.env.clone(), self.tools.apps.list.clone()) else {
            return;
        };
        let apps = &mut self.tools.apps;
        if apps.removing { return; }
        (apps.chosen, apps.plan, apps.asking, apps.note, apps.terminal) = (Some(ix), None, None, None, None);
        let old = apps.portrait.take();
        if let Some(old) = old {
            cx.drop_image(old, None);
        }
        let (all, side) = (list.clone(), (PORTRAIT * self.tools.scale).round() as u32);
        cx.spawn(async move |this, cx| {
            let find = async move {
                let app = &all[ix];
                Icons::new(std::slice::from_ref(app), side).load(app).and_then(to_image)
            };
            let image = cx.background_executor().spawn(find).await;
            let _ = this.update(cx, |this, cx| {
                if this.tools.apps.chosen == Some(ix) {
                    this.tools.apps.portrait = image;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let plan =
                cx.background_executor().spawn(async move { apps::plan(&env, &list[ix], &list) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.tools.apps.chosen == Some(ix) {
                    this.tools.apps.plan = Some(plan);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn uninstall(&mut self, cx: &mut Context<Self>) {
        let apps = &mut self.tools.apps;
        let (Some(env), Some(list), Some(ix), Some(plan)) =
            (self.env.clone(), apps.list.clone(), apps.chosen, apps.plan.clone())
        else {
            return;
        };
        // A double click on the first button must not answer the question that takes its place.
        let meant = apps.asking.is_some_and(|since| since.elapsed() > Duration::from_millis(500));
        if apps.removing || plan.refused.is_some() || !meant {
            return;
        }
        (apps.removing, apps.asking, apps.note, apps.terminal) = (true, None, None, None);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let app = &list[ix];
                    apps::uninstall_checked(app, &plan)?;
                    // Only now that the app is gone, and only what was ticked.
                    let leftovers: Vec<_> =
                        plan.leftovers.into_iter().filter(|item| item.selected).collect();
                    let progress = clean::Progress::default();
                    let gone = clean::run(&env, &leftovers, &progress);
                    let mut entry = autopilot::entry(How::Uninstall, &[], &gone, &progress);
                    entry.freed = app.size.unwrap_or(0);
                    entry.what = [(app.name.clone(), entry.freed + entry.trashed)].into();
                    let _ = state::remember(&entry);
                    Ok::<_, apps::UninstallError>((app.name.clone(), entry))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let apps = &mut this.tools.apps;
                apps.removing = false;
                match result {
                    Ok((name, entry)) => {
                        let mut text = format!("{name} is gone.");
                        if entry.trashed > 0 {
                            text += &format!(" {} of leftovers moved to {BIN}.", format::bytes(entry.trashed));
                        }
                        if entry.kept > 0 {
                            text += &format!(" {} stayed.", format::plural(entry.kept as usize, "leftover", "leftovers"));
                        }
                        let list = apps.list.take().map(|list| {
                            let mut list = Arc::unwrap_or_clone(list);
                            list.remove(ix);
                            Arc::new(list)
                        });
                        let icons = std::mem::take(&mut apps.icons);
                        *apps = Apps { list, icons, note: Note::new(true, text), ..Apps::default() };
                        apps.list_changed();
                        this.tools.history = state::history();
                        this.read_disk();
                    }
                    Err(error) => apps.uninstall_error(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn switch_startup(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.tools.startup.as_mut().and_then(|list| list.get_mut(ix)) else {
            return;
        };
        self.tools.startup_note = match startup::set(entry, !entry.on) {
            Ok(()) => {
                entry.on = !entry.on;
                None
            }
            Err(reason) => Note::new(false, format!("{} didn't change. {reason}.", entry.name)),
        };
        cx.notify();
    }

    /// Changes the settings, and what the system runs for them. Nothing changes if that fails.
    fn change_settings(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let before = self.tools.settings.clone();
        let mut after = before.clone();
        change(&mut after);
        let result=(||{
            // Do not hold the preferences lock while native service setup
            // may be waiting on the operating system. Persist only the fields
            // this interaction changed, against the latest saved preferences.
            let old=Settings::load_checked()?;
            let mut desired=old.clone();
            desired.apply_diff(&before,&after);
            if autopilot::supports_scheduling() && desired.cleans_alone() && !old.cleans_alone() {
                Clock { since: strata_core::scan::now(), ..Clock::load() }.save()?;
            }
            if autopilot::supports_scheduling() && desired.cleans_alone()!=old.cleans_alone(){background::set(Job::Tidy,desired.cleans_alone())?;}
            if desired.tray!=old.tray{background::set(Job::Tray,desired.tray)?;}
            Settings::update(|current|{current.apply_diff(&before,&after);Ok(())})
        })();
        self.tools.autopilot_note=match result{
            Ok(saved)=>{
                let start_tray=saved.tray&&!before.tray;
                self.tools.settings=saved;
                if start_tray {background::start_tray().err().and_then(|e|Note::new(false,format!("Preference saved, but the tray could not start: {e}.")))}
                else{None}
            }
            Err(error)=>Note::new(false,format!("Could not save preferences. {error}.")),
        };
        cx.notify();
    }
}

// ---- How it looks

impl Strata {
    pub(super) fn tools_view(
        &self,
        shift: f32,
        width: f32,
        height: f32,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let tools = &self.tools;
        let slide = tools.out;
        let mine = MineScene {
            width,
            height,
            rooms: tools.rooms,
            glow: std::array::from_fn(|ix| tools.glow[ix].value().clamp(0.0, 1.0)),
            lift: tools.lift.value(),
            clock: tools.clock,
            contents: tools.contents(),
        };
        let palette = *colors;
        let cleared: u64 = tools.history.iter().map(|entry| entry.freed + entry.trashed).sum();
        let (figure, about) = match tools.history.last() {
            Some(first) => (
                format::headline(cleared as f64),
                format!("cleared since {}", super::day(first.when)),
            ),
            None => ("Tools".into(), "Six more ways to keep this computer light".into()),
        };
        div()
            .absolute()
            .top_0()
            .left(px(shift))
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let x: f32 = bounds.origin.x.into();
                        scene::shifted(x, || mine::paint(window, &mine, &palette));
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(MARGIN))
                    .top(px(66.0))
                    .child(
                        div()
                            .font_family(DISPLAY)
                            .text_size(px(96.0))
                            .line_height(px(90.0))
                            .whitespace_nowrap()
                            .child(figure),
                    )
                    .child(div().pl(px(1.0)).text_size(px(16.0)).whitespace_nowrap().child(about)),
            )
            .children(Tool::ALL.map(|tool| self.room(tool, colors, cx)))
            .when(slide > 0.002, |page| {
                page.child(
                    panel_frame(colors, self.side.width, slide, self.panel_top)
                        .child(self.tool_panel(tools.shown, colors, cx)),
                )
            })
            .child(self.grip(View::Tools, slide * self.side.width, width, colors, cx))
    }

    fn room(&self, tool: Tool, colors: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let area = self.tools.rooms[tool as usize];
        let ring = colors.glow;
        div()
            .id(("room", tool as usize))
            .role(Role::Button)
            .aria_label(tool.title())
            .tab_index(0)
            .absolute()
            .left(px(area.x))
            .top(px(area.y))
            .w(px(area.w))
            .h(px(area.h))
            .rounded(px(10.0))
            .overflow_hidden()
            .cursor(CursorStyle::PointingHand)
            .focus_visible(move |style| style.border_2().border_color(ring.alpha(0.9)))
            .text_color(colors.on_rock.alpha(1.0))
            .px(px(16.0))
            .pt(px(12.0))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.tools.pointer = Some((event.position.x.into(), event.position.y.into()));
                cx.notify();
            }))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !inside {
                    this.tools.pointer = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                let tool = (this.tools.open != Some(tool)).then_some(tool);
                this.open_tool(tool, cx);
                this.focus_tool_input(window, cx);
            }))
            .child(
                div().font_family(DISPLAY).text_size(px(21.0)).whitespace_nowrap().child(tool.title()),
            )
            .child(
                div()
                    .pt(px(1.0))
                    .text_size(px(13.5))
                    .text_color(colors.on_rock.alpha(0.82))
                    .truncate()
                    .child(self.tools.fact(tool)),
            )
    }

    fn tool_panel(&self, tool: Tool, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let body = div().flex().flex_col().size_full();
        if tool == Tool::Apps && self.tools.apps.chosen.is_some() {
            return self.app_panel(body, colors, cx);
        }
        let head = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(px(24.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .font_family(DISPLAY)
                            .text_size(px(27.0))
                            .whitespace_nowrap()
                            .child(tool.title()),
                    )
                    .child(
                        icon_button("tool-close", "Close panel", Icon::Chevron, colors.ink)
                            .tab_index(0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_tool(None, cx);
                                this.focus_tool_input(window, cx);
                            })),
                    ),
            )
            .child(muted(tool.about(), colors).pt(px(8.0)).pb(px(16.0)));
        let body = body.child(head);
        match tool {
            Tool::Copies => self.copies_panel(body, colors, cx),
            Tool::Apps => self.apps_panel(body, colors, cx),
            Tool::Startup => self.startup_panel(body, colors, cx),
            Tool::Autopilot => self.autopilot_panel(body, colors, cx),
            Tool::History => self.history_panel(body, colors, cx),
            Tool::Health => self.health_panel(body, colors, cx),
        }
    }

    fn copies_panel(&self, body: Div, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let state = &self.tools.copies;
        if let Some(progress) = &state.looking {
            let (read, all) = (progress.read.load(Relaxed), progress.to_read.load(Relaxed));
            let text = if all > 0 {
                format!("Comparing content: {} of {}", format::bytes(read), format::bytes(all))
            } else {
                format!("{} files seen", format::count(progress.files.load(Relaxed)))
            };
            let share = if all > 0 { read as f32 / all as f32 } else { 0.0 };
            return body.child(
                foot(colors)
                    .child(div().relative().h(px(14.0)).child(size_bar(share, colors.layers[1], 0.0, colors).right_0()))
                    .child(muted(text, colors).pb(px(12.0)))
                    .child(quiet(button("copies-stop", "Stop"), colors).on_click(cx.listener(|this, _, _, _| {
                        if let Some(progress) = &this.tools.copies.looking {
                            progress.cancel.store(true, Relaxed);
                        }
                    }))),
            );
        }
        let Some(groups) = &state.groups else {
            return body.child(foot(colors).child(
                solid(button("copies-look", "Look for duplicates"), colors)
                    .on_click(cx.listener(|this, _, _, cx| this.look_for_copies(cx))),
            ));
        };
        let body = body.children(state.note.as_ref().map(|note| note_line(note, colors)));
        if groups.is_empty() {
            return body.child(
                foot(colors).child(muted("Every file over 1 MB is there once.", colors).pb(px(14.0))).child(
                    quiet(button("copies-again", "Look again"), colors)
                        .on_click(cx.listener(|this, _, _, cx| this.look_for_copies(cx))),
                ),
            );
        }
        let ticked: usize = groups.iter().map(Group::ticked).sum();
        let bytes: u64 = groups.iter().map(|group| group.size * group.ticked() as u64).sum();
        let palette = *colors;
        body.child(
            self.listed("copies-bar", 0, uniform_list(
                "copies",
                state.rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|row| this.copy_row(row, &palette, cx)).collect::<Vec<_>>()
                }),
            ), colors, cx)
            ,
        )
        .child(
            foot(colors)
                .pt(px(12.0))
                .pb(px(18.0))
                .flex()
                .gap(px(10.0))
                .child(if ticked == 0 {
                    quiet(button("copies-tick", "Tick all but one of each"), colors)
                        .flex_1()
                        .on_click(cx.listener(|this, _, _, cx| this.tick_copies(cx)))
                } else {
                    let label = if state.removing {
                        "Moving".to_string()
                    } else {
                        format!("Move {} to {BIN}", format::bytes(bytes))
                    };
                    solid(button("copies-remove", label), colors)
                        .flex_1()
                        .px(px(8.0))
                        .on_click(cx.listener(|this, _, _, cx| this.remove_copies(cx)))
                })
                .when(state.removing, |row| row.child(quiet(button("copies-stop","Stop"),colors).on_click(cx.listener(|this,_,_,cx| { if let Some(progress)=&this.tools.copies.removal_progress { progress.cancel.store(true,Relaxed); } cx.notify(); }))))
                .when(ticked > 0 && !state.removing, |row| {
                    row.child(
                        quiet(button("copies-none", "Untick"), colors)
                            .px(px(14.0))
                            .on_click(cx.listener(|this, _, _, cx| this.untick_copies(cx))),
                    )
                }),
        )
    }

    fn copy_row(&self, row: usize, colors: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let height = px(44.0);
        let blank = || div().h(height).into_any_element();
        let state = &self.tools.copies;
        let Some(&(group_ix, copy_ix)) = state.rows.get(row) else {
            return blank();
        };
        let Some(group) = state.groups.as_ref().and_then(|groups| groups.get(group_ix)) else {
            return blank();
        };
        let name = |ix: usize| {
            let path = &group.copies[ix].path;
            path.file_name().unwrap_or_default().to_string_lossy().into_owned()
        };
        let Some(ix) = copy_ix else {
            return div()
                .h(height)
                .px(px(24.0))
                .pt(px(14.0))
                .flex()
                .gap(px(10.0))
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().flex_1().min_w_0().truncate().child(name(0)))
                .child(
                    div()
                        .flex_none()
                        .child(format!("{} × {}", group.copies.len(), format::bytes(group.size))),
                )
                .into_any_element();
        };
        let Some(copy) = group.copies.get(ix) else {
            return blank();
        };
        let ink = colors.ink;
        let path = copy.path.clone();
        let folder = copy.path.parent().map(|parent| match &self.env {
            Some(env) => strata_core::scan::display_path(parent, &env.home),
            None => parent.display().to_string(),
        });
        let tick = if copy.ticked { Tick::On } else { Tick::Off };
        div()
            .id(("copy-row", row))
            .h(height)
            .px(px(12.0))
            .child(
                div()
                    .id(("copy-hit", row))
                    .role(Role::CheckBox)
                    .aria_label(name(ix))
                    .aria_toggled(toggled(tick))
                    .h(px(42.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .rounded(px(6.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(ink.alpha(0.06)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(group) =
                            this.tools.copies.groups.as_mut().and_then(|groups| groups.get_mut(group_ix))
                        {
                            group.flip(ix);
                            cx.notify();
                        }
                    }))
                    .child(tick_box(tick, ink, colors.paper))
                    .child(two_lines(folder.unwrap_or_default(), if ix == 0 { format!("{}, the one to keep", name(0)) } else { name(ix) }, colors))
                    .child(
                        icon_button(("copy-show", row), "Show in Files", Icon::Open, colors.muted)
                            .mr(px(-8.0))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::desktop::reveal(path.clone());
                            }),
                    ),
            )
            .into_any_element()
    }

    fn app_search_field(&self, colors: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let snapshot = self.tools.apps.search.clone();
        let geometry = self.tools.apps.search_bounds.clone();
        let focus = self.search_focus.clone();
        let entity = cx.entity();
        let palette = *colors;
        let field = div().id("apps-search").track_focus(&self.search_focus).tab_index(0)
            .role(Role::TextInput).aria_label("Search installed apps")
            .cursor(CursorStyle::IBeam).flex_1().min_w_0().h_full().px(px(12.0))
            .rounded(px(7.0)).overflow_hidden()
            .focus_visible(move |style| style.border_1().border_color(palette.glow.alpha(0.9)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if !this.app_search_available() { return; }
                let index = this.search_index_at(event.position, window);
                this.tools.apps.search.set_caret(index, event.modifiers.shift);
                window.focus(&this.search_focus, cx);
                window.request_virtual_keyboard();
                window.notify_text_selection_changed(&this.search_focus);
                cx.stop_propagation();
                cx.notify();
            }))
            .child(canvas(|_, _, _| {}, move |bounds, _, window, cx| {
                geometry.set(Some(bounds));
                let focused = focus.is_focused(window);
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                let color = if snapshot.is_empty() { palette.muted.alpha(1.0) } else { palette.ink.alpha(1.0) };
                let line = shape_search(&snapshot, color, window);
                let shift = search_shift(&line, snapshot.head(), bounds.size.width);
                let line_height = px(20.0);
                let origin = point(bounds.origin.x - shift,
                    bounds.origin.y + (bounds.size.height - line_height) / 2.0);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let range = snapshot.selection();
                    if focused && !range.is_empty() {
                        let (x1, x2) = (line.x_for_index(range.start), line.x_for_index(range.end));
                        window.paint_quad(fill(Bounds::new(point(origin.x+x1.min(x2),origin.y),
                            size(x1.max(x2)-x1.min(x2),line_height)), palette.glow.alpha(0.32)));
                    }
                    let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                    if focused {
                        if let Some(marked) = snapshot.marked_utf16() {
                            let r = snapshot.from_utf16(marked);
                            let (x1, x2) = (line.x_for_index(r.start), line.x_for_index(r.end));
                            window.paint_quad(fill(Bounds::new(point(origin.x+x1.min(x2),origin.y+line_height-px(1.0)),
                                size(x1.max(x2)-x1.min(x2),px(1.0))), palette.ink.alpha(1.0)));
                        }
                        let x = origin.x + line.x_for_index(snapshot.head());
                        window.paint_quad(fill(Bounds::new(point(x, origin.y+px(2.0)),
                            size(px(1.5), line_height-px(4.0))), palette.ink.alpha(1.0)));
                    }
                });
            }).size_full());
        div().mx(px(24.0)).mb(px(8.0)).h(px(36.0)).flex().flex_none().items_center()
            .rounded(px(7.0)).bg(colors.well.alpha(1.0))
            .child(field)
            .when(!self.tools.apps.search.is_empty(), |row| row.child(
                icon_button("apps-search-clear", "Clear search", Icon::Close, colors.muted)
                    .tab_index(0)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.tools.apps.clear_search();
                        this.focus_tool_input(window, cx);
                        window.notify_text_input_changed(&this.search_focus);
                        window.notify_text_selection_changed(&this.search_focus);
                        cx.notify();
                    })),
            ))
            .into_any_element()
    }

    fn search_index_at(&self, position: Point<Pixels>, window: &Window) -> usize {
        let search = &self.tools.apps.search;
        let Some(bounds) = self.tools.apps.search_bounds.get() else { return search.text().len(); };
        let line = shape_search(search, Default::default(), window);
        let shift = search_shift(&line, search.head(), bounds.size.width);
        let mut index = line.closest_index_for_x(position.x - bounds.origin.x + shift).min(search.text().len());
        while !search.text().is_char_boundary(index) { index -= 1; }
        index
    }

    fn apps_panel(&self, body: Div, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let state = &self.tools.apps;
        let body = body.children(state.note.as_ref().map(|note| note_line(note, colors)))
            .child(self.app_search_field(colors, cx));
        let Some(list) = &state.list else {
            return body.child(muted("Reading the list of apps", colors).px(px(24.0)));
        };
        let rows = state.rows.clone();
        let largest = state.largest.max(1);
        let none = rows.is_empty();
        let palette = *colors;
        body.when(none, |body| {
                body.child(
                    muted(
                        if list.is_empty() { "No apps that Strata can remove here." } else { "No app with that name." },
                        colors,
                    )
                    .px(px(24.0)),
                )
            })
            .child(
                self.listed("apps-bar", 0, uniform_list(
                    "apps",
                    rows.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range.map(|row| this.app_row(rows[row], largest, &palette, cx)).collect::<Vec<_>>()
                    }),
                ), colors, cx)
                ,
            )
            .when(cfg!(windows), |body| {
                body.child(
                    foot(colors).pt(px(8.0)).pb(px(14.0)).child(muted(
                        "Apps from the Microsoft Store are in Windows Settings, under Apps.",
                        colors,
                    )),
                )
            })
    }

    fn app_row(&self, ix: usize, largest: u64, colors: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(app) = self.tools.apps.list.as_ref().and_then(|list| list.get(ix)) else {
            return div().h(px(54.0)).into_any_element();
        };
        let ink = colors.ink;
        let icon = match self.tools.apps.icons.get(&source_key(app)) {
            Some(image) => self.app_icon(app, image.as_ref(), ICON, colors),
            // Not looked for yet. A letter would only flash.
            None => div().flex_none().size(px(ICON)).rounded(px(7.0)).bg(ink.alpha(0.06)),
        };
        div()
            .h(px(54.0))
            .w_full()
            .px(px(12.0))
            .child(
                div()
                    .id(("app", ix))
                    .role(Role::Button)
                    .aria_label(app.name.clone())
                    .relative()
                    .h(px(52.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .rounded(px(6.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(ink.alpha(0.06)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus.clone(), cx);
                        this.choose_app(ix, cx)
                    }))
                    .child(icon)
                    .child(two_lines(app.name.clone(), app.note.clone(), colors))
                    .children(app.size.map(|size| {
                        div()
                            .flex_none()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format::bytes(size))
                    }))
                    .child(size_bar(app.size.unwrap_or(0) as f32 / largest as f32, colors.layers[1], 12.0, colors)),
            )
            .into_any_element()
    }

    fn app_panel(&self, body: Div, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let state = &self.tools.apps;
        let Some(app) = state.chosen.and_then(|ix| state.list.as_ref()?.get(ix)) else {
            return body;
        };
        let small = state.icons.get(&source_key(app)).and_then(Option::as_ref);
        let body = body
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .pl(px(12.0))
                    .pr(px(24.0))
                    .gap(px(4.0))
                    .child(
                        icon_button("app-back", "Back to the list", Icon::Back, colors.ink)
                            .tab_index(0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.leave_tool(cx);
                                this.focus_tool_input(window, cx);
                            })),
                    )
                    .child(self.app_icon(app, state.portrait.as_ref().or(small), PORTRAIT, colors))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(10.0))
                            .child(
                                div()
                                    .font_family(DISPLAY)
                                    .text_size(px(22.0))
                                    .line_height(px(26.0))
                                    .truncate()
                                    .child(app.name.clone()),
                            )
                            .child(
                                muted(
                                    match app.size {
                                        Some(size) => format!("{}, {}", app.note, format::bytes(size)),
                                        None => app.note.clone(),
                                    },
                                    colors,
                                )
                                .truncate(),
                            ),
                    )
                    .pb(px(14.0)),
            )
            .children(state.note.as_ref().map(|note| note_line(note, colors)));
        let body = if let Some(command) = &state.terminal {
            let command = command.clone();
            body.child(div().px(px(24.0)).pb(px(12.0)).child(
                quiet(button("copy-uninstall-command", "Copy terminal command"), colors)
                    .on_click(cx.listener(move |_this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    })),
            ))
        } else { body };
        let Some(plan) = &state.plan else {
            return body.child(muted("Looking at what it left where", colors).px(px(24.0)));
        };
        if let Some(reason) = &plan.refused {
            return body.child(div().px(px(24.0)).text_size(px(14.0)).line_height(px(21.0)).child(reason.clone()));
        }
        let title = |text: &'static str| {
            div().px(px(24.0)).pt(px(6.0)).pb(px(6.0)).text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).child(text)
        };
        let ink = colors.ink;
        let rows = plan.leftovers.iter().enumerate().map(|(ix, item)| {
            let tick = if item.selected { Tick::On } else { Tick::Off };
            let shown = match &self.env {
                Some(env) => strata_core::scan::display_path(&item.path, &env.home),
                None => item.path.display().to_string(),
            };
            div()
                .id(("leftover", ix))
                .role(Role::CheckBox)
                .aria_label(shown.clone())
                .aria_toggled(toggled(tick))
                .flex_none()
                .h(px(50.0))
                .mx(px(12.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .rounded(px(6.0))
                .cursor(CursorStyle::PointingHand)
                .hover(move |style| style.bg(ink.alpha(0.06)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // The worker is using the confirmed selection. Don't show
                    // a changed tick while authentication/removal is underway.
                    if this.tools.apps.removing { return; }
                    if let Some(item) = this.tools.apps.plan.as_mut().and_then(|plan| plan.leftovers.get_mut(ix)) {
                        item.selected = !item.selected;
                        cx.notify();
                    }
                }))
                .child(tick_box(tick, ink, colors.paper))
                .child(two_lines(shown, item.note.clone(), colors))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format::bytes(item.size)),
                )
        });
        let rows: Vec<_> = rows.collect();
        let also = plan.also.join(", ");
        body.child(
            self.paned("app-details-bar", div()
                .id("app-details")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .when(!also.is_empty(), |list| {
                    list.child(title("Goes with it")).child(muted(also, colors).px(px(24.0)).pb(px(12.0)))
                })
                .when(plan.needs_admin, |list| {
                    list.child(title("Administrator permission"))
                        .child(muted("Your system may ask you to authenticate in its own window. Strata never sees your password.", colors).px(px(24.0)).pb(px(12.0)))
                })
                .child(title(if rows.is_empty() { "No leftovers found" } else { "Leftovers" }))
                .children(rows), colors, cx))
        .child({
            let foot = foot(colors).pt(px(12.0)).pb(px(18.0)).flex().gap(px(10.0));
            if state.removing {
                foot.child(muted(if plan.needs_admin {
                    "Waiting for the system uninstaller. Check for its authentication window."
                } else {
                    "Waiting for the uninstaller. It may ask you something in a window of its own."
                }, colors))
            } else if state.asking.is_some() {
                foot.child(
                    solid(button("app-yes", "Yes, uninstall"), colors)
                        .flex_1()
                        .on_click(cx.listener(|this, _, _, cx| this.uninstall(cx))),
                )
                .child(quiet(button("app-no", "Keep it"), colors).flex_1().on_click(cx.listener(|this, _, _, cx| {
                    this.tools.apps.asking = None;
                    cx.notify();
                })))
            } else {
                foot.child(solid(button("app-remove", "Uninstall"), colors).flex_1().on_click(cx.listener(
                    |this, _, _, cx| {
                        this.tools.apps.asking = Some(Instant::now());
                        cx.notify();
                    },
                )))
            }
        })
    }

    fn startup_panel(&self, body: Div, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let body = body.children(self.tools.startup_note.as_ref().map(|note| note_line(note, colors)));
        let Some(list) = &self.tools.startup else {
            return body.child(muted("Reading the list", colors).px(px(24.0)));
        };
        if list.is_empty() {
            return body.child(muted("Nothing starts by itself.", colors).px(px(24.0)));
        }
        let ink = colors.ink;
        let rows: Vec<_> = list
            .iter()
            .enumerate()
            .map(|(ix, entry)| {
                let row = div()
                    .id(("startup", ix))
                    .flex_none()
                    .h(px(54.0))
                    .mx(px(12.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .rounded(px(6.0))
                    .child(two_lines(
                        entry.name.clone(),
                        entry.locked.map_or_else(|| entry.note.clone(), str::to_string),
                        colors,
                    ));
                if entry.locked.is_some() {
                    return row.child(muted(if entry.on { "On" } else { "Off" }, colors));
                }
                row.role(Role::Switch)
                    .aria_label(entry.name.clone())
                    .aria_toggled(toggled(if entry.on { Tick::On } else { Tick::Off }))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(ink.alpha(0.06)))
                    .on_click(cx.listener(move |this, _, _, cx| this.switch_startup(ix, cx)))
                    .child(switch(entry.on, colors))
            })
            .collect();
        body.child(
            self.paned("startup-list-bar", div()
                .id("startup-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows)
                .when(cfg!(target_os = "macos"), |list| {
                    list.child(
                        muted(
                            "Apps under Open at Login are only in System Settings, General, Login Items.",
                            colors,
                        )
                        .px(px(24.0))
                        .pt(px(10.0)),
                    )
                }), colors, cx))
    }

    fn autopilot_panel(&self, body: Div, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let settings = &self.tools.settings;
        let clock = Clock::load();
        let next = settings.every.map(|every| format!("Next on {}.", super::day(clock.next(every))));
        let about = format!(
            "Scheduled runs only remove verified old Trash if enabled. Caches and build output stay for manual review; uncertain files stay. {}",
            next.unwrap_or_default()
        );
        let every = [("Off", None), ("Weekly", Some(Every::Week)), ("Monthly", Some(Every::Month))];
        let below = [("Off", None), ("5% free", Some(5)), ("10% free", Some(10)), ("20% free", Some(20))];
        let title = |text: &'static str| {
            div().px(px(24.0)).pb(px(7.0)).text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).child(text)
        };
        let choices = |row: Vec<Stateful<Div>>| {
            div()
                .mx(px(24.0))
                .mb(px(16.0))
                .flex()
                .p(px(3.0))
                .rounded(px(7.0))
                .bg(colors.well.alpha(1.0))
                .children(row)
        };
        let every = every
            .into_iter()
            .enumerate()
            .map(|(ix, (label, every))| {
                choice(("every", ix), label, settings.every == every, colors).on_click(
                    cx.listener(move |this, _, _, cx| this.change_settings(|to| to.every = every, cx)),
                )
            })
            .collect();
        let below = below
            .into_iter()
            .enumerate()
            .map(|(ix, (label, below))| {
                choice(("below", ix), label, settings.below == below, colors).on_click(
                    cx.listener(move |this, _, _, cx| this.change_settings(|to| to.below = below, cx)),
                )
            })
            .collect();
        let ink = colors.ink;
        let row = |id: &'static str, name: &'static str, note: &'static str, on: bool| {
            div()
                .id(id)
                .role(Role::Switch)
                .aria_label(name)
                .aria_toggled(toggled(if on { Tick::On } else { Tick::Off }))
                .tab_index(0)
                .flex_none()
                .h(px(54.0))
                .mx(px(12.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .rounded(px(6.0))
                .cursor(CursorStyle::PointingHand)
                .hover(move |style| style.bg(ink.alpha(0.06)))
                .focus_visible(move |style| style.border_2().border_color(ink.alpha(0.6)))
                .child(two_lines(name.into(), note.into(), colors))
                .child(switch(on, colors))
        };
        body.children(self.tools.autopilot_note.as_ref().map(|note| note_line(note, colors))).child(
            self.paned("autopilot-bar", div()
                .id("autopilot")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .when(autopilot::supports_scheduling(), |panel| panel
                .child(title("Clean on a schedule"))
                .child(choices(every))
                .child(title("Clean when the disk is nearly full"))
                .child(choices(below))
                .child(
                    row("old-trash", if cfg!(windows) { "Old Recycle Bin" } else { "Old Trash" }, "In there for over 30 days", settings.old_trash)
                        .on_click(cx.listener(|this, _, _, cx| this.change_settings(|to| to.old_trash = !to.old_trash, cx))),
                )
                .child(
                    muted("Idle build output: manual review only", colors).px(px(24.0)).pb(px(12.0)),
                )
                .child(muted(about, colors).px(px(24.0)).pt(px(8.0)).pb(px(14.0)))
                )
                .when(!autopilot::supports_scheduling(),|panel|panel.child(
                    muted("Scheduled cleanup is unavailable on this platform. Review files manually; tray alerts still work.",colors).px(px(24.0)).pb(px(14.0))))
                .child(div().mx(px(24.0)).mb(px(10.0)).h(px(1.0)).flex_none().bg(ink.alpha(0.12)))
                .child(
                    row("tray", if cfg!(target_os = "macos") { "Menu bar icon" } else { "Tray icon" }, "CPU and memory at a glance, from login on", settings.tray)
                        .on_click(cx.listener(|this, _, _, cx| this.change_settings(|to| to.tray = !to.tray, cx))),
                )
                .child(
                    row(
                        "alerts",
                        "Alerts",
                        if settings.tray { "Disk nearly full or failing, CPU or memory full" } else { "They need the icon" },
                        settings.alerts && settings.tray,
                    )
                    .when(settings.tray, |row| {
                        row.on_click(cx.listener(|this, _, _, cx| this.change_settings(|to| to.alerts = !to.alerts, cx)))
                    }),
                ), colors, cx))
    }

    fn history_panel(&self, body: Div, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let history = &self.tools.history;
        if history.is_empty() {
            return body.child(muted("Nothing yet. Your first cleanup shows up here.", colors).px(px(24.0)));
        }
        let largest = history.iter().map(|entry| entry.freed + entry.trashed).max().unwrap_or(1).max(1);
        let entries: Vec<Entry> = history.clone();
        let palette = *colors;
        body.child(
            self.listed("history-bar", 0, uniform_list("history", entries.len(), move |range, _, _| {
                range
                    .map(|ix| {
                        let entry = &entries[ix];
                        let mut what: Vec<(&String, &u64)> = entry.what.iter().collect();
                        what.sort_by_key(|(_, size)| std::cmp::Reverse(**size));
                        let names = what.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
                        let size = entry.freed + entry.trashed;
                        div().h(px(58.0)).w_full().px(px(24.0)).child(
                            div()
                                .relative()
                                .h(px(56.0))
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .child(two_lines(
                                    if names.is_empty() { entry.how.title().into() } else { names },
                                    format!("{}, {}", super::moment(entry.when), entry.how.title().to_lowercase()),
                                    &palette,
                                ))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(14.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format::bytes(size)),
                                )
                                .child(size_bar(
                                    size as f32 / largest as f32,
                                    palette.layers[ix % palette.layers.len()],
                                    0.0,
                                    &palette,
                                ).right_0()),
                        )
                    })
                    .collect::<Vec<_>>()
            }), colors, cx)
            ,
        )
    }

    fn health_panel(&self, body: Div, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let Some(drives) = &self.tools.drives else {
            return body.child(muted("Asking the disks", colors).px(px(24.0)));
        };
        if drives.is_empty() {
            return body.child(muted("No disk answered.", colors).px(px(24.0)));
        }
        let cards: Vec<_> = drives.iter().map(|drive| drive_card(drive, colors)).collect();
        body.child(
            self.paned("drives-bar", div()
                .id("drives")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .px(px(24.0))
                .pb(px(20.0))
                .children(cards), colors, cx))
    }
}

fn drive_card(drive: &Drive, colors: &Palette) -> Div {
    let (verdict, reason) = drive.verdict();
    let (word, color) = match verdict {
        Verdict::Good => ("Good", colors.layers[2]),
        Verdict::Watch => ("Watch", colors.glow),
        Verdict::Failing => ("Failing", colors.magma),
        Verdict::Unknown => ("Unknown", colors.muted),
    };
    let kind = match drive.kind {
        Kind::Ssd => "SSD",
        Kind::HardDisk => "Hard disk",
        Kind::Unknown => "Disk",
    };
    let mut facts: Vec<(&str, String)> = Vec::new();
    facts.extend(drive.celsius.map(|celsius| ("Temperature", format!("{celsius:.0} °C"))));
    facts.extend(drive.hours.map(|hours| ("Switched on", format!("{} hours", format::count(hours)))));
    facts.extend(drive.written.map(|bytes| ("Written", format::bytes(bytes))));
    facts.extend(drive.spare.map(|(left, _)| ("Reserve", format!("{:.0}%", left * 100.0))));
    facts.extend(drive.bad_sectors.map(|count| ("Bad sectors", format::count(count))));
    div()
        .flex_none()
        .p(px(16.0))
        .rounded(px(9.0))
        .bg(colors.well.alpha(1.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(two_lines(drive.name.clone(), format!("{kind}, {}", format::bytes(drive.size)), colors))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(7.0))
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(div().size(px(10.0)).rounded(px(5.0)).bg(color.alpha(1.0)))
                        .child(word),
                ),
        )
        .children(drive.life().map(|life| {
            div()
                .pt(px(12.0))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(13.0))
                        .child("Life left")
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{:.0}%", life * 100.0))),
                )
                .child(
                    div().mt(px(6.0)).h(px(6.0)).rounded(px(3.0)).bg(colors.ink.alpha(0.10)).child(
                        div().h_full().rounded(px(3.0)).w(gpui::relative(life)).bg(color.alpha(1.0)),
                    ),
                )
        }))
        .child(div().pt(px(10.0)).text_size(px(13.5)).line_height(px(19.0)).child(format!("{reason}.")))
        .children((!facts.is_empty()).then(|| {
            div().pt(px(8.0)).children(facts.into_iter().map(|(name, value)| {
                div()
                    .flex()
                    .justify_between()
                    .h(px(22.0))
                    .items_center()
                    .text_size(px(13.0))
                    .child(div().text_color(colors.muted.alpha(1.0)).child(name))
                    .child(value)
            }))
        }))
}

fn muted(text: impl Into<SharedString>, colors: &Palette) -> Div {
    div().text_size(px(13.5)).line_height(px(20.0)).text_color(colors.muted.alpha(1.0)).child(text.into())
}

fn foot(_colors: &Palette) -> Div {
    div().flex_none().px(px(24.0))
}

fn note_line(note: &Note, colors: &Palette) -> Div {
    let color = if note.good { colors.layers[2] } else { colors.magma };
    div()
        .flex()
        .flex_none()
        .gap(px(10.0))
        .mx(px(24.0))
        .mb(px(12.0))
        .text_size(px(13.5))
        .line_height(px(19.0))
        .child(div().flex_none().w(px(4.0)).rounded(px(2.0)).bg(color.alpha(1.0)))
        .child(div().flex_1().min_w_0().child(note.text.clone()))
}

fn choice(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    active: bool,
    colors: &Palette,
) -> Stateful<Div> {
    let ink = colors.ink;
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_selected(active)
        .tab_index(0)
        .flex_1()
        .h(px(32.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .cursor(CursorStyle::PointingHand)
        .text_size(px(13.0))
        .whitespace_nowrap()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink.alpha(if active { 1.0 } else { 0.72 }))
        .when(active, |choice| choice.bg(colors.paper.alpha(1.0)))
        .focus_visible(move |style| style.border_2().border_color(ink.alpha(0.6)))
        .child(label)
}

/// At launch: puts jobs right that point to where Strata was before, and the icon back up.
pub fn look_after_jobs(settings: &Settings) {
    if autopilot::supports_scheduling() && settings.cleans_alone() {
        let _ = background::refresh(Job::Tidy);
    }
    if settings.tray {
        let _ = background::refresh(Job::Tray);
        if !tray::is_running() {
            let _ = background::start_tray();
        }
    }
}

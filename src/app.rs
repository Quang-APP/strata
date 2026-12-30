//! The window: its state, what moves, and what a click does.

mod map;
mod picks;
mod search;
mod side;
mod tools;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, atomic::{AtomicU64, Ordering::{Acquire,Release,Relaxed}}},
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, CursorStyle, Decorations, Div, FocusHandle,
    FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, Render, ResizeEdge, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Task, Window, WindowControlArea, canvas, div,
    prelude::FluentBuilder as _, px, uniform_list,
};
use strata_core::{
    autopilot, clean, end,
    scan::{self, BIN, Env, Fate, Item, LAYER_COUNT, Layer, Report},
    state::{self, How, Settings},
    system_junk,
    vitals::{self, Disk, GpuProcess, GpuProcesses, GpuReader, GpuStatus, Process, Sample, Sampler},
    when,
};

use map::MapPage;
use side::Side;
use tools::Tools;

use crate::{
    format,
    palette::{Color, DARK, Palette},
    scene::{self, Band, DiskScene, Grain, Ground, HISTORY, Sky, VitalsLayout, VitalsScene},
    widgets::{
        DISPLAY, Icon, Spring, TEXT, Tick, button, icon, icon_button, quiet, solid, tick_box, toggled,
    },
};

const BAR: f32 = 54.0;
const EDGE: f32 = 5.0;
const MAX_GRAINS: usize = 400;
const MARGIN: f32 = 32.0;
/// How long a cleanup stays on stage, however fast it was.
const SHOWTIME: Duration = Duration::from_millis(1500);
/// Seconds of history on the vitals screen when it opens.
const FIRST_SPAN: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Disk,
    Map,
    Vitals,
    Tools,
}

impl View {
    /// The screens lie side by side in one long landscape.
    const ALL: [View; 4] = [View::Disk, View::Map, View::Vitals, View::Tools];

    fn title(self) -> &'static str {
        match self {
            View::Disk => "Disk",
            View::Map => "Map",
            View::Vitals => "Vitals",
            View::Tools => "Tools",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Panel {
    Layer(usize),
    InUse,
    Skipped,
}

/// Ending an app from the process list, one step after the other.
#[derive(Clone, PartialEq)]
enum Ending {
    /// "End" was pressed once.
    Asking,
    /// It was asked to close, and has a moment to do so.
    Closing(Instant),
    Refused(SharedString),
}

/// How long an app gets to close before Strata offers to force it.
const PATIENCE: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, PartialEq)]
enum SortBy {
    Cpu,
    Memory,
    Gpu,
}

struct Cleaning {
    progress: Arc<clean::Progress>,
    total: usize,
    /// Which layer each item belongs to, in the order they go.
    layers: Vec<u8>,
    sizes: Vec<u64>,
    started: Instant,
}

impl Cleaning {
    /// Items gone so far. Small cleanups finish in a blink, so the count is paced to be seen.
    fn shown(&self) -> usize {
        let paced = self.started.elapsed().as_secs_f32() / SHOWTIME.as_secs_f32();
        let done = self.progress.items_done.load(Relaxed) as usize;
        done.min((paced * self.total as f32) as usize)
    }
}

struct Outcome {
    freed: u64,
    trashed: u64,
    stopped: bool,
    skipped: Vec<clean::Skipped>,
}

pub struct Strata {
    env: Option<Env>,
    focus: FocusHandle,
    search_focus: FocusHandle,
    view: View,
    panel: Option<Panel>,
    /// What the panel shows while it slides out.
    last_panel: Panel,
    /// Where the pointer is over the ground. Layers move under it, so `hover` follows each frame.
    pointer: Option<(f32, f32)>,
    hover: Option<usize>,
    confirming: bool,
    preference_error: Option<SharedString>,

    disk: Disk,
    scan: Arc<scan::Progress>,
    scanning: bool,
    /// A scan that replaces the results only once it is done.
    refreshing: bool,
    /// Found by the last full scan. `None` until it is known.
    system: Option<Vec<Item>>,
    report: Report,
    totals: [u64; LAYER_COUNT],
    ticked: [u64; LAYER_COUNT],
    /// Used space that no layer claims.
    in_use: u64,
    cleaning: Option<Cleaning>,
    outcome: Option<Outcome>,
    copied: Option<PathBuf>,
    checked_disk: Instant,

    ground: Ground,
    horizon: Spring,
    thickness: [Spring; LAYER_COUNT],
    cut: [Spring; LAYER_COUNT],
    glow: [Spring; LAYER_COUNT + 1],
    free: Spring,
    pan: Spring,
    slide: Spring,
    sheet: Spring,
    night: Spring,
    drill: Spring,
    turning: f32,
    grains: Vec<Grain>,
    pressure: f32,
    landed: [f32; LAYER_COUNT],
    dice: u32,
    drawn: Option<Instant>,
    first_frame: bool,
    /// Where panel content starts: below the window buttons, if Strata draws them.
    panel_top: f32,

    samples: VecDeque<Sample>,
    sampled: Instant,
    cpu_name: SharedString,
    sort: SortBy,
    processes_cpu: Arc<Vec<Process>>,
    processes_memory: Arc<Vec<Process>>,
    processes_gpu: Arc<GpuProcesses>,
    gpu_request: Arc<AtomicU64>,
    gpu_generation: u64,
    gpu_sampling: Option<Task<()>>,
    memory_detail: Option<(Process,String)>,
    /// Seconds shown. It grows with the first minute of readings.
    span: Spring,
    clock: f32,
    sampling: Option<Task<()>>,
    ticking: bool,
    ending: Option<(Process, Ending)>,

    /// The vitals fill the whole screen, for whoever is watching.
    staged: bool,
    stage: Spring,
    rain: f32,
    mist: f32,
    map: MapPage,
    tools: Tools,
    side: Side,
}

impl Strata {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let env = Env::detect();
        let disk = env
            .as_ref()
            .map_or_else(Disk::default, |env| vitals::disk(&env.home));
        let (settings,preference_error)=match Settings::load_checked(){
            Ok(settings)=>(settings,None),
            Err(error)=>(Settings::default(),Some(format!("Could not read preferences: {error}").into())),
        };
        let night = settings.night;
        let side = Side::new(settings.panel.into(), settings.processes);
        if night.is_none() {
            // Asking the desktop takes a moment, so the window opens by day and dusk may follow.
            cx.spawn(async move |this, cx| {
                let dark = cx
                    .background_executor()
                    .spawn(async { crate::desktop::prefers_dark() })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.tools.settings.night.is_none() {
                        this.night.target = f32::from(dark);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        let focus = cx.focus_handle();
        let search_focus = cx.focus_handle().tab_index(0).tab_stop(true);
        window.focus(&focus, cx);
        window.set_window_title("Strata");

        let mut this = Strata {
            env,
            focus,
            search_focus,
            view: View::Disk,
            panel: None,
            last_panel: Panel::InUse,
            pointer: None,
            hover: None,
            confirming: false,
            preference_error,
            disk,
            scan: Arc::default(),
            scanning: false,
            refreshing: false,
            system: None,
            report: Report::default(),
            totals: [0; LAYER_COUNT],
            ticked: [0; LAYER_COUNT],
            in_use: disk.total.saturating_sub(disk.free),
            cleaning: None,
            outcome: None,
            copied: None,
            checked_disk: Instant::now(),
            ground: Ground::default(),
            horizon: Spring::calm(0.0, 0.3),
            thickness: [Spring::lively(0.0, 0.3); LAYER_COUNT],
            cut: [Spring::lively(0.0, 0.001); LAYER_COUNT],
            glow: [Spring::lively(0.0, 0.01); LAYER_COUNT + 1],
            free: Spring::calm(disk.free as f32 / 1e6, 40.0),
            pan: Spring::calm(0.0, 0.0008),
            slide: Spring::calm(0.0, 0.002),
            sheet: Spring::lively(0.0, 0.002),
            night: Spring::calm(f32::from(night.unwrap_or(false)), 0.004),
            drill: Spring::lively(0.0, 0.4),
            turning: 0.0,
            grains: Vec::new(),
            pressure: 0.0,
            landed: [0.0; LAYER_COUNT],
            dice: 7,
            drawn: None,
            first_frame: true,
            panel_top: BAR,
            samples: VecDeque::new(),
            sampled: Instant::now(),
            cpu_name: "".into(),
            sort: SortBy::Cpu,
            processes_cpu:Arc::new(Vec::new()),
            processes_memory:Arc::new(Vec::new()),
            processes_gpu:Arc::default(),
            gpu_request:Arc::new(AtomicU64::new(0)),
            gpu_generation:0,
            gpu_sampling:None,
            memory_detail:None,
            span: Spring::calm(FIRST_SPAN, 0.01),
            clock: 0.0,
            sampling: None,
            ticking: false,
            ending: None,
            staged: false,
            stage: Spring::calm(0.0, 0.002),
            rain: 0.0,
            mist: 0.0,
            map: MapPage::new(),
            tools: Tools::new(settings.clone()),
            side,
        };
        this.start_scan(false, cx);
        if settings.cleans_alone() || settings.tray {
            cx.background_executor().spawn(async move { tools::look_after_jobs(&settings) }).detach();
        }
        this
    }

    // ---- Work off the main thread

    fn start_scan(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(env) = self.env.clone() else {
            return;
        };
        if self.scanning || self.cleaning.is_some() {
            return;
        }
        // One that nobody is waiting for makes room.
        self.scan.cancel.store(true, Relaxed);
        self.refreshing = false;
        self.scan = Arc::new(scan::Progress { unhurried: refresh, ..Default::default() });
        if refresh {
            self.refreshing = true;
        } else {
            self.scanning = true;
            self.system = None;
            self.report = Report::default();
            self.totals = [0; LAYER_COUNT];
            self.ticked = [0; LAYER_COUNT];
            self.landed = [0.0; LAYER_COUNT];
            self.outcome = None;
        }
        let progress = self.scan.clone();
        if !refresh && env.system {
            self.look_at_system(cx);
        }
        let env = Env { system: false, ..env };
        cx.spawn(async move |this, cx| {
            let work = progress.clone();
            let report = cx
                .background_executor()
                .spawn(async move { scan::scan(&env, &work) })
                .await;
            let _ = this.update(cx, |this, cx| {
                // It was called off, or a later one has started since.
                if progress.cancel.load(Relaxed) || !Arc::ptr_eq(&this.scan, &progress) {
                    return;
                }
                let mut report = report;
                report.items.extend(this.system.iter().flatten().cloned());
                if this.refreshing {
                    // Keep the ticks as they are, also the ones changed in the meantime.
                    let ticks: HashMap<&PathBuf, &Item> = this
                        .report
                        .items
                        .iter()
                        .map(|item| (&item.path, item))
                        .collect();
                    for item in &mut report.items {
                        if let Some(&old) = ticks.get(&item.path) {
                            let same=old.dev==item.dev&&old.ino==item.ino&&old.modified==item.modified&&old.is_dir==item.is_dir&&old.snapshot.is_some()&&old.snapshot==item.snapshot;
                            item.selected = same && old.selected;
                            if !same && old.selected { item.note.push_str(" · Changed since your selection; review again"); }
                        } else { item.selected=false; }
                    }
                }
                this.scanning = false;
                this.refreshing = false;
                this.report = report;
                this.recount();
                this.read_disk();
                give_back_memory();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// What belongs to the system comes separately: Docker alone can take many seconds to answer,
    /// and nothing of it can be cleared here anyway.
    fn look_at_system(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async { system_junk::collect(&Default::default()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.system.is_some() {
                    return;
                }
                if this.scanning {
                    let bytes = items.iter().map(|item| item.size).sum();
                    this.scan.layer_bytes[Layer::System as usize].store(bytes, Relaxed);
                } else {
                    this.report.items.extend(items.iter().cloned());
                    this.report.items.sort_by_key(|item| std::cmp::Reverse(item.size));
                    this.recount();
                    this.read_disk();
                }
                this.system = Some(items);
                cx.notify();
            });
        })
        .detach();
    }

    fn start_cleaning(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.env.clone() else {
            return;
        };
        let items: Vec<Item> = Layer::ALL
            .iter()
            .flat_map(|&layer| {
                self.report
                    .items
                    .iter()
                    .filter(move |item| item.selected && item.layer == layer)
            })
            .filter(|item| item.layer.fate() != Fate::Locked)
            .cloned()
            .collect();
        self.confirming = false;
        if items.is_empty() || self.cleaning.is_some() || self.scanning {
            return;
        }
        // Each item is checked again before it goes, so the sizes can wait for the next look.
        self.scan.cancel.store(true, Relaxed);
        self.refreshing = false;
        let progress = Arc::<clean::Progress>::default();
        let started = Instant::now();
        self.read_disk();
        self.cleaning = Some(Cleaning {
            progress: progress.clone(),
            total: items.len(),
            layers: items.iter().map(|item| item.layer as u8).collect(),
            sizes: items.iter().map(|item| item.size).collect(),
            started: Instant::now(),
        });
        self.outcome = None;
        self.panel = None;
        cx.spawn(async move |this, cx| {
            let work = progress.clone();
            let gone = cx
                .background_executor()
                .spawn(async move {
                    let gone = clean::run(&env, &items, &work);
                    let _ = state::remember(&autopilot::entry(How::Hand, &items, &gone, &work));
                    gone
                })
                .await;
            cx.background_executor()
                .timer(SHOWTIME.saturating_sub(started.elapsed()))
                .await;
            let _ = this.update(cx, |this, cx| this.finish_cleaning(gone, &progress, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish_cleaning(
        &mut self,
        gone: Vec<PathBuf>,
        progress: &clean::Progress,
        cx: &mut Context<Self>,
    ) {
        let gone: HashSet<PathBuf> = gone.into_iter().collect();
        self.report.items.retain(|item| !gone.contains(&item.path));
        self.cleaning = None;
        self.recount();
        self.read_disk();
        let trashed = progress.trashed.load(Relaxed);
        self.outcome = Some(Outcome {
            freed: progress.freed.load(Relaxed),
            trashed,
            stopped: progress.cancel.load(Relaxed),
            skipped: std::mem::take(&mut progress.skipped.lock().unwrap()),
        });
        give_back_memory();
        self.tools.history_changed();
        // Look again in the background: folder sizes changed, and the Trash may have grown.
        self.start_scan(true, cx);
        cx.notify();
    }

    fn refresh_gpu_selection(&mut self) {
        let active=self.view==View::Vitals && self.sort==SortBy::Gpu && self.side.processes && !self.staged;
        let was=self.gpu_request.load(Acquire)!=0;
        if active==was{return;}
        self.processes_gpu=Arc::default();
        if active {
            self.gpu_generation=self.gpu_generation.wrapping_add(1).max(1);
            self.gpu_request.store(self.gpu_generation,Release);
            crate::start::trace("GPU process polling started");
        } else {
            self.gpu_request.store(0,Release);
            crate::start::trace("GPU process polling paused");
        }
    }

    /// Driver calls can stall on kernel/driver activity. A separate single GPU
    /// worker never delays the ordinary CPU/memory/flow sampling loop, and an
    /// old in-flight call cannot start another worker during a quick reopen.
    fn start_gpu_sampling(&mut self,cx:&mut Context<Self>) {
        if self.gpu_sampling.is_some() || self.gpu_request.load(Acquire)==0{return;}
        let requested=self.gpu_request.clone();
        self.gpu_sampling=Some(cx.spawn(async move |this,cx| {
            let mut reader:Option<GpuReader>=None;
            loop {
                let snapshot=this.update(cx,|this,_|(this.gpu_request.load(Acquire),this.processes_cpu.clone()));
                let Ok((epoch,groups))=snapshot else{return;};
                if epoch==0 {
                    if let Some(old)=reader.take(){cx.background_executor().spawn(async move{drop(old)}).await;}
                    let stopped=this.update(cx,|this,_|{
                        if this.gpu_request.load(Acquire)==0 {this.gpu_sampling=None;true}else{false}
                    });
                    if stopped.unwrap_or(true){return;}else{continue;}
                }
                if groups.is_empty(){cx.background_executor().timer(Duration::from_millis(300)).await;continue;}
                let request=requested.clone();
                let mut worker=reader.take();
                let (back,report)=cx.background_executor().spawn(async move{
                    if request.load(Acquire)!=epoch{return(worker,None);}
                    if worker.as_ref().is_none_or(|g|g.generation()!=epoch){worker=Some(GpuReader::new(epoch));}
                    let report=worker.as_mut().and_then(|g|g.read_if_due(&groups,&request));
                    (worker,report)
                }).await;
                reader=back;
                if let Some(report)=report {
                    let alive=this.update(cx,|this,cx|{
                        if this.gpu_request.load(Acquire)!=epoch{return;}
                        this.processes_gpu=Arc::new(report);
                        let newest=this.processes_cpu.clone();
                        this.retain_gpu_groups(&newest);
                        if std::env::var_os("STRATA_TRACE").is_some(){
                            crate::start::trace(&format!("GPU process reading published ({:?}, {} rows)",this.processes_gpu.status,this.processes_gpu.rows.len()));
                        }
                        cx.notify();
                    });
                    if alive.is_err(){return;}
                }
                cx.background_executor().timer(Duration::from_millis(500)).await;
            }
        }));
    }

    fn retain_gpu_groups(&mut self,groups:&[Process]) {
        if self.gpu_request.load(Acquire)==0||self.processes_gpu.status==GpuStatus::Fixture||self.processes_gpu.rows.is_empty(){return;}
        let current:HashMap<_,_>=groups.iter().flat_map(|p|p.members.iter().map(move |m|((m.pid,m.started),p))).collect();
        // If even one reviewed member changed, its contribution may be stale.
        // Wait for the next GPU sample rather than displaying the wrong group.
        let report=Arc::make_mut(&mut self.processes_gpu);
        let before=report.rows.len();
        report.rows.retain(|row|{
            let Some(m)=row.process.members.first()else{return false;};
            current.get(&(m.pid,m.started)).is_some_and(|p|row.process.same_group(p)
                &&row.process.members.len()==p.members.len()
                &&row.process.members.iter().all(|m|p.members.contains(m)))
        });
        if report.rows.len()!=before {
            report.status=if report.rows.is_empty(){GpuStatus::Reading}else{GpuStatus::Partial};
        }
    }

    fn start_sampling(&mut self, cx: &mut Context<Self>) {
        if self.sampling.is_some() {
            return;
        }
        self.sampling = Some(cx.spawn(async move |this, cx| {
            let mut sampler: Option<Sampler> = None;
            loop {
                let mut worker = sampler.take();
                let (back, sample) = cx
                    .background_executor()
                    .spawn(async move {
                        // The first reading only sets the baseline for the next one.
                        let mut sampler = worker.take().unwrap_or_else(|| {
                            let mut sampler = Sampler::new();
                            sampler.sample();
                            std::thread::sleep(Duration::from_millis(140));
                            sampler
                        });
                        let sample = sampler.sample();
                        (sampler, sample)
                    })
                    .await;
                let name: SharedString = back.cpu_name.clone().into();
                sampler = Some(back);
                let alive = this.update(cx, |this, cx| {
                    if this.view != View::Vitals { return; }
                    this.cpu_name = name;
                    let mut cpu=sample.processes.clone();
                    let mut mem=cpu.clone();
                    let stable=|a:&Process,b:&Process|a.name.cmp(&b.name).then_with(||a.members.first().map(|m|m.pid).cmp(&b.members.first().map(|m|m.pid)));
                    cpu.sort_by(|a,b|b.cpu.total_cmp(&a.cpu).then_with(||b.memory.cmp(&a.memory)).then_with(||stable(a,b)));
                    mem.sort_by(|a,b|b.memory.cmp(&a.memory).then_with(||stable(a,b)));
                    if this.memory_detail.as_ref().is_some_and(|(reviewed,_)|!sample.processes.iter().any(|p|reviewed.same_group(p))){
                        this.memory_detail=None;
                    }
                    this.processes_cpu=Arc::new(cpu);
                    this.processes_memory=Arc::new(mem);
                    this.retain_gpu_groups(&sample.processes);
                    this.samples.push_back(sample);
                    while this.samples.len() > HISTORY + 1 {
                        this.samples.pop_front();
                    }
                    // Lists only need the latest one.
                    let last = this.samples.len() - 1;
                    for old in this.samples.range_mut(..last) {
                        old.processes = Vec::new();
                    }
                    this.sampled = Instant::now();
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        }));
    }

    // ---- Numbers

    fn read_disk(&mut self) {
        if let Some(env) = &self.env {
            self.disk = vitals::disk(&env.home);
        }
        self.free.target = self.disk.free as f32 / 1e6;
        if self.cleaning.is_none() {
            let used = self.disk.total.saturating_sub(self.disk.free);
            self.in_use = used.saturating_sub(self.found_bytes());
        }
        self.checked_disk = Instant::now();
    }

    fn recount(&mut self) {
        self.totals = [0; LAYER_COUNT];
        self.ticked = [0; LAYER_COUNT];
        for item in &self.report.items {
            self.totals[item.layer as usize] += item.size;
            if item.selected {
                self.ticked[item.layer as usize] += item.size;
            }
        }
    }

    /// What a layer holds right now, also while it is being scanned or cleared.
    fn layer_size(&self, layer: usize) -> u64 {
        if self.scanning {
            return self.scan.layer_bytes[layer].load(Relaxed);
        }
        let gone: u64 = self.cleaning.as_ref().map_or(0, |cleaning| {
            (0..cleaning.shown())
                .filter(|&ix| cleaning.layers[ix] as usize == layer)
                .map(|ix| cleaning.sizes[ix])
                .sum()
        });
        self.totals[layer].saturating_sub(gone)
    }

    fn ticked_bytes(&self) -> u64 {
        self.ticked.iter().sum()
    }

    fn found_bytes(&self) -> u64 {
        self.totals.iter().sum()
    }

    fn tick_of(&self, layer: usize) -> Tick {
        let mut any = false;
        let mut all = true;
        for item in self.items_of(layer) {
            any |= item.selected;
            all &= item.selected;
        }
        match (any, all) {
            (false, _) => Tick::Off,
            (true, true) => Tick::On,
            (true, false) => Tick::Some,
        }
    }

    fn items_of(&self, layer: usize) -> impl Iterator<Item = &Item> {
        self.report
            .items
            .iter()
            .filter(move |item| item.layer as usize == layer)
    }

    fn tick_layer(&mut self, layer: usize, cx: &mut Context<Self>) {
        if self.busy() || Layer::ALL[layer].fate() == Fate::Locked {
            return;
        }
        let on = self.tick_of(layer) != Tick::On;
        for item in &mut self.report.items {
            if item.layer as usize == layer {
                item.selected = on && (item.snapshot.is_some() || (!item.parts.is_empty() && item.parts.iter().all(|part|part.snapshot.is_some())));
            }
        }
        self.outcome = None;
        self.recount();
        cx.notify();
    }

    fn tick_item(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if let Some(item) = self.report.items.get_mut(ix) {
            item.selected = !item.selected && item.layer.fate() != Fate::Locked && (item.snapshot.is_some() || (!item.parts.is_empty() && item.parts.iter().all(|part|part.snapshot.is_some())));
            self.outcome = None;
            self.recount();
            cx.notify();
        }
    }

    fn busy(&self) -> bool {
        self.scanning || self.cleaning.is_some()
    }

    fn show(&mut self, view: View, cx: &mut Context<Self>) {
        let before = std::mem::replace(&mut self.view, view);
        self.confirming = false;
        self.refresh_gpu_selection();
        if view == View::Vitals {
            if before != view {
                self.samples.clear();
                self.processes_cpu=Arc::new(Vec::new());
                self.processes_memory=Arc::new(Vec::new());
                self.memory_detail=None;
                self.span.jump(FIRST_SPAN);
            }
            self.start_sampling(cx);
        } else {
            // Dropping the task stops the readings.
            self.sampling = None;
            self.ending = None;
        }
        match view {
            View::Map => self.open_map(cx),
            View::Tools if before != view => self.open_tools(cx),
            _ => {}
        }
        cx.notify();
    }

    /// The vitals on the whole screen, and back.
    fn set_stage(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.staged == on {
            return;
        }
        self.staged = on;
        self.refresh_gpu_selection();
        if on {
            self.show(View::Vitals, cx);
            self.focus_tool_input(window, cx);
        } else {
            self.night.target = f32::from(self.tools.settings.night.unwrap_or(self.night.target > 0.5));
        }
        if window.is_fullscreen() != on {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    fn end(&mut self, process: &Process, force: bool, cx: &mut Context<Self>) {
        let reviewed = process.clone();
        let stage = match end::end(process, force) {
            Ok(_) => Ending::Closing(Instant::now()),
            Err(reason) => Ending::Refused(reason.into()),
        };
        self.ending = Some((reviewed, stage));
        cx.notify();
    }

    fn open_panel(&mut self, panel: Option<Panel>, cx: &mut Context<Self>) {
        self.panel = panel;
        if let Some(panel) = panel {
            self.last_panel = panel;
        }
        self.copied = None;
        cx.notify();
    }

    fn flip_night(&mut self, cx: &mut Context<Self>) {
        let night = self.night.target < 0.5;
        match Settings::update(|settings|{settings.night=Some(night);Ok(())}){
            Ok(settings)=>{
                self.night.target=f32::from(night);
                self.tools.settings=settings;
                self.preference_error=None;
            }
            Err(error)=>self.preference_error=Some(format!("Could not save theme: {error}").into()),
        }
        cx.notify();
    }

    fn preference_notice(&self,colors:&Palette,cx:&mut Context<Self>)->Option<Div>{
        let note=self.preference_error.clone()?;
        Some(div().absolute().bottom(px(18.0)).right(px(18.0)).w(px(360.0)).p(px(12.0)).rounded(px(8.0))
            .bg(colors.paper.alpha(1.0)).shadow_lg().occlude()
            .child(div().flex().items_center().gap(px(8.0))
                .child(div().flex_1().min_w_0().text_size(px(13.0)).line_height(px(19.0)).child(note))
                .child(quiet(button("dismiss-preference-error","OK"),colors).h(px(28.0))
                    .on_click(cx.listener(|this,_,_,cx|{this.preference_error=None;cx.notify();})))))
    }

    // ---- Motion

    fn roll(&mut self) -> f32 {
        self.dice = self
            .dice
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        (self.dice >> 16) as f32 / 65536.0
    }

    /// Moves everything on to now. Returns whether another frame is needed.
    fn animate(&mut self, width: f32, height: f32, still: bool) -> bool {
        let now = Instant::now();
        let first = self.drawn.is_none();
        let dt = self
            .drawn
            .replace(now)
            .map_or(0.0, |before| (now - before).as_secs_f32())
            .min(0.05);

        let sizes: [u64; LAYER_COUNT] = std::array::from_fn(|layer| self.layer_size(layer));
        let share = if self.disk.total > 0 {
            self.disk.free as f32 / self.disk.total as f32
        } else {
            0.5
        };
        // The horizon is where free space ends, within what the text and the layers need.
        let highest = 292.0;
        let lowest = (height - 330.0).max(highest);
        self.horizon.target = highest + (lowest - highest) * share.sqrt();
        let room = height - self.horizon.target - 86.0;
        let shown = sizes.iter().filter(|&&size| size > 0).count().max(1) as f32;
        let least = (room / shown).min(36.0);
        let weight: f32 = sizes.iter().map(|&size| (size as f32).sqrt()).sum();
        // A little clutter stays a thin crust. From about a sixth of the used space on, the
        // layers take all the room there is.
        let found = sizes.iter().sum::<u64>() as f32;
        let weightiness = (6.0 * found / (found + self.in_use as f32).max(1.0))
            .sqrt()
            .min(1.0);
        for (spring, &size) in self.thickness.iter_mut().zip(&sizes) {
            spring.target = if size == 0 {
                0.0
            } else {
                let extra = (room - least * shown).max(0.0) * weightiness;
                least + extra * (size as f32).sqrt() / weight.max(1.0)
            };
        }
        for layer in 0..LAYER_COUNT {
            let part = self.ticked[layer] as f32 / self.totals[layer].max(1) as f32;
            // Even a small part covers the label, so its text keeps one background.
            self.cut[layer].target = if part <= 0.0 { 0.0 } else { 0.42 + 0.60 * part };
        }
        self.hover = self
            .pointer
            .filter(|_| !self.scanning && self.view == View::Disk)
            .and_then(|(x, y)| self.ground.hit(x, y));
        let cleaning_layer = self.cleaning.as_ref().and_then(|cleaning| {
            let at = cleaning.shown().min(cleaning.total - 1);
            cleaning.layers.get(at).map(|&layer| layer as usize)
        });
        let in_focus = cleaning_layer.or(self.hover).or(match self.panel {
            Some(Panel::Layer(layer)) => Some(layer),
            Some(Panel::InUse) => Some(LAYER_COUNT),
            _ => None,
        });
        for (ix, spring) in self.glow.iter_mut().enumerate() {
            spring.target =
                f32::from(self.hover == Some(ix) || self.panel == Some(Panel::Layer(ix)));
        }
        self.pan.target = self.view as usize as f32;
        self.stage.target = f32::from(self.staged);
        self.slide.target = f32::from(self.panel.is_some());
        self.sheet.target = f32::from(self.confirming);
        self.span.target =
            (self.samples.len() as f32 - 2.0).clamp(FIRST_SPAN, (HISTORY - 1) as f32);

        if first || still {
            self.horizon.jump(self.horizon.target);
        }
        if still {
            for spring in self
                .thickness
                .iter_mut()
                .chain(&mut self.cut)
                .chain(&mut self.glow)
                .chain([
                    &mut self.free,
                    &mut self.pan,
                    &mut self.slide,
                    &mut self.sheet,
                    &mut self.night,
                    &mut self.span,
                    &mut self.stage,
                ])
            {
                spring.jump(spring.target);
            }
        }

        let mut moving = false;
        for spring in self
            .thickness
            .iter_mut()
            .chain(&mut self.cut)
            .chain(&mut self.glow)
            .chain([
                &mut self.horizon,
                &mut self.free,
                &mut self.pan,
                &mut self.slide,
                &mut self.sheet,
                &mut self.night,
                &mut self.span,
                &mut self.stage,
            ])
        {
            moving |= spring.step(dt);
        }

        moving |= self.side.step(dt, still, width);
        // The readings stay until the last of their screen is out of sight.
        if self.view != View::Vitals && !self.samples.is_empty() && self.weight(View::Vitals) == 0.0 {
            self.samples.clear();
            self.processes_cpu=Arc::new(Vec::new());
            self.processes_memory=Arc::new(Vec::new());
            self.memory_detail=None;
        }
        if self.weight(View::Map) > 0.0 {
            moving |= self.map.step(dt, still, width, height);
        }
        if self.weight(View::Tools) > 0.0 {
            let settled = self.settled(View::Tools);
            moving |= self.tools.step(dt, still, width, height, self.side.width, settled);
        }

        self.ground.width = width;
        self.ground.height = height;
        let mut depth = self.horizon.value();
        self.ground.edges[0] = depth;
        for layer in 0..LAYER_COUNT {
            depth += self.thickness[layer].value().max(0.0);
            self.ground.edges[layer + 1] = depth;
        }

        let rig = self.rig_x();
        let surface = self.ground.surface(rig);
        self.drill.target = match in_focus {
            Some(layer) => {
                let drop = self.ground.surface(rig) - self.ground.edges[0];
                let middle = if layer < LAYER_COUNT {
                    (self.ground.edges[layer] + self.ground.edges[layer + 1]) / 2.0
                } else {
                    self.ground.edges[LAYER_COUNT] + 40.0
                };
                middle + drop - 4.0
            }
            None if self.scanning => surface + 60.0 + 34.0 * (self.turning * 0.02).sin(),
            None => surface + 12.0,
        };
        if first || still {
            self.drill.jump(self.drill.target);
        }
        let drilling = self.drill.step(dt);
        let working = self.scanning || self.cleaning.is_some();
        if drilling || working {
            self.turning += dt * if working { 90.0 } else { 40.0 };
        }
        moving |= drilling || working;

        if !still {
            self.move_grains(dt, &sizes, cleaning_layer, width);
        }
        moving |= !self.grains.is_empty();

        if self.cleaning.is_some() && self.checked_disk.elapsed() > Duration::from_millis(250) {
            self.read_disk();
        }
        moving
    }

    /// How much of a screen is in view: 1 when it is the one shown, 0 when it is out of sight.
    fn weight(&self, view: View) -> f32 {
        let share = 1.0 - (self.pan.value() - view as usize as f32).abs();
        if share < 0.002 { 0.0 } else { share.min(1.0) }
    }

    /// How far the panel of a screen may be out. It is gone before the screen is halfway out of
    /// sight, since it would sweep over the rest of the window, bright as it is.
    fn settled(&self, view: View) -> f32 {
        ((self.weight(view) - 0.55) / 0.45).clamp(0.0, 1.0)
    }

    /// How much of the panel on the Disk screen is out.
    fn panel_out(&self) -> f32 {
        self.slide.value().max(0.0) * self.settled(View::Disk)
    }

    fn shift(&self, view: View, width: f32) -> f32 {
        (view as usize as f32 - self.pan.value()) * width
    }

    fn rig_x(&self) -> f32 {
        let visible = self.ground.width - self.panel_out() * self.side.width;
        (visible * 0.70).max(560.0).min(visible - 90.0)
    }

    /// Dust settles while the scan finds things, and blows out of the well while they go.
    fn move_grains(
        &mut self,
        dt: f32,
        sizes: &[u64; LAYER_COUNT],
        cleaning: Option<usize>,
        width: f32,
    ) {
        if self.scanning {
            for layer in 0..LAYER_COUNT {
                let amount = (sizes[layer] as f32 / 1e6).max(1.0).ln() * 3.0;
                let fresh = (amount - self.landed[layer]).clamp(0.0, 5.0);
                self.landed[layer] = amount;
                for _ in 0..fresh.ceil() as usize {
                    if self.grains.len() >= MAX_GRAINS {
                        break;
                    }
                    let grain = Grain {
                        x: self.roll() * width,
                        y: -20.0 - self.roll() * 160.0,
                        vx: (self.roll() - 0.5) * 24.0,
                        vy: 260.0 + self.roll() * 200.0,
                        size: 3.0 + self.roll() * 4.0,
                        layer: layer as u8,
                        rising: false,
                        life: 1.0,
                    };
                    self.grains.push(grain);
                }
            }
        }
        if let Some(layer) = cleaning {
            let x = self.rig_x();
            let y = self.ground.surface(x) - 84.0;
            self.pressure += dt * 280.0;
            while self.pressure >= 1.0 {
                self.pressure -= 1.0;
                if self.grains.len() >= MAX_GRAINS {
                    break;
                }
                let grain = Grain {
                    x: x + (self.roll() - 0.5) * 8.0,
                    y,
                    vx: (self.roll() - 0.5) * 210.0,
                    vy: -330.0 - self.roll() * 260.0,
                    size: 3.0 + self.roll() * 5.0,
                    layer: layer as u8,
                    rising: true,
                    life: 1.0,
                };
                self.grains.push(grain);
            }
        }
        let ground = &self.ground;
        self.grains.retain_mut(|grain| {
            grain.x += grain.vx * dt;
            grain.y += grain.vy * dt;
            if grain.rising {
                grain.vy += 300.0 * dt;
                grain.life -= dt * 0.75;
                grain.life > 0.0
            } else {
                grain.vy += 520.0 * dt;
                grain.y < ground.surface(grain.x)
            }
        });
    }

    fn scene(&self, width: f32, height: f32) -> impl IntoElement + use<> {
        let colors = Palette::at(self.night.value());
        let pan = self.pan.value();
        let horizons = [
            (View::Disk, self.horizon.value()),
            (View::Map, map::HORIZON),
            (View::Vitals, VitalsLayout::new(height, true).ridge_top + 62.0),
            (View::Tools, scene::mine::SURFACE),
        ];
        let (sum, weights) = horizons.iter().fold((0.0, 0.0), |(sum, weights), (view, horizon)| {
            let weight = self.weight(*view);
            (sum + horizon * weight, weights + weight)
        });
        let sky = Sky {
            width,
            horizon: sum / f32::max(weights, 0.01),
            sun_x: self.sun_x(width),
            sun_y: self.sun_y(),
        };
        let shifts = [self.shift(View::Disk, width), self.shift(View::Vitals, width)];
        let disk = (self.weight(View::Disk) > 0.0).then(|| DiskScene {
            ground: self.ground.clone(),
            bands: std::array::from_fn(|ix| Band {
                ticked: self.cut.get(ix).map_or(0.0, |cut| cut.value().max(0.0)),
                hover: self.glow[ix].value().clamp(0.0, 1.0),
            }),
            visible: width - self.panel_out() * self.side.width,
            labels: std::array::from_fn(|layer| {
                let title = Layer::ALL[layer].title().len() + self.size_label(layer).len();
                MARGIN + 60.0 + title as f32 * 9.6
            }),
            rig_x: self.rig_x(),
            drill_y: self.drill.value(),
            turning: self.turning,
            grains: self.grains.clone(),
        });
        let vitals =
            (self.weight(View::Vitals) > 0.0).then(|| self.vitals_scene(self.vitals_width(width), height));
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                scene::paint_sky(window, &sky, &colors, pan);
                if let Some(disk) = &disk {
                    scene::shifted(shifts[0], || scene::paint_disk(window, disk, &colors));
                }
                if let Some(vitals) = &vitals {
                    scene::shifted(shifts[1], || {
                        scene::paint_vitals(window, vitals, &colors)
                    });
                }
            },
        )
        .absolute()
        .size_full()
    }

    fn sun_x(&self, width: f32) -> f32 {
        // Each screen covers its own part of the right side.
        let open = self.panel_out()
            + self.processes_out()
            + self.tools.out * f32::from(self.weight(View::Tools) > 0.0);
        let place = (width - open.clamp(0.0, 1.0) * self.side.width) * 0.88;
        // On stage it crosses the sky, once every two minutes.
        let stage = self.stage.value().clamp(0.0, 1.0);
        place + (width * (0.40 + 0.50 * self.day_part()) - place) * stage
    }

    fn sun_y(&self) -> f32 {
        let stage = self.stage.value().clamp(0.0, 1.0);
        let arc = (self.day_part() * std::f32::consts::PI).sin();
        scene::SUN_Y + (170.0 - 100.0 * arc - scene::SUN_Y) * stage
    }

    /// On stage a day takes two minutes, and so does a night.
    fn day_part(&self) -> f32 {
        (self.clock / 120.0).fract()
    }

    /// How much of the process list is out. It slides away on stage.
    fn processes_out(&self) -> f32 {
        self.side.unfold.value().clamp(0.0, 1.0)
            * (1.0 - self.stage.value().clamp(0.0, 1.0))
            * self.settled(View::Vitals)
    }

    fn vitals_width(&self, width: f32) -> f32 {
        width - self.side.width * self.processes_out()
    }

    fn vitals_scene(&self, width: f32, height: f32) -> VitalsScene {
        let cores = self.samples.back().map_or(0, |sample| sample.cores.len());
        let total = |sample: &Sample| sample.memory.total.max(1) as f32;
        VitalsScene {
            width,
            height,
            cores: (0..cores)
                .map(|core| {
                    self.samples
                        .iter()
                        .map(|sample| sample.cores.get(core).copied().unwrap_or(0.0))
                        .collect()
                })
                .collect(),
            memory: self
                .samples
                .iter()
                .map(|sample| sample.memory.used as f32 / total(sample))
                .collect(),
            cached: self
                .samples
                .iter()
                .map(|sample| (sample.memory.used + sample.memory.cached) as f32 / total(sample))
                .collect(),
            gpu: self
                .samples
                .back()
                .and_then(|sample| sample.gpu.as_ref()?.busy)
                .map(|_| {
                    self.samples
                        .iter()
                        .map(|sample| sample.gpu.as_ref().and_then(|gpu| gpu.busy).unwrap_or(0.0))
                        .collect()
                }),
            span: self.span.value(),
            slide: self.sampled.elapsed().as_secs_f32().min(1.0),
            clock: self.clock,
            rain: self.rain,
            mist: self.mist,
            settled: self.settled(View::Vitals),
        }
    }

    // ---- Input

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        match key {
            "tab" if modifiers.shift => return window.focus_prev(cx),
            "tab" => return window.focus_next(cx),
            "q" | "w" if modifiers.control || modifiers.platform => return cx.quit(),
            "f11" => return self.set_stage(!self.staged, window, cx),
            "escape" => {
                match self.view {
                    _ if self.confirming => self.confirming = false,
                    View::Vitals if self.ending.as_ref().is_some_and(|(_,stage)|matches!(stage,Ending::Asking)) => self.ending=None,
                    View::Disk => self.panel = None,
                    View::Map => self.leave_map(cx),
                    View::Vitals if self.staged => self.set_stage(false, window, cx),
                    View::Vitals => self.ending = None,
                    View::Tools => self.leave_tool(cx),
                }
                self.focus_tool_input(window, cx);
                return cx.notify();
            }
            _ => {}
        }
        // A real text field receives printable input through GPUI's native
        // input handler. It must get editing keys before global shortcuts.
        if self.app_search_key(event, window, cx) {
            return;
        }
        // A focused button handles its own keys.
        if !self.focus.is_focused(window) || modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        match key {
            "1" | "2" | "3" | "4" => {
                self.set_stage(false, window, cx);
                self.show(View::ALL[key.as_bytes()[0] as usize - b'1' as usize], cx);
                self.focus_tool_input(window, cx);
            }
            "n" => self.flip_night(cx),
            "f" if self.view == View::Vitals => self.set_stage(!self.staged, window, cx),
            "backspace" if self.view == View::Map => self.map_up(cx),
            "delete" if self.view == View::Map => self.ask_to_remove(None, cx),
            "r" if self.view == View::Disk => self.start_scan(false, cx),
            "down" | "up" if self.view == View::Disk && !self.confirming => {
                let shown: Vec<usize> = (0..LAYER_COUNT)
                    .filter(|&layer| self.totals[layer] > 0)
                    .chain([LAYER_COUNT])
                    .collect();
                let current = match self.panel {
                    Some(Panel::Layer(layer)) => shown.iter().position(|&ix| ix == layer),
                    Some(Panel::InUse) => Some(shown.len() - 1),
                    _ => None,
                };
                let next = match (key, current) {
                    ("down", Some(ix)) => (ix + 1).min(shown.len() - 1),
                    (_, Some(ix)) => ix.saturating_sub(1),
                    ("down", None) => 0,
                    _ => shown.len() - 1,
                };
                self.open_panel(Some(panel_for(shown[next])), cx);
            }
            "space" => {
                if let (Some(Panel::Layer(layer)), View::Disk) = (self.panel, self.view) {
                    self.tick_layer(layer, cx);
                }
            }
            "enter" if self.view == View::Disk => {
                if self.confirming {
                    self.start_cleaning(cx);
                } else if self.ticked_bytes() > 0 && !self.busy() {
                    self.confirming = true;
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    // ---- Pieces of the window

    fn top_bar(&self, colors: &Palette, window: &Window, cx: &mut Context<Self>) -> Div {
        let ink = colors.ink;
        let tab = |view: View, cx: &mut Context<Self>| {
            let (active, label) = (self.view == view, view.title());
            div()
                .id(("tab", view as usize))
                .role(Role::Tab)
                .aria_label(label)
                .aria_selected(active)
                .tab_index(0)
                .h(px(34.0))
                .px(px(14.0))
                .flex()
                .items_center()
                .rounded(px(6.0))
                .cursor(CursorStyle::PointingHand)
                // On Windows the bar behind it would take the click, to drag the window.
                .occlude()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14.5))
                .text_color(ink.alpha(if active { 1.0 } else { 0.68 }))
                .when(active, |tab| tab.bg(ink.alpha(0.10)))
                .hover(move |style| style.bg(ink.alpha(0.14)))
                .focus_visible(move |style| style.border_2().border_color(ink.alpha(0.6)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show(view, cx);
                    this.focus_tool_input(window, cx);
                }))
                .child(label)
        };
        let own_buttons = draws_buttons(window);
        div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(BAR))
            .flex()
            .items_center()
            .pl(px(if cfg!(target_os = "macos") && !window.is_fullscreen() {
                // Past the three window buttons of macOS.
                86.0
            } else {
                MARGIN - 2.0
            }))
            .pr(px(10.0))
            .gap(px(4.0))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |event: &MouseDownEvent, window, _| {
                if cfg!(windows) {
                    // Windows moves and zooms the window by itself, from the line above.
                } else if event.click_count == 2 {
                    if cfg!(target_os = "macos") {
                        // Zooms or minimizes, as set in System Settings.
                        window.titlebar_double_click();
                    } else {
                        window.zoom_window();
                    }
                } else {
                    window.start_window_move();
                }
            })
            .child(mark(colors))
            .child(
                div()
                    .font_family(DISPLAY)
                    .text_size(px(20.0))
                    .pl(px(8.0))
                    .pr(px(18.0))
                    .child("Strata"),
            )
            .children(View::ALL.map(|view| tab(view, cx)))
            .child(div().flex_1())
            // On Windows the areas are enough: the system presses its own buttons.
            .when(own_buttons, |bar| {
                bar.child(
                    icon_button("minimize", "Minimize", Icon::Minimize, ink)
                        .occlude()
                        .window_control_area(WindowControlArea::Min)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| keep_from_bar(cx))
                        .when(!cfg!(windows), |button| {
                            button.on_click(|_, window, _| window.minimize_window())
                        }),
                )
                .child(
                    icon_button("maximize", "Maximize", Icon::Maximize, ink)
                        .occlude()
                        .window_control_area(WindowControlArea::Max)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| keep_from_bar(cx))
                        .when(!cfg!(windows), |button| {
                            button.on_click(|_, window, _| window.zoom_window())
                        }),
                )
                .child(
                    icon_button("close", "Close", Icon::Close, ink)
                        .occlude()
                        .window_control_area(WindowControlArea::Close)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| keep_from_bar(cx))
                        .when(!cfg!(windows), |button| button.on_click(|_, _, cx| cx.quit())),
                )
            })
    }

    fn headline(&self, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let free = self.free.value() as f64 * 1e6;
        let ink = colors.ink;
        let mut actions = div()
            .flex()
            .items_center()
            .gap(px(16.0))
            .pt(px(16.0))
            .h(px(60.0))
            .text_size(px(15.0));
        if self.env.is_none() {
            actions = actions.child("Strata needs a home folder to look at, and found none.");
        } else if self.scanning {
            let files = format::count(self.scan.files.load(Relaxed));
            actions = actions.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Looking through {files} files")),
            );
        } else if let Some(cleaning) = &self.cleaning {
            let progress = cleaning.progress.clone();
            let done = cleaning.shown() + 1;
            actions = actions
                .child(quiet(button("stop", "Stop"), colors).on_click(cx.listener(
                    move |_, _, _, cx| {
                        progress.cancel.store(true, Relaxed);
                        cx.notify();
                    },
                )))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                    "Clearing {} of {}",
                    done.min(cleaning.total),
                    cleaning.total
                )));
        } else {
            let ticked = self.ticked_bytes();
            if ticked > 0 {
                actions = actions.child(
                    solid(
                        button("reclaim", format!("Clear {}", format::bytes(ticked))),
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirming = true;
                        // So Enter goes to the question and not to this button again.
                        window.focus(&this.focus.clone(), cx);
                        cx.notify();
                    })),
                );
            }
            actions = actions.child(self.summary(colors, cx));
        }
        div()
            .absolute()
            .top(px(66.0))
            .left(px(MARGIN))
            .flex()
            .flex_col()
            .text_color(ink.alpha(1.0))
            .child(
                div()
                    .font_family(DISPLAY)
                    .text_size(px(96.0))
                    .line_height(px(90.0))
                    .whitespace_nowrap()
                    .child(format::headline(free)),
            )
            .child(
                div()
                    .pl(px(1.0))
                    .text_size(px(16.0))
                    .whitespace_nowrap()
                    .child(format!(
                        "free of {} on this disk",
                        format::bytes(self.disk.total)
                    )),
            )
            .child(actions)
    }

    fn summary(&self, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let line = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .whitespace_nowrap();
        let again = icon_button("rescan", "Scan again", Icon::Reload, colors.ink)
            .tab_index(0)
            .on_click(cx.listener(|this, _, _, cx| this.start_scan(false, cx)));
        let Some(outcome) = &self.outcome else {
            let found = self.found_bytes();
            return line
                .child(if found == 0 {
                    "Nothing to clear. This ground is clean.".to_string()
                } else {
                    format!("{} found below", format::bytes(found))
                })
                .child(again);
        };
        let mut parts = Vec::new();
        if outcome.freed > 0 {
            parts.push(format!("{} freed", format::bytes(outcome.freed)));
        }
        if outcome.trashed > 0 {
            parts.push(format!("{} moved to {BIN}", format::bytes(outcome.trashed)));
        }
        if parts.is_empty() {
            parts.push("Nothing was removed".into());
        }
        if outcome.stopped {
            parts.push("stopped early".into());
        }
        let stayed = outcome.skipped.len();
        line.child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(parts.join(", ")),
        )
        .when(stayed > 0, |line| {
            let label = format::plural(stayed, "item stayed", "items stayed");
            line.child(
                quiet(button("skipped", label), colors)
                    .h(px(34.0))
                    .px(px(12.0))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.open_panel(Some(Panel::Skipped), cx)),
                    ),
            )
        })
        .child(again)
    }

    fn size_label(&self, layer: usize) -> String {
        if self.scanning || self.cleaning.is_some() {
            return format::bytes(self.layer_size(layer));
        }
        let (ticked, size) = (self.ticked[layer], self.totals[layer]);
        if ticked > 0 && ticked < size {
            format!("{} of {}", format::bytes(ticked), format::bytes(size))
        } else {
            format::bytes(size)
        }
    }

    fn layer_labels(&self, colors: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut labels = Vec::new();
        for layer in 0..=LAYER_COUNT {
            let thickness = self.ground.thickness(layer);
            if thickness < 20.0 {
                continue;
            }
            let y = self.ground.label_y(layer);
            if layer == LAYER_COUNT {
                let y = (self.ground.edges[LAYER_COUNT] + self.ground.height) / 2.0 + 2.0;
                labels.push(
                    label_row(y)
                        .text_color(colors.on_rock.alpha(1.0))
                        .child(div().w(px(18.0)))
                        .child(layer_title("In use"))
                        .child(format::bytes(self.in_use))
                        .into_any_element(),
                );
                continue;
            }
            let bright = self.cut[layer].value() > 0.30;
            let (ink, inside) = if bright {
                (DARK, colors.layers[layer])
            } else {
                (Color::hex(0xF1F6F2), colors.buried(layer))
            };
            let kind = Layer::ALL[layer];
            let tick = self.tick_of(layer);
            let locked = kind.fate() == Fate::Locked;
            labels.push(
                label_row(y)
                    .text_color(ink.alpha(1.0))
                    .child(if locked || self.scanning {
                        div().w(px(18.0)).into_any_element()
                    } else {
                        // The target is larger than the box it shows.
                        div()
                            .id(("tick", layer))
                            .role(Role::CheckBox)
                            .aria_label(kind.title())
                            .aria_toggled(toggled(tick))
                            .tab_index(0)
                            .m(px(-9.0))
                            .p(px(9.0))
                            .rounded(px(8.0))
                            .cursor(CursorStyle::PointingHand)
                            .focus_visible(move |style| style.bg(ink.alpha(0.2)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.tick_layer(layer, cx);
                            }))
                            .child(tick_box(tick, ink, inside))
                            .into_any_element()
                    })
                    .child(layer_title(kind.title()))
                    .child(self.size_label(layer))
                    .into_any_element(),
            );
        }
        labels
    }

    /// Everything below the horizon answers to the pointer, along the true edges.
    fn terrain(&self, width: f32, height: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let top = self.horizon.value() - 20.0;
        div()
            .id("terrain")
            .absolute()
            .left_0()
            .top(px(top))
            .w(px(width - self.panel_out() * self.side.width))
            .h(px(height - top))
            .when(self.hover.is_some(), |terrain| {
                terrain.cursor(CursorStyle::PointingHand)
            })
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let at = (event.position.x.into(), event.position.y.into());
                this.pointer = Some(at);
                if this.ground.hit(at.0, at.1) != this.hover {
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !inside && this.pointer.take().is_some() {
                    cx.notify();
                }
            }))
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                let at = event.position();
                let Some(layer) = this.ground.hit(at.x.into(), at.y.into()) else {
                    return;
                };
                if this.scanning || this.cleaning.is_some() {
                    return;
                }
                let panel = panel_for(layer);
                this.open_panel((this.panel != Some(panel)).then_some(panel), cx);
            }))
    }

    fn side_panel(&self, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let open = self.panel_out();
        let body = match self.last_panel {
            Panel::Layer(layer) => self.layer_panel(layer, colors, cx),
            Panel::InUse => self.in_use_panel(colors, cx),
            Panel::Skipped => self.skipped_panel(colors, cx),
        };
        panel_frame(colors, self.side.width, open, self.panel_top).child(body)
    }

    fn panel_head(
        &self,
        title: impl Into<SharedString>,
        swatch: Option<Color>,
        about: impl Into<SharedString>,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .px(px(24.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .children(
                        swatch.map(|color| {
                            div().size(px(18.0)).rounded(px(3.0)).bg(color.alpha(1.0))
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_family(DISPLAY)
                            .text_size(px(27.0))
                            .whitespace_nowrap()
                            .child(title.into()),
                    )
                    .child(
                        icon_button("panel-close", "Close panel", Icon::Chevron, colors.ink)
                            .tab_index(0)
                            .on_click(cx.listener(|this, _, _, cx| this.open_panel(None, cx))),
                    ),
            )
            .child(
                div()
                    .pt(px(8.0))
                    .pb(px(16.0))
                    .text_size(px(13.5))
                    .line_height(px(20.0))
                    .text_color(colors.muted.alpha(1.0))
                    .child(about.into()),
            )
    }

    fn layer_panel(&self, layer: usize, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let kind = Layer::ALL[layer];
        let rows: Vec<usize> = self
            .report
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.layer == kind)
            .map(|(ix, _)| ix)
            .collect();
        let ticked = rows
            .iter()
            .filter(|&&ix| self.report.items[ix].selected)
            .count();
        let count = rows.len();
        let largest = rows
            .first()
            .map_or(1, |&ix| self.report.items[ix].size.max(1));
        let tick = self.tick_of(layer);
        let locked = kind.fate() == Fate::Locked;
        let ink = colors.ink;

        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.0))
            .mx(px(12.0))
            .px(px(12.0))
            .h(px(40.0))
            .rounded(px(6.0))
            .bg(colors.well.alpha(1.0))
            .text_size(px(13.5))
            .font_weight(FontWeight::SEMIBOLD);
        let bar = if locked {
            bar.child(
                div()
                    .flex_1()
                    .child(format::plural(count, "place", "places")),
            )
            .child(format::bytes(self.totals[layer]))
            .into_any_element()
        } else {
            bar.id("tick-all")
                .role(Role::CheckBox)
                .aria_label("Everything in this layer")
                .aria_toggled(toggled(tick))
                .tab_index(0)
                .cursor(CursorStyle::PointingHand)
                .hover(move |style| style.bg(ink.alpha(0.14)))
                .on_click(cx.listener(move |this, _, _, cx| this.tick_layer(layer, cx)))
                .child(tick_box(tick, ink, colors.paper))
                .child(div().flex_1().child(format!(
                    "{} of {} ticked",
                    format::count(ticked as u64),
                    format::count(count as u64)
                )))
                .child(format::bytes(self.ticked[layer]))
                .into_any_element()
        };

        let palette = *colors;
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.panel_head(
                kind.title(),
                Some(colors.layers[layer]),
                kind.about(),
                colors,
                cx,
            ))
            .child(bar)
            .child(
                self.listed("items-bar", layer, uniform_list(
                    ("items", layer),
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|row| this.item_row(rows[row], largest, &palette, cx))
                            .collect::<Vec<_>>()
                    }),
                ), colors, cx)
                
                .mt(px(6.0)),
            )
    }

    fn item_row(
        &self,
        ix: usize,
        largest: u64,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The list can outlive the report it was made for by one frame.
        let Some(item) = self.report.items.get(ix) else {
            return div().h(px(56.0)).into_any_element();
        };
        let ink = colors.ink;
        let tick = if item.selected { Tick::On } else { Tick::Off };
        let locked = item.command.is_some();
        let group: SharedString = format!("row-{ix}").into();
        let path = item.path.clone();
        let copied = self.copied.as_ref() == Some(&item.path);
        let share = (item.size as f32 / largest as f32).clamp(0.004, 1.0);
        div()
            .id(("item", ix))
            .group(group.clone())
            .h(px(56.0))
            .w_full()
            .px(px(12.0))
            .child(
                div()
                    .id(("item-hit", ix))
                    .when(!locked, |row| {
                        row.role(Role::CheckBox)
                            .aria_label(item.name.clone())
                            .aria_toggled(toggled(tick))
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(move |this, _, _, cx| this.tick_item(ix, cx)))
                    })
                    .relative()
                    .h(px(54.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .rounded(px(6.0))
                    .hover(move |style| style.bg(ink.alpha(0.06)))
                    .when(!locked, |row| row.child(tick_box(tick, ink, colors.paper)))
                    .child(two_lines(
                        item.name.clone(),
                        if copied {
                            format!("Copied: {}", item.command.as_deref().unwrap_or_default())
                        } else {
                            item.note.clone()
                        },
                        colors,
                    ))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format::bytes(item.size)),
                    )
                    .child(if let Some(command) = item.command.clone() {
                        quiet(
                            button(("copy", ix), if copied { "Copied" } else { "Copy" }),
                            colors,
                        )
                        .h(px(32.0))
                        .px(px(12.0))
                        .text_size(px(13.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                            this.copied = Some(path.clone());
                            cx.notify();
                        }))
                        .into_any_element()
                    } else {
                        icon_button(("reveal", ix), "Show in Files", Icon::Open, colors.muted)
                            .mr(px(-8.0))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::desktop::reveal(path.clone());
                            })
                            .into_any_element()
                    })
                    .child(size_bar(
                        share,
                        colors.layers[item.layer as usize],
                        if locked { 12.0 } else { 42.0 },
                        colors,
                    )),
            )
            .into_any_element()
    }

    fn in_use_panel(&self, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let used = self.disk.total.saturating_sub(self.disk.free);
        let home = self.report.home_bytes;
        let about = format!(
            "{} is in your home folder, with the layers above. The other {} is the system and its \
             apps. Click a folder to open it.",
            format::bytes(home),
            format::bytes(used.saturating_sub(home))
        );
        let largest = self
            .report
            .folders
            .first()
            .map_or(1, |folder| folder.size.max(1));
        let palette = *colors;
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.panel_head("In use", Some(colors.rock), about, colors, cx))
            .child(
                self.listed("folders-bar", 0, uniform_list(
                    "folders",
                    self.report.folders.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, _| {
                        range
                            .filter_map(|ix| Some((ix, this.report.folders.get(ix)?)))
                            .map(|(ix, folder)| {
                                let ink = palette.ink;
                                let path = folder.path.clone();
                                let home = this.env.as_ref().map(|env| env.home.clone());
                                let shown = home.map_or_else(
                                    || path.display().to_string(),
                                    |home| scan::display_path(&path, &home),
                                );
                                div().h(px(48.0)).w_full().px(px(12.0)).child(
                                    div()
                                        .id(("folder", ix))
                                        .relative()
                                        .h(px(46.0))
                                        .px(px(12.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(12.0))
                                        .rounded(px(6.0))
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(move |style| style.bg(ink.alpha(0.06)))
                                        .on_click(move |_, _, _| crate::desktop::open(path.clone()))
                                        .text_size(px(14.0))
                                        .child(div().flex_1().min_w_0().truncate().child(shown))
                                        .child(
                                            div()
                                                .flex_none()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(format::bytes(folder.size)),
                                        )
                                        .child(size_bar(
                                            folder.size as f32 / largest as f32,
                                            palette.muted,
                                            12.0,
                                            &palette,
                                        )),
                                )
                            })
                            .collect::<Vec<_>>()
                    }),
                ), colors, cx)
                ,
            )
    }

    fn skipped_panel(&self, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let skipped = self
            .outcome
            .as_ref()
            .map(|outcome| outcome.skipped.clone())
            .unwrap_or_default();
        let palette = *colors;
        let row_width=(self.side.width-48.0).max(200.0);
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.panel_head(
                "What stayed",
                None,
                "Strata checks every item again right before removing it. \
                 These didn't pass, or something held on to them.",
                colors,
                cx,
            ))
            .child(
                self.listed("skipped-bar", 0, uniform_list("skipped", skipped.len(), move |range, _, _| {
                    range
                        .map(|ix| {
                            div()
                                .h(px(85.0))
                                .w_full()
                                .px(px(24.0))
                                .flex()
                                .items_center()
                                .child(div().w(px(row_width)).min_w_0().flex().flex_col().gap(px(3.0))
                                    .child(div().text_size(px(14.0)).truncate().child(skipped[ix].name.clone()))
                                    .child(div().text_size(px(12.5)).line_height(px(17.0)).line_clamp(3)
                                        .text_color(palette.muted.alpha(1.0)).child(skipped[ix].reason.clone())))
                        })
                        .collect::<Vec<_>>()
                }), colors, cx)
                ,
            )
    }

    fn confirm_sheet(&self, height: f32, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let open = self.sheet.value().clamp(0.0, 1.1);
        let mut rows = Vec::new();
        for (ix, layer) in Layer::ALL.into_iter().enumerate() {
            let chosen: Vec<&Item> = self.items_of(ix).filter(|item| item.selected).collect();
            if chosen.is_empty() {
                continue;
            }
            let size = chosen.iter().map(|item| item.size).sum();
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .h(px(46.0))
                    .child(
                        div()
                            .size(px(16.0))
                            .rounded(px(3.0))
                            .bg(colors.layers[ix].alpha(1.0)),
                    )
                    .child(two_lines(
                        layer.title().into(),
                        format!(
                            "{}, {}",
                            format::plural(chosen.len(), "item", "items"),
                            match layer.fate() {
                                Fate::Trash => format!("moved to {BIN}"),
                                _ => "deleted for good".into(),
                            }
                        ),
                        colors,
                    ))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.0))
                            .child(format::bytes(size)),
                    ),
            );
        }
        let to_trash: u64 = Layer::ALL.iter().filter(|layer| layer.fate()==Fate::Trash).map(|layer| self.ticked[*layer as usize]).sum();
        let note = if to_trash > 0 {
            format!("Files moved to {BIN} free their space once you empty it.")
        } else if cfg!(windows) {
            "Only copies that can be made or downloaded again, leftovers in the temp folder, and \
             things already in the Recycle Bin."
                .into()
        } else {
            "Only copies that can be made or downloaded again, and things already in the Trash."
                .into()
        };
        sheet_scrim(open)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.confirming = false;
                    cx.notify();
                }),
            )
            .child(
                sheet_card(open, height, colors)
                    .child(
                        div()
                            .font_family(DISPLAY)
                            .text_size(px(34.0))
                            .line_height(px(40.0))
                            .child(format!("Clear {}?", format::bytes(self.ticked_bytes()))),
                    )
                    .child(div().pt(px(12.0)).pb(px(8.0)).children(rows))
                    .child(
                        div()
                            .pt(px(8.0))
                            .pb(px(22.0))
                            .text_size(px(13.5))
                            .line_height(px(20.0))
                            .text_color(colors.muted.alpha(1.0))
                            .child(note),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(10.0))
                            .child(solid(button("confirm", "Clear"), colors).flex_1().on_click(
                                cx.listener(|this, _, window, cx| {
                                    window.focus(&this.focus.clone(), cx);
                                    this.start_cleaning(cx)
                                }),
                            ))
                            .child(
                                quiet(button("cancel", "Keep everything"), colors)
                                    .flex_1()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        window.focus(&this.focus.clone(), cx);
                                        this.confirming = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }

    fn vitals_view(
        &self,
        width: f32,
        height: f32,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let has_gpu = sample_has_gpu(self.samples.back());
        let layout = VitalsLayout::new(height, has_gpu);
        let shift = self.shift(View::Vitals, width);
        let stage = self.stage.value().clamp(0.0, 1.0);
        let open_width = self.vitals_width(width);
        let page = div()
            .absolute()
            .top_0()
            .left(px(shift))
            .w(px(width))
            .h(px(height))
            .overflow_hidden();
        let Some(sample) = self.samples.back() else {
            return page.when(self.processes_out() > 0.002, |page| page.child(self.process_panel(None, colors, cx)));
        };
        // Figures grow for people who watch from further away.
        let grow = 1.0 + stage * ((width / 1180.0).min(height / 760.0) * 1.25 - 1.0).clamp(0.0, 1.2);
        let on_rock = colors.on_rock;
        let strip = |top: f32| {
            div()
                .absolute()
                .left(px(MARGIN))
                .top(px(top))
                .h(px(44.0))
                .flex()
                .items_center()
                .gap(px(14.0))
                .whitespace_nowrap()
                .text_size(px(14.0))
                .text_color(on_rock.alpha(1.0))
        };
        let mut facts = vec![format!("{} threads, a ridge for each", sample.cores.len())];
        if sample.cpu_mhz > 0 {
            facts.push(format!("{:.1} GHz", sample.cpu_mhz as f32 / 1000.0));
        }
        if let Some(temp) = sample.cpu_temp {
            facts.push(format!("{temp:.0} °C"));
        }
        facts.extend(sample.load.map(|load| format!("load {load:.2}")));

        let memory = sample.memory;
        let mut memory_facts = vec![format!("{} GiB cached", format::gib(memory.cached))];
        // The button beside it comes first.
        if memory.swap_total > 0 && open_width > 640.0 {
            memory_facts.push(format!("{} GiB in swap", format::gib(memory.swap_used)));
        }
        let gpu = match &sample.gpu {
            None => strip(layout.lake.1 + 5.0)
                .child(strip_title("GPU"))
                .child(if cfg!(windows) {
                    "No readings from Windows for this card."
                } else {
                    "No readings. Strata looks for an NVIDIA driver or an AMD or Intel card."
                }),
            Some(gpu) => {
                let mut facts = vec![gpu.name.clone()];
                if let (Some(used), Some(total)) = (gpu.memory_used, gpu.memory_total) {
                    facts.push(format!(
                        "{} of {} GiB",
                        format::gib(used),
                        format::gib(total)
                    ));
                }
                facts.extend(gpu.temp.map(|temp| format!("{temp:.0} °C")));
                facts.extend(gpu.watts.map(|watts| format!("{watts:.0} W")));
                facts.extend(gpu.mhz.map(|mhz| format!("{mhz} MHz")));
                strip(layout.lake.1 + 5.0)
                    .child(strip_title("GPU"))
                    .children(gpu.busy.map(|busy| strip_figure(percent(busy))))
                    .child(dotted(&facts))
            }
        };

        page.child(
            div()
                .absolute()
                .left(px(MARGIN))
                .top(px(66.0 - 26.0 * stage))
                .child(
                    div()
                        .font_family(DISPLAY)
                        .text_size(px(96.0 * grow))
                        .line_height(px(90.0 * grow))
                        .child(percent(sample.cpu)),
                )
                .child(
                    div()
                        .pl(px(1.0))
                        .text_size(px(16.0))
                        .whitespace_nowrap()
                        .child(if self.cpu_name.is_empty() {
                            "CPU in use".to_string()
                        } else {
                            format!("of {}", self.cpu_name)
                        }),
                )
                .child(
                    div()
                        .pl(px(1.0))
                        .pt(px(4.0))
                        .text_size(px(14.0))
                        .text_color(colors.muted.alpha(1.0))
                        .child(dotted(&facts)),
                )
                .child(self.flow_row(sample, colors)),
        )
        .child(
            strip(layout.ridge_foot + 15.0)
                .child(strip_title("Memory"))
                .child(strip_figure(format!(
                    "{} of {} GiB",
                    format::gib(memory.used),
                    format::gib(memory.total)
                )))
                .child(dotted(&memory_facts)),
        )
        .child(gpu)
        .child(
            div()
                .absolute()
                .left(px(8.0))
                .top(px(layout.chamber.1 + 12.0))
                .w(px(open_width - 16.0))
                .flex()
                .justify_between()
                .text_size(px(12.0))
                .text_color(on_rock.alpha(0.8))
                .child(format!("{:.0} seconds ago", self.span.value() + 1.0))
                .child("now"),
        )
        .when(stage < 0.998, |page| {
            page.when(self.processes_out() > 0.002, |page| page.child(self.process_panel(Some(sample), colors, cx)))
                .when(stage < 0.02, |page| page.child(self.grip(View::Vitals, self.processes_out() * self.side.width, width, colors, cx)))
                .child(
                div()
                    .absolute()
                    .left(px(open_width - 148.0))
                    .top(px(layout.ridge_foot + 19.0))
                    .opacity(1.0 - stage)
                    .child(
                        quiet(
                            button("showcase", "Showcase"),
                            &Palette { ink: on_rock, ..*colors },
                        )
                        .h(px(34.0))
                        .px(px(14.0))
                        .gap(px(8.0))
                        .text_size(px(13.5))
                        .child(icon(Icon::Expand, 14.0, on_rock))
                        .on_click(cx.listener(|this, _, window, cx| this.set_stage(true, window, cx))),
                    ),
            )
        })
        .when(stage > 0.5, |page| {
            let now = when::local(scan::now());
            let mut busiest: Vec<&Process> = sample.processes.iter().collect();
            busiest.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
            page.child(
                div()
                    .absolute()
                    .right(px(MARGIN))
                    .top(px(34.0))
                    .opacity((stage - 0.5) * 2.0)
                    .flex()
                    .flex_col()
                    .items_end()
                    .child(
                        div()
                            .font_family(DISPLAY)
                            .text_size(px(44.0 * grow))
                            .line_height(px(46.0 * grow))
                            .child(format!("{:02}:{:02}", now.hour, now.minute)),
                    )
                    .children(busiest.iter().take(3).map(|process| {
                        div()
                            .text_size(px(14.0))
                            .line_height(px(21.0))
                            .text_color(colors.muted.alpha(1.0))
                            .child(format!("{}  {:.1}%", process.name, process.cpu * 100.0))
                    })),
            )
            // Anywhere but the sun, a click ends the show.
            .child(
                div()
                    .id("stage")
                    .absolute()
                    .size_full()
                    .on_click(cx.listener(|this, _, window, cx| this.set_stage(false, window, cx))),
            )
        })
    }

    /// What goes through the network and the disks, and the battery.
    fn flow_row(&self, sample: &Sample, colors: &Palette) -> Div {
        let flow = sample.flow;
        let mut cells = vec![
            ("Download", format::speed(flow.down)),
            ("Upload", format::speed(flow.up)),
            ("Disk read", format::speed(flow.read)),
            ("Disk write", format::speed(flow.write)),
        ];
        if let Some(battery) = sample.battery {
            let name = if battery.charging { "Charging" } else { "Battery" };
            let mut text = percent(battery.charge);
            if let Some(minutes) = battery.minutes {
                text += &format!(", {}", format::minutes(minutes));
            }
            cells.push((name, text));
        }
        div().flex().pt(px(12.0)).children(cells.into_iter().map(|(name, figure)| {
            div()
                .w(px(if name == "Battery" || name == "Charging" { 130.0 } else { 92.0 }))
                .flex_none()
                .whitespace_nowrap()
                .child(div().text_size(px(12.0)).text_color(colors.muted.alpha(1.0)).child(name))
                .child(div().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).child(figure))
        }))
    }

    fn process_panel(
        &self,
        sample: Option<&Sample>,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let ink = colors.ink;
        let choice =
            |id: &'static str, label: &'static str, sort: SortBy, cx: &mut Context<Self>| {
                let active = self.sort == sort;
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label)
                    .aria_selected(active)
                    .tab_index(0)
                    .flex_1()
                    .min_w_0()
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .cursor(CursorStyle::PointingHand)
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink.alpha(if active { 1.0 } else { 0.7 }))
                    .when(active, |choice| choice.bg(colors.paper.alpha(1.0)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sort = sort;
                        this.refresh_gpu_selection();
                        cx.notify();
                    }))
                    .child(label)
            };
        let gpu=self.processes_gpu.clone();
        let palette = *colors;
        let list = if self.sort==SortBy::Gpu {
            let report=gpu.clone();
            uniform_list("gpu-processes",report.rows.len(),cx.processor(move |this,range:std::ops::Range<usize>,_,cx|{
                range.map(|ix|this.gpu_process_row(ix,&report.rows[ix],&palette,cx)).collect::<Vec<_>>()
            }))
        } else {
            let processes=if self.sort==SortBy::Cpu {self.processes_cpu.clone()}else{self.processes_memory.clone()};
            let total = sample.map_or(1, |sample| sample.memory.total.max(1));
            let largest = processes.first().map_or(1.0, |first| self.share_of(first, total)).max(0.02);
            uniform_list("processes",processes.len(),cx.processor(move |this,range:std::ops::Range<usize>,_,cx|{
                range.map(|ix|this.process_row(ix,&processes[ix],largest,total,&palette,cx)).collect::<Vec<_>>()
            }))
        };
        panel_frame(colors, self.side.width, self.processes_out(), self.panel_top)
            .child(
                div()
                    .px(px(24.0))
                    .flex_none()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(div().flex_1().font_family(DISPLAY).text_size(px(27.0)).child("Processes"))
                            .child(
                                icon_button("processes-close", "Close panel", Icon::Chevron, ink)
                                    .tab_index(0)
                                    .on_click(cx.listener(|this, _, _, cx| this.open_side(false, cx))),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(8.0))
                            .pb(px(14.0))
                            .text_size(px(13.5))
                            .text_color(colors.muted.alpha(1.0))
                            .child(match sample {
                                Some(sample) => format!("{} running, {}",format::count(sample.process_count as u64),if cfg!(windows){"individual processes"}else if cfg!(target_os="linux"){"verified app groups"}else{"grouped by app"}),
                                None => "Taking the first reading".into(),
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .p(px(3.0))
                            .mb(px(8.0))
                            .rounded(px(7.0))
                            .bg(colors.well.alpha(1.0))
                            .child(choice("sort-cpu", "CPU", SortBy::Cpu, cx))
                                   .child(choice("sort-memory", if cfg!(target_os="linux") && self.side.width>=380.0 {"Memory · RSS"}else{"Memory"}, SortBy::Memory, cx))
                            .child(choice("sort-gpu", "GPU", SortBy::Gpu, cx)),
                    )
                    .child(self.process_metric_header(&gpu, colors))
             )
             .when(self.sort==SortBy::Gpu && gpu.rows.is_empty(), |p|p.child(
                 div().flex_1().min_h_0().px(px(24.0)).pt(px(18.0)).text_size(px(13.5))
                     .text_color(colors.muted.alpha(1.0)).child(match gpu.status {
                         GpuStatus::Reading=>"Waiting for GPU data",
                         GpuStatus::Unavailable=>"This driver does not expose readable process counters.",
                         GpuStatus::Partial=>"No GPU clients could be read. Some counters or permissions are missing.",
                         GpuStatus::Ready=>"No GPU clients reported.",
                         GpuStatus::Fixture=>"No simulated GPU clients.",
                     })))
             .when(self.sort!=SortBy::Gpu || !gpu.rows.is_empty(), |p|p.child(
                 self.listed(if self.sort==SortBy::Gpu {"gpu-processes-bar"}else{"processes-bar"},0,list,colors,cx)))
             .when(self.sort==SortBy::Gpu,|p|p.child(div().flex_none().px(px(24.0)).pt(px(6.0)).pb(px(12.0))
                 .text_size(px(11.5)).text_color(colors.muted.alpha(1.0))
                 .child("GPU mem is driver-reported; shared memory may overlap.")))
    }

    /// Keep the list top fixed when changing metrics; no shifting the rows.
    fn process_metric_header(&self,gpu:&GpuProcesses,colors:&Palette)->Div {
        let muted=colors.muted.alpha(1.0);
        let line=|s:String|div().min_w_0().truncate().text_color(muted).child(s);
        let mut header=div().h(px(46.0)).flex().flex_col().gap(px(4.0)).pb(px(8.0)).text_size(px(12.0));
        match self.sort {
            SortBy::Cpu=>{header=header.child(line("CPU share across all logical cores".into()));}
            SortBy::Memory=>{
                if cfg!(target_os="linux"){
                    header=header.child(line("RSS may count shared memory twice.".into()))
                        .child(line(self.memory_detail.as_ref().map_or_else(
                            ||"Select a process to measure PSS.".into(),
                            |(process,detail)|format!("{detail} · {}",process.name))));
                }else if cfg!(windows){
                    header=header.child(line("Private working set when available.".into()));
                }
            }
            SortBy::Gpu=>{
                let status=match gpu.status {
                    GpuStatus::Reading=>"Taking the first GPU reading".into(),
                    GpuStatus::Unavailable=>"GPU counters unavailable".into(),
                    GpuStatus::Partial=>format!("Partial · — unknown · {}",gpu.source),
                    GpuStatus::Ready=>format!("Busiest engine · {}",gpu.source),
                    GpuStatus::Fixture=>"SIMULATED · demo only".into(),
                };
                header=header.child(line(status)).child(
                    div().flex().items_center().gap(px(8.0)).text_color(muted)
                        .child(div().flex_1().min_w_0().child("App"))
                        .child(div().w(px(58.0)).flex_none().text_right().child("GPU %"))
                        .child(div().w(px(88.0)).flex_none().text_right().child("GPU mem")));
            }
        }
        header
    }

    fn gpu_process_row(&self,ix:usize,row:&GpuProcess,colors:&Palette,cx:&mut Context<Self>)->AnyElement {
        let process=&row.process;
        if let Some((reviewed,ending))=&self.ending && !matches!(ending,Ending::Asking) && reviewed.same_group(process) {
            return self.ending_row(reviewed,ending,colors,cx).into_any_element();
        }
        let target=process.clone();
        let group:SharedString=format!("gpu-process-{ix}").into();
        let can_review=end::review_refusal(process).is_none();
        let busy=row.busy.filter(|v|*v>0.0||!row.busy_incomplete).map_or_else(||"—".into(),|v|
            if v>0.0&&v<0.001 {if row.busy_incomplete{"—".into()}else{"<0.1%".into()}}
            else {format!("{}{:.1}%",if row.busy_incomplete{"≥"}else{""},v*100.0)});
        let memory=row.memory.filter(|v|*v>0||!row.memory_incomplete).map_or_else(||"—".into(),|v|
            format!("{}{}",if row.memory_incomplete{"≥"}else{""},if v>0&&v<(1<<20){format::bytes(v)}else{format::memory(v)}));
        let metric=|s:String,width:f32,known:bool|div().w(px(width)).flex_none().min_w_0().truncate()
            .text_right().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD)
            .text_color(if known{colors.ink.alpha(1.0)}else{colors.muted.alpha(1.0)}).child(s);
        div().id(("gpu-process-row",ix)).group(group.clone()).relative().w_full().px(px(24.0)).h(px(46.0))
            .flex_none().flex().items_center().gap(px(8.0))
            .child(div().relative().flex_1().min_w_0().flex().items_center().gap(px(5.0)).text_size(px(14.0))
                .child(div().min_w_0().truncate().child(process.name.clone()))
                .when(process.count>1,|r|r.child(div().flex_none().text_color(colors.muted.alpha(1.0)).child(format!("× {}",process.count))))
                .when(can_review,|r|r.child(
                    div().absolute().right_0().invisible().group_hover(group,|style|style.visible())
                        .bg(colors.paper.alpha(1.0)).rounded(px(5.0))
                        .child(quiet(button(("end-gpu",ix),"End"),colors).h(px(26.0)).px(px(9.0)).text_size(px(12.0))
                            .on_click(cx.listener(move |this,_,_,cx|{
                                cx.stop_propagation();
                                if end::review_refusal(&target).is_none(){this.ending=Some((target.clone(),Ending::Asking));cx.notify();}
                            })))) ))
            .child(metric(busy,58.0,row.busy.is_some()))
            .child(metric(memory,88.0,row.memory.is_some()))
            .when_some(row.busy,|r,busy|r.child(size_bar(busy,colors.heat(busy),24.0,colors).right(px(24.0))))
            .into_any_element()
    }

    fn process_row(
        &self,
        ix: usize,
        process: &Process,
        largest: f32,
        total: u64,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let share = self.share_of(process, total);
        let color = match self.sort {
            SortBy::Cpu => colors.heat(process.cpu * 2.0),
            SortBy::Memory => colors.water,
            SortBy::Gpu => colors.water,
        };
        if let Some((reviewed, ending)) = &self.ending
            && !matches!(ending, Ending::Asking)
            && reviewed.same_group(process)
        {
            return self.ending_row(reviewed, ending, colors, cx).into_any_element();
        }
        let group: SharedString = format!("process-{ix}").into();
        let reviewed = process.clone();
        let memory_review=process.clone();
        let memory_click=cfg!(target_os="linux") && self.sort==SortBy::Memory && process.identity.is_some();
        let memory_selected=memory_click && self.memory_detail.as_ref().is_some_and(|(reviewed,_)|reviewed.same_group(process));
        let hover_ink=colors.ink;
        let can_review=end::review_refusal(process).is_none();
        div().id(("process-row",ix))
            .group(group.clone())
            .when(memory_click, |row| row.role(Role::Button)
                .aria_label(format!("Read proportional memory for {}",process.name))
                .tab_index(0)
                .cursor(CursorStyle::PointingHand)
                .hover(move |style|style.bg(hover_ink.alpha(0.06)))
                .on_click(cx.listener(move |this,_,_,cx| this.read_process_memory(memory_review.clone(),cx))))
            .when(memory_selected, |row|row.bg(colors.ink.alpha(0.06)))
            .relative()
            .w_full()
            .px(px(24.0))
            .h(px(46.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap(px(6.0))
                    .text_size(px(14.0))
                    .child(div().min_w_0().truncate().child(process.name.clone()))
                    .when(process.count > 1, |name| {
                        name.child(
                            div()
                                .flex_none()
                                .text_color(colors.muted.alpha(1.0))
                                .child(format!("× {}", process.count)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .invisible()
                    .when(can_review, |row|row.group_hover(group, |style| style.visible()))
                    .child(
                        quiet(button(("end", ix), "End"), colors)
                            .h(px(28.0))
                            .px(px(12.0))
                            .text_size(px(12.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if !can_review {return;}
                                this.ending = Some((reviewed.clone(), Ending::Asking));
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .min_w(px(46.0))
                    .flex()
                    .justify_end()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(match self.sort {
                        SortBy::Cpu => format!("{:.1}%", process.cpu * 100.0),
                        SortBy::Memory => format::memory(process.memory),
                        SortBy::Gpu => "—".into(),
                    }),
            )
            .child(size_bar(share / largest, color, 24.0, colors).right(px(24.0)))
            .into_any_element()
    }

    fn read_process_memory(&mut self, process:Process, cx:&mut Context<Self>) {
        if self.memory_detail.as_ref().is_some_and(|(reviewed,detail)|reviewed.same_group(&process)&&detail=="Reading…"){return;}
        self.memory_detail=Some((process.clone(),"Reading…".into()));
        cx.notify();
        cx.spawn(async move |this,cx| {
            let target=process.clone();
            let detail=cx.background_executor().spawn(async move {
                #[cfg(target_os="linux")] { match vitals::proportional_memory(&target) {
                    Ok((pss,uss))=>format!("PSS {} · private {}",format::memory(pss),format::memory(uss)),
                    Err(_)=>"Unavailable or process changed".into(),
                }}
                #[cfg(not(target_os="linux"))] {let _=target; "Unavailable".into()}
            }).await;
            let _=this.update(cx,|this,cx| {
                if this.memory_detail.as_ref().is_some_and(|(reviewed,_)|reviewed.same_group(&process)){
                    this.memory_detail=Some((process,detail)); cx.notify();
                }
            });
        }).detach();
    }
    fn share_of(&self, process: &Process, total: u64) -> f32 {
        match self.sort {
            SortBy::Cpu => process.cpu,
            SortBy::Memory => process.memory as f32 / total as f32,
            SortBy::Gpu => 0.0,
        }
    }

    /// Review a frozen process group in an overlay. The list below doesn't
    /// move and a fresh sample cannot silently expand the confirmed target.
    fn process_confirmation(&self, height:f32, colors:&Palette,cx:&mut Context<Self>)->Option<Div> {
        let (process,Ending::Asking)=self.ending.as_ref()? else{return None};
        let reviewed=process.clone();
        let pids=process.members.iter().map(|m|m.pid.to_string()).collect::<Vec<_>>().join(", ");
        let executable=process.description();
        Some(sheet_scrim(1.0).on_mouse_down(MouseButton::Left,cx.listener(|this,_,_,cx|{
            this.ending=None;cx.notify();
        })).child(sheet_card(1.0,height,colors)
            .child(div().font_family(DISPLAY).text_size(px(28.0)).line_height(px(34.0)).child("End process?"))
            .child(div().pt(px(8.0)).text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).child(process.name.clone()))
            .child(div().id("end-review").max_h(px(160.0)).overflow_y_scroll().pt(px(10.0)).pb(px(8.0))
                .child(div().text_size(px(12.0)).text_color(colors.muted.alpha(1.0)).child(if cfg!(target_os="linux"){"Executable"}else{"Process name"}))
                .child(div().text_size(px(13.0)).line_height(px(19.0)).child(executable))
                .child(div().pt(px(8.0)).text_size(px(12.0)).text_color(colors.muted.alpha(1.0)).child(format!("Reviewed PIDs ({})",process.members.len())))
                .child(div().text_size(px(13.0)).line_height(px(19.0)).child(pids)))
            .child(div().pt(px(8.0)).pb(px(18.0)).text_size(px(13.5)).text_color(colors.muted.alpha(1.0)).child("Unsaved work may be lost. Only the reviewed process identities will be signalled."))
            .child(div().flex().gap(px(10.0))
                .child(quiet(button("process-keep","Keep"),colors).flex_1().on_click(cx.listener(|this,_,_,cx|{this.ending=None;cx.notify();})))
                .child(solid(button("process-end","End"),colors).flex_1().on_click(cx.listener(move |this,_,_,cx|this.end(&reviewed,false,cx)))))))
    }
    /// A row whose app is being ended: a question, then what came of it.
    fn ending_row(&self, process: &Process, ending: &Ending, colors: &Palette, cx: &mut Context<Self>) -> Div {
        let small = |button: Stateful<Div>| button.h(px(28.0)).px(px(12.0)).text_size(px(12.5));
        let drop = |label: &'static str, cx: &mut Context<Self>| {
            small(quiet(button("end-no", label), colors)).on_click(cx.listener(|this, _, _, cx| {
                this.ending = None;
                cx.notify();
            }))
        };
        let strike = |label: &'static str, force: bool, cx: &mut Context<Self>| {
            let process = process.clone();
            small(solid(button("end-yes", label), colors))
                .on_click(cx.listener(move |this, _, _, cx| this.end(&process, force, cx)))
        };
        let row = div().h(px(46.0)).w_full().px(px(24.0)).flex_none().flex().items_center().gap(px(8.0));
        let text = |text: String| {
            div().flex_1().min_w_0().text_size(px(13.5)).line_height(px(17.0)).max_h(px(36.0)).overflow_hidden().child(text)
        };
        match ending {
            Ending::Asking => row
                .child(text(format!("End {}? Unsaved work may be lost.", process.name)))
                // Where the first button was, a second click by accident does no harm.
                .child(drop("Keep", cx))
                .child(strike("End", false, cx)),
            Ending::Closing(since) if since.elapsed() < PATIENCE => {
                row.child(text(format!("{} was asked to close.", process.name)))
            }
            Ending::Closing(_) => row
                .child(text(format!("{} is still open.", process.name)))
                .child(strike("Force it", true, cx))
                .child(drop("Leave it", cx)),
            // Without a window there is nothing to ask, but it can still be forced.
            Ending::Refused(reason) if reason.contains("no window") => row
                .child(text(format!("{} has no window to close.", process.name)))
                .child(strike("Force it", true, cx))
                .child(drop("Leave it", cx)),
            Ending::Refused(reason) => row.child(text(format!("{reason}, so it stays."))).child(drop("OK", cx)),
        }
    }

    /// With its own frame, the window also has to offer its edges for resizing.
    fn resize_edges(&self, window: &Window) -> Vec<Stateful<Div>> {
        let Decorations::Client { tiling } = window.window_decorations() else {
            return Vec::new();
        };
        if tiling.is_tiled() || window.is_maximized() {
            return Vec::new();
        }
        let side = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
            div().id(id).absolute().cursor(cursor).on_mouse_down(
                MouseButton::Left,
                move |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(edge);
                },
            )
        };
        let (thin, corner) = (px(EDGE), px(EDGE * 2.6));
        vec![
            side("top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                .top_0()
                .left_0()
                .w_full()
                .h(thin),
            side("bottom", ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
                .bottom_0()
                .left_0()
                .w_full()
                .h(thin),
            side("left", ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                .top_0()
                .left_0()
                .h_full()
                .w(thin),
            side("right", ResizeEdge::Right, CursorStyle::ResizeLeftRight)
                .top_0()
                .right_0()
                .h_full()
                .w(thin),
            side(
                "top-left",
                ResizeEdge::TopLeft,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .top_0()
            .left_0()
            .size(corner),
            side(
                "top-right",
                ResizeEdge::TopRight,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .top_0()
            .right_0()
            .size(corner),
            side(
                "bottom-left",
                ResizeEdge::BottomLeft,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .bottom_0()
            .left_0()
            .size(corner),
            side(
                "bottom-right",
                ResizeEdge::BottomRight,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .bottom_0()
            .right_0()
            .size(corner),
        ]
    }

    /// The vitals flow at 30 frames a second while the window is in use, and step once a
    /// second, with each reading, while it isn't.
    fn keep_flowing(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.ticking || self.view != View::Vitals || self.samples.is_empty() {
            return;
        }
        if !window.is_window_active() || cx.reduce_motion() {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(33))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.ticking = false;
                this.clock += 0.033;
                let flow = this.samples.back().map(|sample| sample.flow).unwrap_or_default();
                this.rain += (strength(flow.down) - this.rain) * 0.06;
                this.mist += (strength(flow.up) - this.mist) * 0.06;
                if this.staged {
                    this.night.target = f32::from((this.clock / 120.0) as i32 % 2 == 1);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Strata {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_gpu_selection();
        self.start_gpu_sampling(cx);
        let area = window.viewport_size();
        let (width, height) = (f32::from(area.width), f32::from(area.height));
        if self.animate(width, height, cx.reduce_motion()) {
            window.request_animation_frame();
        }
        self.keep_flowing(window, cx);
        let own_frame = matches!(window.window_decorations(), Decorations::Client { .. });
        self.tools.scale = window.scale_factor();
        // The transparent drag bar covers the first BAR pixels on every
        // platform, even with server-side window decorations. Keep panel
        // headers/controls below it so clicks cannot also start a window move.
        self.panel_top = BAR + 6.0;
        if self.first_frame {
            self.first_frame = false;
            crate::start::trace("first frame drawn");
            window.on_next_frame(|_, _| crate::start::trace("first frame on screen"));
        }

        let colors = Palette::at(self.night.value());
        let in_view = |view: View| self.weight(view) > 0.0;
        let staged = self.stage.value() > 0.5;
        let (sun, sun_y) = (self.sun_x(width), self.sun_y());
        let ink = colors.ink;

        div()
            .id("strata")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(TEXT)
            .text_color(ink.alpha(1.0))
            .bg(colors.sky_low.alpha(1.0))
            .child(self.scene(width, height))
            .when(in_view(View::Disk), |root| {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(self.shift(View::Disk, width)))
                        .w(px(width))
                        .h(px(height))
                        .overflow_hidden()
                        .child(self.terrain(width, height, cx))
                        .child(self.headline(&colors, cx))
                        .children(self.layer_labels(&colors, cx))
                        .when(self.panel_out() > 0.002, |page| {
                            page.child(self.side_panel(&colors, cx))
                        })
                        .when(!self.scanning && self.cleaning.is_none(), |page| {
                            page.child(self.grip(View::Disk, self.panel_out() * self.side.width, width, &colors, cx))
                        }),
                )
            })
            .when(in_view(View::Map), |root| {
                root.child(self.map_view(self.shift(View::Map, width), width, height, &colors, cx))
            })
            .when(in_view(View::Vitals), |root| {
                root.child(self.vitals_view(width, height, &colors, cx))
            })
            .when(in_view(View::Tools), |root| {
                root.child(self.tools_view(self.shift(View::Tools, width), width, height, &colors, cx))
            })
            .when(!staged, |root| root.child(self.top_bar(&colors, window, cx)))
            .child(
                div()
                    .id("sun")
                    .role(Role::Button)
                    .aria_label(if self.night.target < 0.5 {
                        "Switch to night"
                    } else {
                        "Switch to day"
                    })
                    .tab_index(0)
                    .absolute()
                    .left(px(sun - 30.0))
                    .top(px(sun_y - 30.0))
                    .size(px(60.0))
                    .rounded(px(30.0))
                    .occlude()
                    .cursor(CursorStyle::PointingHand)
                    .focus_visible(move |style| style.border_2().border_color(ink.alpha(0.5)))
                    .on_click(cx.listener(|this, _, _, cx| this.flip_night(cx))),
            )
            .when(self.sheet.value() > 0.01, |root| {
                root.child(self.confirm_sheet(height, &colors, cx))
            })
            .when(self.view == View::Map, |root| root.children(self.map_sheet(height, &colors, cx)))
            .when(self.view == View::Vitals, |root|root.children(self.process_confirmation(height,&colors,cx)))
            .children(self.hold(cx))
            .children(self.preference_notice(&colors,cx))
            .when(!staged, |root| root.children(self.resize_edges(window)))
            .when(own_frame && !staged, |root| {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .border_1()
                        .border_color(colors.rock.mix(colors.on_rock, 0.3).alpha(0.55)),
                )
            })
    }
}

// ---- Pieces without state

/// A press on a button must not drag the window. On Windows it has to go on to the system.
fn keep_from_bar(cx: &mut gpui::App) {
    if !cfg!(windows) {
        cx.stop_propagation();
    }
}

/// On Linux the desktop may draw a title bar, and macOS always draws its three buttons. On Windows
/// the bar is always Strata's own.
fn draws_buttons(window: &Window) -> bool {
    if cfg!(target_os = "macos") {
        return false;
    }
    cfg!(windows) || matches!(window.window_decorations(), Decorations::Client { .. })
}

fn panel_for(layer: usize) -> Panel {
    if layer < LAYER_COUNT {
        Panel::Layer(layer)
    } else {
        Panel::InUse
    }
}

/// What dims the window behind a question, and the card that asks it.
fn sheet_scrim(open: f32) -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(Color::hex(0x060A0A).alpha(0.55 * open.min(1.0)))
        .occlude()
}

fn sheet_card(open: f32, height: f32, colors: &Palette) -> Div {
    div()
        .relative()
        .top(px((1.0 - open) * height * 0.10))
        .opacity(open.min(1.0))
        .w(px(460.0))
        .p(px(28.0))
        .flex()
        .flex_col()
        .rounded(px(10.0))
        .bg(colors.paper.alpha(1.0))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// The panel at the side, `open` of the way out.
fn panel_frame(colors: &Palette, width: f32, open: f32, top: f32) -> Div {
    div()
        .absolute()
        .top_0()
        .right(px(-width * (1.0 - open)))
        .w(px(width))
        .h_full()
        .pt(px(top))
        .flex()
        .flex_col()
        .bg(colors.paper.alpha(1.0))
        .occlude()
}

fn label_row(y: f32) -> Div {
    div()
        .absolute()
        .left(px(MARGIN))
        .top(px(y - 14.0))
        .h(px(28.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .whitespace_nowrap()
        .text_size(px(15.0))
}

fn layer_title(text: &'static str) -> Div {
    div()
        .font_family(DISPLAY)
        .text_size(px(20.0))
        .pr(px(2.0))
        .child(text)
}

fn strip_title(text: &'static str) -> Div {
    div().font_family(DISPLAY).text_size(px(22.0)).child(text)
}

fn strip_figure(text: String) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(16.0))
        .child(text)
}

/// Facts side by side, with space between them.
fn dotted(facts: &[String]) -> Div {
    div()
        .flex()
        .gap(px(16.0))
        .whitespace_nowrap()
        .children(facts.iter().cloned())
}

fn two_lines(first: String, second: String, colors: &Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().text_size(px(14.0)).truncate().child(first))
        .when(!second.is_empty(), |lines| {
            lines.child(
                div()
                    .text_size(px(12.5))
                    .text_color(colors.muted.alpha(1.0))
                    .truncate()
                    .child(second),
            )
        })
}

/// A hairline at the foot of a row, as long as the row's share of the largest one.
fn size_bar(share: f32, color: Color, left: f32, colors: &Palette) -> Div {
    div()
        .absolute()
        .left(px(left))
        .right(px(12.0))
        .bottom(px(1.0))
        .h(px(2.0))
        .rounded(px(1.0))
        .bg(colors.ink.alpha(0.07))
        .child(
            div()
                .h_full()
                .rounded(px(1.0))
                .w(gpui::relative(share.clamp(0.0, 1.0)))
                .bg(color.alpha(1.0)),
        )
}

/// Three folded layers: the app's mark.
fn mark(colors: &Palette) -> impl IntoElement + use<> {
    let bands = [colors.layers[1], colors.layers[2], colors.layers[3]];
    let ink = colors.ink;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            for (ix, color) in bands.into_iter().enumerate() {
                let mut path = gpui::PathBuilder::stroke(px(5.0));
                let y = 6.0 + ix as f32 * 6.5;
                let at = |x: f32, y: f32| bounds.origin + gpui::point(px(x), px(y));
                path.move_to(at(1.0, y + 1.0));
                path.cubic_bezier_to(at(23.0, y), at(8.0, y - 6.0), at(15.0, y + 6.0));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color.mix(ink, 0.06).alpha(1.0));
                }
            }
        },
    )
    .size(px(24.0))
    .flex_none()
}

fn sample_has_gpu(sample: Option<&Sample>) -> bool {
    sample.is_some_and(|sample| sample.gpu.as_ref().is_some_and(|gpu| gpu.busy.is_some()))
}

fn percent(share: f32) -> String {
    format!("{:.0}%", share * 100.0)
}

fn minutes_today() -> f32 {
    let now = when::local(scan::now());
    (now.hour * 60 + now.minute) as f32
}

fn day(seconds: i64) -> String {
    when::day(seconds)
}

fn moment(seconds: i64) -> String {
    when::moment(seconds)
}

/// Bytes per second as rain: 10 KB/s is a drizzle, 100 MB/s a storm.
fn strength(speed: f64) -> f32 {
    ((speed / 1e4).max(1.0).log10() / 4.0).clamp(0.0, 1.0) as f32
}

/// A scan leaves a lot of small holes in the heap. Hand them back to the system.
fn give_back_memory() {
    // The others do this by themselves.
    // SAFETY: malloc_trim has no preconditions.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::malloc_trim(0);
    }
}

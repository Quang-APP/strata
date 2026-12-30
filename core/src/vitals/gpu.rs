//! Per-process GPU counters. No GPU queries run until the Vitals GPU list is open.
use std::{collections::HashMap, sync::atomic::{AtomicU64, Ordering}, time::{Duration, Instant}};
use super::Process;
use crate::end::Member;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
use linux::Backend;
#[cfg(windows)]
use windows::Backend;
#[cfg(not(any(target_os="linux",windows)))]
struct Backend;
#[cfg(not(any(target_os="linux",windows)))]
impl Backend {
    fn new() -> Self { Self }
    fn read(&mut self, _: &[Process], _: &Poll<'_>) -> GpuProcesses {
        GpuProcesses::unavailable("No supported per-process GPU counters on this system")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuStatus { Reading, Ready, Partial, Unavailable, Fixture }

#[derive(Clone, Debug)]
pub struct GpuProcess {
    pub process: Process,
    /// The busiest reported engine across adapters, as a share of its capacity.
    pub busy: Option<f32>,
    /// Driver-reported per-client GPU allocations, not system RSS or total device VRAM.
    pub memory: Option<u64>,
    pub busy_incomplete: bool,
    pub memory_incomplete: bool,
}

#[derive(Clone, Debug)]
pub struct GpuProcesses {
    pub rows: Vec<GpuProcess>,
    pub status: GpuStatus,
    pub source: &'static str,
    pub note: &'static str,
}
impl Default for GpuProcesses {
    fn default() -> Self {
        Self { rows: Vec::new(), status: GpuStatus::Reading, source: "", note: "Taking the first GPU reading" }
    }
}
impl GpuProcesses {
    fn unavailable(note: &'static str) -> Self {
        Self { rows: Vec::new(), status: GpuStatus::Unavailable, source: "", note }
    }
}

/// The caller owns this only during a visible GPU session. An epoch prevents a
/// result from a previous tab visit being applied after closing and reopening.
pub struct GpuReader {
    backend: Option<Backend>,
    next: Instant,
    generation: u64,
}
impl GpuReader {
    pub fn new(generation: u64) -> Self {
        Self { backend: None, next: Instant::now(), generation }
    }
    pub fn generation(&self) -> u64 { self.generation }
    pub fn read_if_due(&mut self, groups: &[Process], requested: &AtomicU64) -> Option<GpuProcesses> {
        if self.generation == 0 || requested.load(Ordering::Acquire) != self.generation || Instant::now() < self.next {
            return None;
        }
        #[cfg(feature="demo")]
        if std::env::var_os("STRATA_DEMO").is_some() {
            self.next = Instant::now() + Duration::from_secs(2);
            return Some(fixture(groups));
        }
        let poll = Poll { requested, generation: self.generation, deadline: Instant::now() + Duration::from_millis(250) };
        let report = self.backend.get_or_insert_with(Backend::new).read(groups, &poll);
        self.next = Instant::now() + Duration::from_secs(2);
        poll.live().then_some(report)
    }
}

struct Poll<'a> { requested: &'a AtomicU64, generation: u64, deadline: Instant }
impl Poll<'_> {
    fn live(&self) -> bool { self.requested.load(Ordering::Acquire) == self.generation }
    fn within_budget(&self) -> bool { self.live() && Instant::now() < self.deadline }
}

type MemberMap = HashMap<u32, (usize, Member)>;
fn members(groups: &[Process]) -> MemberMap {
    groups.iter().enumerate().flat_map(|(ix,p)| p.members.iter().filter(|m|m.started!=0).map(move |&m|(m.pid,(ix,m)))).collect()
}

/// Distinct driver contexts feed this accumulator. Same engine on same adapter
/// is added across clients; different engines/adapters are not added together.
#[derive(Default)]
struct Usage {
    engines: HashMap<(String,String), f32>,
    visible: bool,
    memory: Option<u64>,
    busy_incomplete: bool,
    memory_incomplete: bool,
}
impl Usage {
    fn add(&mut self, adapter: &str, engines: Option<&HashMap<String,f32>>, memory: Option<u64>, partial_busy: bool, partial_memory: bool) {
        self.visible = true;
        self.busy_incomplete |= partial_busy || engines.is_none_or(HashMap::is_empty);
        self.memory_incomplete |= partial_memory || memory.is_none();
        if let Some(engines) = engines {
            for (engine, &busy) in engines {
                if !busy.is_finite() || busy < 0.0 { self.busy_incomplete=true; continue; }
                let total = self.engines.entry((adapter.to_owned(),engine.clone())).or_default();
                *total = (*total + busy).min(1.0);
            }
        }
        if let Some(bytes) = memory {
            self.memory = Some(self.memory.unwrap_or(0).saturating_add(bytes));
        }
    }
}

struct Report<'a> {
    groups: &'a [Process],
    usage: HashMap<usize, Usage>,
    partial: bool,
    readable: bool,
}
impl<'a> Report<'a> {
    fn new(groups:&'a [Process]) -> Self {
        Self { groups, usage: HashMap::new(), partial:false, readable:false }
    }
    fn add(&mut self, group: usize, adapter: &str, engines: Option<&HashMap<String,f32>>, memory: Option<u64>, partial_busy: bool, partial_memory: bool) {
        if group<self.groups.len() {
            self.usage.entry(group).or_default().add(adapter,engines,memory,partial_busy,partial_memory);
        }
    }
    fn finish(self, source:&'static str, unavailable:&'static str) -> GpuProcesses {
        let mut partial=self.partial;
        let mut rows: Vec<_> = self.usage.into_iter().filter_map(|(ix,u)| {
            if !u.visible { return None; }
            let busy = u.engines.values().copied().reduce(f32::max);
            partial |= u.busy_incomplete || u.memory_incomplete;
            Some(GpuProcess { process: self.groups[ix].clone(), busy, memory:u.memory,
                busy_incomplete:u.busy_incomplete,memory_incomplete:u.memory_incomplete })
        }).collect();
        rows.sort_by(|a,b| b.busy.unwrap_or(-1.0).total_cmp(&a.busy.unwrap_or(-1.0))
            .then_with(||b.memory.cmp(&a.memory)).then_with(||a.process.name.cmp(&b.process.name))
            .then_with(||a.process.members.first().map(|m|m.pid).cmp(&b.process.members.first().map(|m|m.pid))));
        if !self.readable && rows.is_empty() { return GpuProcesses::unavailable(unavailable); }
        let (status,note) = if partial {
            (GpuStatus::Partial, "Partial counters · — not reported")
        } else {
            (GpuStatus::Ready, "Busiest engine · reported GPU memory")
        };
        GpuProcesses{rows,status,source,note}
    }
}

/// Windows PDH names contain stable PID, adapter LUID, physical adapter and engine
/// ID; the suffix is only a label. Never group on a display process name.
#[cfg(any(windows,test))]
fn pdh_instance(name:&str) -> Option<(u32,String,Option<String>)> {
    let lower=name.to_ascii_lowercase();
    let mut p=lower.split('_');
    if p.next()? != "pid" { return None; }
    let pid=p.next()?.parse::<u32>().ok()?;
    if pid==0 || p.next()? != "luid" {return None;}
    let hi=p.next()?.strip_prefix("0x")?;
    let lo=p.next()?.strip_prefix("0x")?;
    if hi.is_empty()||lo.is_empty()||hi.len()>8||lo.len()>8{return None;}
    let h=u32::from_str_radix(hi,16).ok()?;
    let l=u32::from_str_radix(lo,16).ok()?;
    if p.next()? != "phys" {return None;}
    let phys=p.next()?.split('#').next()?.parse::<u32>().ok()?;
    let adapter=format!("{h:08x}:{l:08x}:{phys}");
    let engine=match p.next() {
        Some("eng")=>Some(p.next()?.split('#').next()?.parse::<u32>().ok()?.to_string()),
        None=>None,
        _=>return None,
    };
    Some((pid,adapter,engine))
}

#[cfg(feature="demo")]
fn fixture(groups:&[Process])->GpuProcesses {
    let mut rows=Vec::new();
    for (name,busy,memory) in [("godot",Some(0.62),Some(1_395_864_000)),("chrome",Some(0.188),Some(567_000_000)),
        ("gnome-shell",Some(0.091),Some(209_715_200)),("code",Some(0.026),Some(134_217_728)),
        ("Xorg",Some(0.0),Some(81_788_928)),("strata",None,Some(54_525_952))] {
        if let Some(process)=groups.iter().find(|p|p.name==name) {
            rows.push(GpuProcess{process:process.clone(),busy,memory,busy_incomplete:busy.is_none(),memory_incomplete:false});
        }
    }
    GpuProcesses{rows,status:GpuStatus::Fixture,source:"SIMULATED · demo only",note:"Busiest engine · reported GPU memory"}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sum_shared_engine_but_not_parallel_engines_or_adapters() {
        let mut u=Usage::default();
        let g=HashMap::from([("gfx".into(),0.40),("copy".into(),0.5)]);
        u.add("one",Some(&g),Some(100),false,false);
        let g=HashMap::from([("gfx".into(),0.3)]);
        u.add("one",Some(&g),Some(200),false,false);
        u.add("two",Some(&g),None,false,true);
        assert!((u.engines.values().copied().reduce(f32::max).unwrap()-0.7).abs()<0.00001);
        assert_eq!(u.memory,Some(300)); assert!(u.memory_incomplete);
    }
    #[test]
    fn unavailable_is_not_zero() {
        let mut u=Usage::default();
        u.add("one",None,None,false,false);
        assert!(u.visible && u.engines.is_empty() && u.memory.is_none() && u.busy_incomplete && u.memory_incomplete);
        u.add("one",Some(&HashMap::from([("gfx".into(),0.0)])),Some(0),false,false);
        assert_eq!(u.engines.values().copied().reduce(f32::max),Some(0.0)); assert_eq!(u.memory,Some(0));
    }
    #[test]
    fn closed_or_stale_tab_never_initializes_the_driver() {
        let active=AtomicU64::new(0);let mut reader=GpuReader::new(1);
        assert!(reader.read_if_due(&[],&active).is_none()&&reader.backend.is_none());
        active.store(2,Ordering::Release);
        assert!(reader.read_if_due(&[],&active).is_none()&&reader.backend.is_none());
        let poll=Poll{requested:&active,generation:2,deadline:Instant::now()+Duration::from_secs(1)};
        assert!(poll.within_budget());
        active.store(0,Ordering::Release);assert!(!poll.live()&&!poll.within_budget());
    }
    #[test]
    fn parses_pdh_with_duplicate_suffix_and_distinct_adapters() {
        assert_eq!(pdh_instance("pid_4242_luid_0x00000000_0x0000C2F1_phys_0_eng_3_engtype_VideoDecode"),
            Some((4242,"00000000:0000c2f1:0".into(),Some("3".into()))));
        assert_eq!(pdh_instance("pid_42_luid_0x0_0x11_phys_1#2"),Some((42,"00000000:00000011:1".into(),None)));
        assert!(pdh_instance("something_pid_42").is_none());
        assert!(pdh_instance("pid_0_luid_0x0_0x111_phys_0").is_none());
    }
}

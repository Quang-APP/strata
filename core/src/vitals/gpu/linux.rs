//! NVML graphics+compute and the kernel DRM fdinfo UAPI. No subprocesses or elevation.
use super::{GpuProcesses, MemberMap, Poll, Report, members};
use crate::{end::Member, vitals::{Process, platform}};
use std::{
    collections::HashMap,
    ffi::{c_int,c_uint,c_void},
    fs, io::{self, Read},
    path::Path,
    time::{Duration,Instant},
};

pub(super) struct Backend {
    nvml: Option<Nvidia>,
    drm: Option<Drm>,
    retry: Instant,
}
impl Backend {
    pub(super) fn new() -> Self {
        Self { nvml:Nvidia::open(), drm:has_drm().then(Drm::default), retry:Instant::now()+Duration::from_secs(10) }
    }
    pub(super) fn read(&mut self, groups: &[Process], poll:&Poll<'_>) -> GpuProcesses {
        if poll.live() && Instant::now()>=self.retry {
            self.retry=Instant::now()+Duration::from_secs(10);
            if self.nvml.is_none() {self.nvml=Nvidia::open();}
            if self.drm.is_none() && has_drm(){self.drm=Some(Drm::default());}
        }
        let map=members(groups);
        let mut report=Report::new(groups);
        if let Some(nvml)=&mut self.nvml {
            if !nvml.read(&map,&mut report,poll) && poll.live() {
                // Lost/removed device: retry on the next bounded discovery, never keep old values.
                self.nvml=None;
            }
        }
        if let Some(drm)=&mut self.drm && poll.live() {drm.read(&map,&mut report,poll);}
        let source=match (self.nvml.is_some(),self.drm.is_some()) {
            (true,true)=>"NVIDIA NVML + Linux DRM", (true,false)=>"NVIDIA NVML",
            (false,true)=>"Linux DRM", _=>"",
        };
        report.finish(source,"No readable GPU process counters")
    }
}
fn has_drm()->bool {
    fs::read_dir("/sys/class/drm").into_iter().flatten().flatten().any(|entry| {
        let name=entry.file_name();
        name.to_str().and_then(|s|s.strip_prefix("card")).is_some_and(|n|!n.is_empty()&&n.bytes().all(|b|b.is_ascii_digit()))
            && fs::read_to_string(entry.path().join("device/vendor")).is_ok_and(|v|matches!(v.trim(),"0x1002"|"0x8086"))
    })
}
fn valid(group:&Process, member:Member)->bool {
    match &group.identity {
        Some(identity)=>platform::identity(member.pid,member.started).as_ref()==Some(identity),
        None=>platform::started(member.pid)==Some(member.started),
    }
}

// NVML ABI: explicit _v3 process list and legacy process utilization symbol.
// https://docs.nvidia.com/deploy/nvml-api/latest/api/group__nvmlDeviceQueries.html
type Device=*mut c_void;
type ListFn=unsafe extern "C" fn(Device,*mut c_uint,*mut NvProcess)->c_int;
type UtilFn=unsafe extern "C" fn(Device,*mut NvUtil,*mut c_uint,u64)->c_int;
const OK:c_int=0;
const NOT_FOUND:c_int=6;
const MORE:c_int=7;
const MAX_NV_RECORDS:usize=8192;

#[repr(C)]
#[derive(Clone,Copy,Default)]
struct NvProcess {pid:c_uint, memory:u64, gpu_instance:c_uint, compute_instance:c_uint}
#[repr(C)]
#[derive(Clone,Copy,Default)]
struct NvUtil {pid:c_uint, timestamp:u64, sm:c_uint, memory:c_uint, encoder:c_uint, decoder:c_uint}
const _:()=assert!(std::mem::size_of::<NvProcess>()==24);
const _:()=assert!(std::mem::size_of::<NvUtil>()==32);
struct Library { handle:*mut c_void, shutdown:Option<unsafe extern "C" fn()->c_int>, initialized:bool }
impl Drop for Library {
    fn drop(&mut self){unsafe{if self.initialized {if let Some(f)=self.shutdown{f();}} libc::dlclose(self.handle);}}
}
struct NvDevice {id:Device, index:u32, cursor:u64, primed:bool, before:HashMap<u32,Member>}
struct Nvidia {
    _library:Library,
    devices:Vec<NvDevice>,
    graphics:Option<ListFn>,
    compute:Option<ListFn>,
    util:Option<UtilFn>,
    incomplete_devices:bool,
}
// SAFETY: NVML is thread safe; the opaque library/device handles stay alive and
// a single owning background task performs every call.
unsafe impl Send for Nvidia {}
impl Nvidia {
    fn open()->Option<Self>{
        let handle=platform::open_nvml()?;
        let mut library=Library{handle,shutdown:None,initialized:false};
        unsafe{
            macro_rules! optional {($name:literal)=>{platform::find_symbol(handle,$name).map(|p|std::mem::transmute(p))};}
            let init:unsafe extern "C" fn()->c_int=optional!(c"nvmlInit_v2")?;
            let shutdown:unsafe extern "C" fn()->c_int=optional!(c"nvmlShutdown")?;
            if init()!=OK{return None;}
            library.shutdown=Some(shutdown);library.initialized=true;
            let count:unsafe extern "C" fn(*mut c_uint)->c_int=optional!(c"nvmlDeviceGetCount_v2")?;
            let get:unsafe extern "C" fn(c_uint,*mut Device)->c_int=optional!(c"nvmlDeviceGetHandleByIndex_v2")?;
            let graphics:Option<ListFn>=optional!(c"nvmlDeviceGetGraphicsRunningProcesses_v3");
            let compute:Option<ListFn>=optional!(c"nvmlDeviceGetComputeRunningProcesses_v3");
            let util:Option<UtilFn>=optional!(c"nvmlDeviceGetProcessUtilization");
            if graphics.is_none()&&compute.is_none(){return None;}
            let mut n=0;if count(&mut n)!=OK{return None;}
            let mut devices=Vec::new();let mut incomplete=n>16;
            for index in 0..n.min(16){
                let mut id=std::ptr::null_mut();
                if get(index,&mut id)==OK && !id.is_null(){devices.push(NvDevice{id,index,cursor:0,primed:false,before:HashMap::new()});}
                else{incomplete=true;}
            }
            if devices.is_empty(){return None;}
            Some(Self{_library:library,devices,graphics,compute,util,incomplete_devices:incomplete})
        }
    }
    /// False when no device list could be read (driver removal/error).
    fn read(&mut self,map:&MemberMap,report:&mut Report<'_>,poll:&Poll<'_>)->bool{
        let mut any=false;
        report.partial |= self.incomplete_devices;
        for device in &mut self.devices {
            if !poll.within_budget(){report.partial=true;return true;}
            let mut contexts:HashMap<u32,Option<u64>>=HashMap::new();
            let mut complete=true;
            for function in [self.graphics,self.compute] {
                if !poll.within_budget(){report.partial=true;return true;}
                let result=function.and_then(|f| array::<NvProcess>(|buf,n|unsafe{f(device.id,n,buf)},false));
                match result {
                    Some(records)=>{
                        any=true;report.readable=true;
                        for r in records{
                            if r.pid==0{continue;}
                            if r.gpu_instance!=u32::MAX && r.compute_instance!=u32::MAX {report.partial=true;}
                            // Both APIs report device memory used by the app, not disjoint allocations.
                            let memory=(r.memory!=u64::MAX).then_some(r.memory);
                            let entry=contexts.entry(r.pid).or_default();
                            if let Some(bytes)=memory {*entry=Some(entry.unwrap_or(0).max(bytes));}
                        }
                    },
                    None=>complete=false,
                }
            }
            report.partial|=!complete;
            let old_cursor=device.cursor;
            let samples=if poll.within_budget(){self.util.and_then(|f|array::<NvUtil>(|buf,n|unsafe{f(device.id,buf,n,old_cursor)},true))}else{None};
            let was_primed=device.primed;
            let mut latest:HashMap<u32,NvUtil>=HashMap::new();
            if let Some(samples)=samples {
                device.primed=true;
                for sample in samples{
                    device.cursor=device.cursor.max(sample.timestamp);
                    if was_primed && sample.timestamp>old_cursor && contexts.contains_key(&sample.pid) {
                        let e=latest.entry(sample.pid).or_insert(sample);
                        if sample.timestamp>e.timestamp {*e=sample;}
                    }
                }
            }else{report.partial=true;device.primed=false;device.cursor=0;}
            let mut after=HashMap::new();
            for (pid,memory) in contexts {
                if !poll.live(){return any;}
                let Some(&(ix,member))=map.get(&pid) else{report.partial=true;continue;};
                if !valid(&report.groups[ix],member){report.partial=true;continue;}
                let before=device.before.get(&pid)==Some(&member);
                let engines=before.then(||latest.get(&pid)).flatten().and_then(|sample|{
                    let mut e=HashMap::new();
                    for (key,value) in [("SM",sample.sm),("Encode",sample.encoder),("Decode",sample.decoder)]{
                        // UINT_MAX/unreported counters and out-of-range values aren't zero.
                        if value<=100{e.insert(key.into(),value as f32/100.0);}
                    }
                    (!e.is_empty()).then_some(e)
                });
                let incomplete=engines.as_ref().is_none_or(|e|e.len()<3)||!complete;
                report.add(ix,&format!("nvml:{}",device.index),engines.as_ref(),memory,incomplete,!complete);
                after.insert(pid,member);
            }
            device.before=after;
        }
        any
    }
}
/// Bounded allocation and retry for a changing driver list. The driver writes
/// at most the supplied count; treat bad counts/errors as unavailable.
fn array<T:Default+Clone>(mut call:impl FnMut(*mut T,*mut c_uint)->c_int,not_found_empty:bool)->Option<Vec<T>>{
    let mut capacity=64usize;
    for _ in 0..3{
        let mut out=vec![T::default();capacity];
        let mut n=capacity as u32;
        let status=call(out.as_mut_ptr(),&mut n);
        if status==OK {
            if n as usize>capacity{return None;}
            out.truncate(n as usize);return Some(out);
        }
        if not_found_empty&&status==NOT_FOUND{return Some(Vec::new());}
        if status!=MORE||n as usize>MAX_NV_RECORDS{return None;}
        capacity=(n as usize).max(capacity.saturating_mul(2)).min(MAX_NV_RECORDS);
    }
    None
}

#[derive(Clone,Debug,PartialEq,Eq,Hash)]
struct Client {driver:String,pdev:String,id:u64}
fn resolve_adapter(client:&mut Client,resolved:Option<&str>)->bool{
    match (client.pdev.is_empty(),resolved.filter(|s|!s.is_empty())){
        (true,Some(p))=>{client.pdev=p.into();true},
        (false,Some(p))=>client.pdev==p,
        (false,None)=>true,
        (true,None)=>false,
    }
}
#[derive(Clone,Copy,Debug,PartialEq)]
enum EngineCounter {Time{busy:u64,capacity:u64}, Cycles{busy:u64,total:u64,capacity:u64}}
#[derive(Default,Clone,Debug)]
struct FdInfo {
    engines:HashMap<String,EngineCounter>,
    memory:Option<u64>,
    incomplete:bool,
    memory_incomplete:bool,
}
fn numeric(value:&str,unit:Option<&str>)->Option<u64>{
    let mut p=value.split_whitespace();
    let n=p.next()?.parse::<u64>().ok()?;
    match (unit,p.next(),p.next()){
        (Some(expected),Some(found),None) if expected==found=>Some(n),
        (None,None,None)=>Some(n), _=>None,
    }
}
fn bytes(value:&str)->Option<u64>{
    let mut it=value.split_whitespace();
    let n=it.next()?.parse::<u64>().ok()?;
    let factor=match it.next(){None|Some("B")=>1,Some("KiB")=>1024,Some("MiB")=>1024*1024,Some("GiB")=>1024*1024*1024,_=>return None};
    if it.next().is_some(){return None;}n.checked_mul(factor)
}
/// Parse only standardized GPU accounting for supported AMD/Intel drivers.
fn fdinfo(text:&str)->Option<(Client,FdInfo)>{
    let map:HashMap<&str,&str>=text.lines().filter_map(|line|line.split_once(':').map(|(k,v)|(k,v.trim()))).collect();
    let driver=*map.get("drm-driver")?;
    if !matches!(driver,"amdgpu"|"i915"|"xe"){return None;}
    let id=numeric(map.get("drm-client-id")?,None)?;
    let pdev=map.get("drm-pdev").copied().unwrap_or("").to_ascii_lowercase();
    let mut result=FdInfo::default();
    let capacity=|engine:&str|map.get(format!("drm-engine-capacity-{engine}").as_str()).map(|v|numeric(v,None).filter(|&n|n>0)).unwrap_or(Some(1));
    for (&key,&value) in &map{
        if let Some(engine)=key.strip_prefix("drm-engine-") {
            if engine.starts_with("capacity-")||engine.is_empty(){continue;}
            match (numeric(value,Some("ns")),capacity(engine)){
                (Some(busy),Some(capacity))=>{result.engines.insert(engine.into(),EngineCounter::Time{busy,capacity});},
                _=>result.incomplete=true,
            }
        }
    }
    for (&key,&value) in &map{
        if let Some(engine)=key.strip_prefix("drm-cycles-") {
            if engine.is_empty()||result.engines.contains_key(engine){continue;}
            match (numeric(value,None),map.get(format!("drm-total-cycles-{engine}").as_str()).and_then(|v|numeric(v,None)),capacity(engine)){
                (Some(busy),Some(total),Some(capacity))=>{result.engines.insert(engine.into(),EngineCounter::Cycles{busy,total,capacity});},
                _=>result.incomplete=true,
            }
        }
    }
    // Totals are driver-reported backing allocations, not physical resident VRAM.
    // Prefer standardized totals to old aliases; never add both for a region.
    let mut regions:HashMap<&str,(u8,u64)>=HashMap::new();
    for (&key,&value) in &map {
        let (region,priority)=if let Some(r)=key.strip_prefix("drm-total-"){(r,2)}
            else if let Some(r)=key.strip_prefix("drm-memory-"){(r,1)}else{continue;};
        let accepted=if driver=="amdgpu"{region=="vram"||region=="gtt"}
            else{region=="memory"||region=="system"||region.starts_with("local")||region.starts_with("vram")};
        if !accepted{continue;}
        if let Some(n)=bytes(value){
            if regions.get(region).is_none_or(|(p,_)|*p<priority){regions.insert(region,(priority,n));}
        }else{result.memory_incomplete=true;}
    }
    // Integrated-GPU drivers sometimes rename normal system memory to "memory".
    // If both aliases occur, use one rather than count the same region twice.
    if regions.contains_key("memory")&&regions.contains_key("system"){regions.remove("system");result.memory_incomplete=true;}
    // Legacy drm-memory-* is a resident counter, not necessarily the whole
    // allocation. Present it as a reported partial figure, not a total.
    result.memory_incomplete |= regions.values().any(|(priority,_)|*priority==1);
    result.memory=regions.values().map(|(_,v)|*v).reduce(u64::saturating_add);
    Some((Client{driver:driver.into(),pdev,id},result))
}

#[derive(Clone)]
struct Observed {
    owner:usize,
    shared:bool,
    holders:Vec<Member>,
    info:FdInfo,
}
fn insert_client(found:&mut HashMap<Client,Observed>,client:Client,owner:usize,member:Member,info:FdInfo) {
    match found.entry(client){
        std::collections::hash_map::Entry::Vacant(e)=>{e.insert(Observed{owner,shared:false,holders:vec![member],info});},
        std::collections::hash_map::Entry::Occupied(mut e)=>{
            let o=e.get_mut();
            if o.owner!=owner{o.shared=true;}
            if !o.holders.contains(&member){o.holders.push(member);}
            // A shared handle is one client, not one allocation for every FD.
            o.info=info;
        }
    }
}
#[derive(Clone)]
struct Previous {process:Process,holders:Vec<Member>,engines:HashMap<String,(EngineCounter,Instant)>,seen:Instant}
#[derive(Default)]
struct Drm {before:HashMap<Client,Previous>,cursor:usize,ever_read:bool}
impl Drm {
    fn read(&mut self,map:&MemberMap,report:&mut Report<'_>,poll:&Poll<'_>){
        let mut pids:Vec<_>=map.keys().copied().collect();pids.sort_unstable();
        if pids.is_empty(){return;}
        let mut found:HashMap<Client,Observed>=HashMap::new();
        let mut visited=0usize;let mut fds=0usize;
        let start=self.cursor%pids.len();
        for offset in 0..pids.len(){
            if !poll.within_budget()||fds>=50_000{report.partial=true;break;}
            let pid=pids[(start+offset)%pids.len()];visited+=1;
            let (ix,member)=map[&pid];
            if platform::started(pid)!=Some(member.started){continue;}
            let base=format!("/proc/{pid}");
            let entries=match fs::read_dir(format!("{base}/fd")){
                Ok(e)=>e,
                Err(e)=>{if e.kind()!=io::ErrorKind::NotFound{report.partial=true;}continue;}
            };
            let mut local:Vec<(Client,FdInfo)>=Vec::new();
            for entry in entries{
                if !poll.within_budget()||fds>=50_000{report.partial=true;break;}
                let Ok(entry)=entry else{report.partial=true;continue;};
                fds+=1;
                let target=match fs::read_link(entry.path()){
                    Ok(t)=>t,
                    Err(e)=>{if e.kind()!=io::ErrorKind::NotFound{report.partial=true;}continue;}
                };
                if !target.starts_with(Path::new("/dev/dri")){continue;}
                let path=Path::new(&base).join("fdinfo").join(entry.file_name());
                let mut text=String::new();
                let read=fs::File::open(path).and_then(|f|f.take(65_537).read_to_string(&mut text));
                if read.is_err()||text.len()>65_536{report.partial=true;continue;}
                if let Some((mut client,info))=fdinfo(&text){
                    // A pdev-less client ID is globally unique on conforming drivers,
                    // but its engine still belongs to a specific physical adapter.
                    // Resolve card/render aliases to the same canonical sysfs device.
                    let resolved=target.file_name().and_then(|node|
                        fs::canonicalize(Path::new("/sys/class/drm").join(node).join("device")).ok())
                        .and_then(|path|path.file_name().map(|n|n.to_string_lossy().to_ascii_lowercase()));
                    if resolve_adapter(&mut client,resolved.as_deref()){local.push((client,info));}
                    else{report.partial=true;}
                }else{report.partial=true;}
            }
            if local.is_empty(){continue;}
            if !valid(&report.groups[ix],member){report.partial=true;continue;}
            for (client,info) in local{
                insert_client(&mut found,client,ix,member,info);
            }
        }
        self.cursor=(start+visited.max(1))%pids.len();
        if !poll.live(){return;}
        let now=Instant::now();
        // A readable fd directory is not proof that the driver exposes GPU
        // counters. Remember actual parsed telemetry only; no fabricated idle.
        let support=found.values().any(|o| !o.info.engines.is_empty()||o.info.memory.is_some());
        self.ever_read |= support;
        report.readable |= self.ever_read;
        report.partial |= !self.ever_read;
        // Keep short-lived baselines for a rotating bounded scan. Never reuse a
        // client baseline from a different PID/start or verified group.
        self.before.retain(|_,p|now.saturating_duration_since(p.seen)<=Duration::from_secs(8));
        for (client,observed) in found {
            if observed.shared {report.partial=true;self.before.remove(&client);continue;}
            let group=report.groups[observed.owner].clone();
            let before=self.before.remove(&client);
            let prior=before.filter(|p|same_client(p,&group,&observed.holders));
            let mut engines=HashMap::new();
            let mut history=HashMap::new();
            let mut incomplete=observed.info.incomplete;
            for (key,current) in observed.info.engines{
                let earlier=prior.as_ref().and_then(|p|p.engines.get(&key)).copied();
                let (value,keep)=delta(current,now,earlier);
                if let Some(v)=value{engines.insert(key.clone(),v);}else{incomplete=true;}
                history.insert(key,keep);
            }
            report.add(observed.owner,&format!("drm:{}:{}",client.driver,client.pdev),
                (!engines.is_empty()).then_some(&engines),observed.info.memory,incomplete,observed.info.memory_incomplete);
            self.before.insert(client,Previous{process:group,holders:observed.holders,engines:history,seen:now});
        }
    }
}
fn same_client(before:&Previous,group:&Process,holders:&[Member])->bool{
    before.process.same_group(group)&&before.holders.iter().any(|m|holders.contains(m))
}
/// Kernel counters can temporarily regress. Keep the high-water reading and its
/// timestamp until a monotonic sample arrives; absence/reset is not a measured zero.
fn delta(current:EngineCounter,now:Instant,earlier:Option<(EngineCounter,Instant)>)->(Option<f32>,(EngineCounter,Instant)){
    let Some((old,at))=earlier else{return(None,(current,now));};
    let elapsed=now.saturating_duration_since(at).as_secs_f64();
    if elapsed<=0.0||elapsed>8.0{return(None,(current,now));}
    let value=match (current,old){
        (EngineCounter::Time{busy,capacity},EngineCounter::Time{busy:a,capacity:c}) if capacity==c=>{
            if busy<a{return(None,(old,at));}
            (busy-a) as f64/(elapsed*1e9*capacity as f64)
        },
        (EngineCounter::Cycles{busy,total,capacity},EngineCounter::Cycles{busy:a,total:t,capacity:c}) if capacity==c=>{
            if busy<a||total<t{return(None,(old,at));}
            if total==t{return(None,(old,at));}
            (busy-a) as f64/((total-t) as f64*capacity as f64)
        },
        _=>return(None,(current,now)),
    };
    (value.is_finite().then_some(value.clamp(0.0,1.0) as f32),(current,now))
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn parses_drm_real_units_capacity_and_dedup_aliases(){
        let (client,info)=fdinfo("drm-driver: amdgpu\ndrm-pdev: 0000:02:00.0\ndrm-client-id: 8\ndrm-engine-gfx: 500000000 ns\ndrm-engine-capacity-gfx: 2\ndrm-memory-vram: 2 MiB\ndrm-total-vram: 3 MiB\ndrm-total-gtt: 512 KiB\ndrm-shared-vram: 1 MiB\n").unwrap();
        assert_eq!(client.id,8);assert_eq!(info.memory,Some(3*1024*1024+512*1024));assert_eq!(info.engines["gfx"],EngineCounter::Time{busy:500_000_000,capacity:2});
        assert!(fdinfo("drm-driver: amdgpu\ndrm-engine-gfx: 1 ns").is_none());
        assert!(fdinfo("drm-driver: nvidia-drm\ndrm-client-id: 1").is_none());
    }
    #[test]
    fn xe_cycles_and_counter_regression(){
        let (_,i)=fdinfo("drm-driver: xe\ndrm-client-id: 2\ndrm-cycles-render: 25\ndrm-total-cycles-render: 100\ndrm-total-system: 0 KiB").unwrap();
        let a=Instant::now();let prior=(EngineCounter::Cycles{busy:5,total:50,capacity:1},a);
        let (v,_)=delta(i.engines["render"],a+Duration::from_secs(1),Some(prior));assert_eq!(v,Some(0.4));
        let (v,keep)=delta(EngineCounter::Cycles{busy:1,total:20,capacity:1},a+Duration::from_secs(1),Some(prior));assert_eq!(v,None);assert_eq!(keep,prior);
        assert_eq!(i.memory,Some(0));
    }
    #[test]
    fn same_client_id_on_different_devices_is_not_merged(){
        let (mut a,_)=fdinfo("drm-driver: i915\ndrm-client-id: 7").unwrap();
        let mut b=a.clone();
        assert!(resolve_adapter(&mut a,Some("0000:00:02.0")));
        assert!(resolve_adapter(&mut b,Some("0000:04:00.0")));
        assert_ne!(a,b);
        let (mut alias,_)=fdinfo("drm-driver: i915\ndrm-client-id: 7\ndrm-pdev: 0000:00:02.0").unwrap();
        assert!(resolve_adapter(&mut alias,Some("0000:00:02.0")));assert_eq!(a,alias);
        assert!(!resolve_adapter(&mut alias,Some("0000:04:00.0")));
        let (mut ambiguous,_)=fdinfo("drm-driver: i915\ndrm-client-id: 7").unwrap();assert!(!resolve_adapter(&mut ambiguous,None));
    }
    #[test]
    fn duplicate_fds_and_shared_clients_are_never_double_counted(){
        let (client,info)=fdinfo("drm-driver: i915\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 7\ndrm-total-memory: 4 MiB").unwrap();
        let mut found=HashMap::new();
        let a=Member{pid:100,started:10};let b=Member{pid:200,started:20};
        insert_client(&mut found,client.clone(),0,a,info.clone());
        insert_client(&mut found,client.clone(),0,a,info.clone());
        insert_client(&mut found,client.clone(),0,b,info.clone());
        assert_eq!(found.len(),1);assert_eq!(found[&client].holders.len(),2);
        assert_eq!(found[&client].info.memory,Some(4*1024*1024));assert!(!found[&client].shared);
        insert_client(&mut found,client.clone(),1,b,info);
        assert!(found[&client].shared);
    }
    #[test]
    fn reused_pid_or_changed_group_resets_baseline(){
        let a=Member{pid:15,started:100};
        let p=Process{identity:None,name:"app".into(),count:1,members:vec![a],cpu:0.0,memory:0};
        let before=Previous{process:p.clone(),holders:vec![a],engines:HashMap::new(),seen:Instant::now()};
        assert!(same_client(&before,&p,&[a]));
        let mut reused=p.clone();reused.members[0].started=101;assert!(!same_client(&before,&reused,&reused.members));
        let mut changed=p;changed.name="other".into();assert!(!same_client(&before,&changed,&[a]));
    }
    #[test]
    fn nvml_list_retry_and_errors_are_bounded(){
        let mut calls=0;let result=array::<NvProcess>(|ptr,n|{calls+=1;if calls==1{unsafe{*n=100;}MORE}else{unsafe{*ptr=NvProcess{pid:7,memory:9,..Default::default()};*n=1;}OK}},false).unwrap();
        assert_eq!(calls,2);assert_eq!(result[0].pid,7);
        assert!(array::<NvProcess>(|_,n|{unsafe{*n=u32::MAX;}MORE},false).is_none());
        assert!(array::<NvProcess>(|_,_|NOT_FOUND,true).unwrap().is_empty());
        assert!(array::<NvProcess>(|_,_|3,false).is_none());
    }
}

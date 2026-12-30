//! WDDM performance counters, including graphics/compute/video engines and
//! dedicated/shared GPU-process memory. NVIDIA WDDM memory is not read via NVML.
use super::{GpuProcesses, Poll, Report, members, pdh_instance};
use crate::{end::{self,Member},vitals::Process};
use std::{collections::HashMap,time::{Duration,Instant}};
use windows::{
    Win32::System::Performance::{
        PDH_CSTATUS_NEW_DATA,PDH_CSTATUS_VALID_DATA,PDH_FMT_COUNTERVALUE_ITEM_W,
        PDH_FMT_DOUBLE,PDH_FMT_LARGE,PDH_HCOUNTER,PDH_HQUERY,PDH_MORE_DATA,
        PdhAddEnglishCounterW,PdhCloseQuery,PdhCollectQueryData,PdhGetFormattedCounterArrayW,PdhOpenQueryW,
    },
    core::{HSTRING,PCWSTR},
};

pub(super) struct Backend { query:Option<Query>, retry:Instant }
impl Backend {
    pub(super) fn new()->Self{Self{query:Query::open(),retry:Instant::now()+Duration::from_secs(10)}}
    pub(super) fn read(&mut self,groups:&[Process],poll:&Poll<'_>)->GpuProcesses{
        if self.query.is_none()&&poll.live()&&Instant::now()>=self.retry {
            self.query=Query::open();self.retry=Instant::now()+Duration::from_secs(10);
        }
        let Some(query)=&mut self.query else{return GpuProcesses::unavailable("WDDM GPU process counters are unavailable");};
        let mut report=Report::new(groups);
        if !poll.live(){return report.finish("Windows WDDM","Reading paused");}
        if !query.read(groups,&mut report,poll){self.query=None;}
        report.finish("Windows WDDM","WDDM GPU process counters are unavailable")
    }
}
struct Query{
    query:PDH_HQUERY,
    engine:PDH_HCOUNTER,
    dedicated:PDH_HCOUNTER,
    shared:PDH_HCOUNTER,
    primed:bool,
    before:HashMap<u32,Member>,
}
// SAFETY: the query is owned by one background worker at a time and is closed in Drop.
unsafe impl Send for Query{}
impl Drop for Query {fn drop(&mut self){unsafe{PdhCloseQuery(self.query);}}}
#[derive(Default)]
struct Adapter {
    engines:HashMap<String,f32>,
    dedicated:Option<u64>,
    shared:Option<u64>,
}
impl Query {
    fn open()->Option<Self>{
        let mut query=PDH_HQUERY::default();
        if unsafe{PdhOpenQueryW(PCWSTR::null(),0,&mut query)}!=0{return None;}
        let add=|path:&str|{
            let mut c=PDH_HCOUNTER::default();
            if unsafe{PdhAddEnglishCounterW(query,&HSTRING::from(path),0,&mut c)}!=0{PDH_HCOUNTER::default()}else{c}
        };
        let q=Self{query,engine:add(r"\GPU Engine(*)\Utilization Percentage"),
            dedicated:add(r"\GPU Process Memory(*)\Dedicated Usage"),
            shared:add(r"\GPU Process Memory(*)\Shared Usage"),primed:false,before:HashMap::new()};
        if q.engine.is_invalid()&&q.dedicated.is_invalid()&&q.shared.is_invalid(){None}else{Some(q)}
    }
    fn read(&mut self,groups:&[Process],report:&mut Report<'_>,poll:&Poll<'_>)->bool{
        if unsafe{PdhCollectQueryData(self.query)}!=0{return false;}
        let map=members(groups);
        let mut rows:HashMap<(u32,String),Adapter>=HashMap::new();
        let mut readable=false;
        let mut incomplete=[false;3];
        for (counter,mode) in [(self.engine,0),(self.dedicated,1),(self.shared,2)]{
            if !poll.within_budget(){report.partial=true;incomplete.fill(true);break;}
            let Some((values,invalid))=each(counter,mode!=0) else{report.partial=true;incomplete[mode as usize]=true;continue;};
            readable=true;report.partial|=invalid;incomplete[mode as usize]|=invalid;
            for (name,value) in values{
                if !poll.within_budget(){report.partial=true;incomplete.fill(true);break;}
                let Some((pid,adapter,engine))=pdh_instance(&name)else{report.partial=true;incomplete[mode as usize]=true;continue;};
                let row=rows.entry((pid,adapter)).or_default();
                match (mode,value,engine){
                    (0,Value::Percent(value),Some(engine))=>{
                        // New/reused PIDs and first collection don't have a safe rate baseline.
                        if self.primed&&map.get(&pid).is_some_and(|(_,m)|self.before.get(&pid)==Some(m)){
                            let old=row.engines.entry(engine).or_default();*old=old.max(value);
                        }
                    },
                    (1,Value::Bytes(value),None)=>row.dedicated=Some(row.dedicated.unwrap_or(0).max(value)),
                    (2,Value::Bytes(value),None)=>row.shared=Some(row.shared.unwrap_or(0).max(value)),
                    _=>{report.partial=true;incomplete[mode as usize]=true;},
                }
            }
        }
        report.readable|=readable;
        let mut validated:HashMap<u32,bool>=HashMap::new();
        for ((pid,adapter),row) in rows {
            if !poll.within_budget(){report.partial=true;break;}
            let Some(&(ix,member))=map.get(&pid)else{report.partial=true;continue;};
            let alive=*validated.entry(pid).or_insert_with(||end::member_alive(member));
            if !alive{report.partial=true;continue;}
            let memory=match (row.dedicated,row.shared){
                (None,None)=>None,(a,b)=>Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
            };
            report.add(ix,&adapter,(!row.engines.is_empty()).then_some(&row.engines),memory,
                row.engines.is_empty()||incomplete[0],row.dedicated.is_none()||row.shared.is_none()||incomplete[1]||incomplete[2]);
        }
        self.primed=true;
        self.before=map.into_iter().map(|(pid,(_,m))|(pid,m)).collect();
        // Collection succeeded. Rate counters may not have a valid first sample;
        // keep the same query to obtain a second rather than repeatedly reopening.
        true
    }
}
enum Value{Percent(f32),Bytes(u64)}
/// Counter arrays may change size while a process starts or exits. Bound the
/// allocation, retry once, and distinguish empty valid results from failure.
fn each(counter:PDH_HCOUNTER,whole:bool)->Option<(Vec<(String,Value)>,bool)>{
    if counter.is_invalid(){return None;}
    let format=if whole{PDH_FMT_LARGE}else{PDH_FMT_DOUBLE};
    for _ in 0..2{
        let (mut bytes,mut count)=(0,0);
        let status=unsafe{PdhGetFormattedCounterArrayW(counter,format,&mut bytes,&mut count,None)};
        if status==0&&count==0{return Some((Vec::new(),false));}
        if status!=PDH_MORE_DATA||bytes>8*1024*1024||bytes==0{return None;}
        let mut buffer=vec![0u64;bytes as usize/8+1];
        let items=buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        let status=unsafe{PdhGetFormattedCounterArrayW(counter,format,&mut bytes,&mut count,Some(items))};
        if status==PDH_MORE_DATA{continue;}
        if status!=0||count as usize>buffer.len()*8/std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>(){return None;}
        let lo=buffer.as_ptr() as usize;let hi=lo+buffer.len()*8;
        // SAFETY: the item count was checked against the aligned allocation;
        // names must be in that same allocation and NUL-terminated.
        let slice=unsafe{std::slice::from_raw_parts(items,count as usize)};
        let mut values=Vec::new();
        let mut invalid=false;
        for item in slice{
            let v=&item.FmtValue;
            if v.CStatus!=PDH_CSTATUS_VALID_DATA&&v.CStatus!=PDH_CSTATUS_NEW_DATA{invalid=true;continue;}
            let ptr=item.szName.0 as usize;
            if ptr<lo||ptr>=hi||ptr%2!=0{invalid=true;continue;}
            let s=unsafe{std::slice::from_raw_parts(item.szName.0,((hi-ptr)/2).min(1024))};
            let Some(end)=s.iter().position(|&c|c==0)else{invalid=true;continue;};
            let name=String::from_utf16_lossy(&s[..end]);
            let val=unsafe{if whole{
                let n=v.Anonymous.largeValue;if n<0{None}else{Some(Value::Bytes(n as u64))}
            }else{
                let n=v.Anonymous.doubleValue;if !n.is_finite()||n<0.0{None}else{Some(Value::Percent((n/100.0).min(1.0) as f32))}
            }};
            if let Some(val)=val{values.push((name,val));}else{invalid=true;}
        }
        // No valid samples from a non-empty array is a not-yet-supported rate,
        // not a claim that the GPU is idle.
        if values.is_empty()&&invalid{return None;}
        return Some((values,invalid));
    }
    None
}

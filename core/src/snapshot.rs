//! A bounded, immutable inventory of the exact filesystem entries shown to the user.
//! We never follow a symlink. A changed, incomplete or over-budget inventory is not approval.
use std::{collections::BTreeMap, fs, io, path::{Path,PathBuf}, sync::Arc};

const MAX_ENTRIES: usize=150_000;
const MAX_DEPTH:usize=128;
// Charge long path names as extra inventory units so deep trees cannot
// consume hundreds of megabytes under the entry-count limit.
fn units(path:&Path)->usize{1+path.as_os_str().as_encoded_bytes().len().div_ceil(64)}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub dev:u64, pub ino:u64, pub length:u64,
    pub modified:i64, pub modified_sub:i64, pub changed:i64, pub changed_sub:i64,
    pub is_dir:bool, pub link:bool,
}
impl Stamp {
    pub fn read(path:&Path)->io::Result<Self> {
        let meta=fs::symlink_metadata(path)?;
        #[cfg(unix)]{
            use std::os::unix::fs::MetadataExt;
            Ok(Self{dev:meta.dev(),ino:meta.ino(),length:meta.len(),modified:meta.mtime(),modified_sub:meta.mtime_nsec(),changed:meta.ctime(),changed_sub:meta.ctime_nsec(),is_dir:meta.is_dir(),link:meta.is_symlink()})
        }
        #[cfg(windows)]{
            use std::os::windows::fs::MetadataExt;
            let m=crate::sys::identify(path)?; // Refuse reparse points, not just symbolic links.
            Ok(Self{dev:m.dev,ino:m.ino,length:meta.file_size(),modified:m.modified,modified_sub:meta.last_write_time() as i64,changed:meta.creation_time() as i64,changed_sub:0,is_dir:m.is_dir,link:false})
        }
    }
    pub fn same_identity(&self,other:&Self)->bool{self.dev==other.dev&&self.ino==other.ino&&self.is_dir==other.is_dir&&self.link==other.link}
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot(Arc<BTreeMap<PathBuf,Stamp>>);
impl Snapshot{
    pub fn capture(path:&Path,dev:u64)->io::Result<Self>{
        Self::capture_limited(path,dev,MAX_ENTRIES)
    }
    pub fn capture_limited(path:&Path,dev:u64,limit:usize)->io::Result<Self>{
        let limit=limit.min(MAX_ENTRIES);
        let mut entries=BTreeMap::new();
        let mut used=0usize;
        let mut pending=vec![(PathBuf::new(),0usize)];
        while let Some((relative,depth))=pending.pop(){
            used=used.saturating_add(units(&relative));
            if depth>MAX_DEPTH||used>limit{return Err(io::Error::other("Too many entries to verify safely"));}
            let full=if relative.as_os_str().is_empty(){path.to_path_buf()}else{path.join(&relative)};
            let stamp=Stamp::read(&full)?;
            if stamp.dev!=dev||relative.as_os_str().is_empty()&&stamp.link{return Err(io::Error::other("A link or another disk is in the way"));}
            if stamp.is_dir&&!stamp.link{
                for child in fs::read_dir(&full)? {
                    let child=child?;
                    pending.push((relative.join(child.file_name()),depth+1));
                    if used+pending.len()>limit{return Err(io::Error::other("Too many entries to verify safely"));}
                }
                if Stamp::read(&full)?!=stamp{return Err(io::Error::other("Directory changed while it was scanned"));}
            }
            entries.insert(relative,stamp);
        }
        // Detect a directory modified after its children were listed (during the scan).
        for (relative,stamp) in &entries{if stamp.is_dir&&Stamp::read(&if relative.as_os_str().is_empty(){path.to_path_buf()}else{path.join(relative)})?!=*stamp{return Err(io::Error::other("Directory changed while it was scanned"));}}
        Ok(Self(Arc::new(entries)))
    }
    pub fn len(&self)->usize{self.0.keys().map(|path|units(path)).sum()}
    pub fn get(&self,relative:&Path)->Option<&Stamp>{self.0.get(relative)}
    pub fn verifies(&self,path:&Path,dev:u64)->bool{Self::capture(path,dev).is_ok_and(|actual|actual==*self)}
}

//! Windows has no call that removes a name inside an open folder, but it has something as good:
//! while a folder is open and not shared for removal, neither it nor any folder above it can be
//! renamed or replaced. So each folder stays open that way until everything in it is gone, and
//! nothing on the way can turn into a link. A link itself is removed, never followed.

use std::{
    cell::Cell,
    ffi::OsString,
    fs, io,
    os::windows::{ffi::OsStrExt as _, io::OwnedHandle},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{
            AtomicUsize,
            Ordering::{AcqRel, Relaxed},
        },
    },
};

use windows::{
    Win32::{
        Foundation::{
            E_ABORT, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
            ERROR_USER_MAPPED_FILE,
        },
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_READONLY, FILE_DISPOSITION_FLAG_DELETE,
            FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
            FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAGS_AND_ATTRIBUTES,
            FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FileDispositionInfo, FileDispositionInfoEx,
            GetVolumeNameForVolumeMountPointW, SYNCHRONIZE, SetFileAttributesW,
            SetFileInformationByHandle,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
            CoInitializeEx, CoTaskMemFree, CoUninitialize,
        },
        UI::Shell::{
            FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_NO_CONNECTED_ELEMENTS,
            FOF_SILENT,
            FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
            IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
            FOLDERID_RecycleBinFolder, SHChangeNotify, SHCNE_UPDATEDIR, SHCNE_UPDATEITEM,
            SHCNF_IDLIST, SHGetKnownFolderIDList, SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE,
        },
    },
    core::{HRESULT, PCWSTR, Ref, implement},
};

use super::Progress;
use crate::{
    crew::{self, Crew},
    scan::Env,
    sys::{self, SHARE_ALL, SHARE_PINNED},
};

/// Folders of the system, of apps, and of the user that Linux doesn't have.
/// Programs live here, and each has an uninstaller of its own.
pub const PROGRAMS: &[&str] = &["AppData/Local/Programs", "AppData/Local/Packages", "AppData/Local/Microsoft"];

pub const PROTECTED: &[&str] = &[
    "Saved Games",
    "Contacts",
    "Favorites",
    "Links",
    "Searches",
    "3D Objects",
    "OneDrive",
    "AppData",
    "AppData/Local",
    "AppData/LocalLow",
    "AppData/Roaming",
    "AppData/Local/Temp",
    "AppData/Local/Packages",
    "AppData/Local/Programs",
    "AppData/Local/Microsoft",
    "AppData/Local/Microsoft/Windows",
    "AppData/Roaming/Microsoft",
    "AppData/Roaming/Microsoft/Windows",
];

/// Windows decides who may remove what by the permissions of each file, and the call says no.
pub fn belongs_to_user(_path: &Path) -> bool {
    true
}

pub fn explain(error: io::Error) -> String {
    let code = error.raw_os_error().unwrap_or(0) as u32;
    if [
        ERROR_SHARING_VIOLATION,
        ERROR_LOCK_VIOLATION,
        ERROR_USER_MAPPED_FILE,
    ]
    .iter()
    .any(|busy| busy.0 == code)
    {
        return "Part of it is open in another program".into();
    }
    match error.kind() {
        io::ErrorKind::NotFound => "It is already gone".into(),
        io::ErrorKind::PermissionDenied => "Windows didn't allow it, or it is in use".into(),
        io::ErrorKind::Interrupted => "Stopped".into(),
        _ => error.to_string(),
    }
}

/// Removes `path` for good, and everything in it if it is a folder on the disk `dev`.
///
/// What another program has open stays, and the rest still goes. The error then says so.
pub fn delete(path: &Path, dev: u64, snapshot:&crate::snapshot::Snapshot, progress: &Progress) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("It has no parent folder"))?;
    let pinned = sys::open(
        parent,
        FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0,
        SHARE_PINNED,
    )?;
    // The way here can't change any more, so this answer stays true.
    if sys::inspect(&pinned)?.1 || !is_same(&sys::real_path(parent)?, parent) {
        return Err(io::Error::other("A folder on the way there is now a link"));
    }
    empty_out(path, dev, snapshot, progress)
}

fn is_same(a: &Path, b: &Path) -> bool {
    sys::same_name(a.as_os_str(), b.as_os_str())
}

/// Files of one folder that go in one stride.
const STRIDE: usize = 64;
/// More threads join once this many tasks are done. Most of what goes is smaller than that.
const SMALL_JOB: usize = 6;
/// Asking a file for its other names takes a call of its own, so only the sizeable ones are asked.
const WORTH_ASKING: u64 = 32 << 10;

/// A folder being emptied. It stays open, and so can't be swapped, until all in it is gone.
#[derive(Default)]
struct Folder {
    path: PathBuf,
    file: Mutex<Option<OwnedHandle>>,
    above: Option<Arc<Folder>>,
    /// Tasks that have to end before the folder itself can go.
    left: AtomicUsize,
    problem: Mutex<Option<io::Error>>,
}

impl Folder {
    fn fails(&self, error: io::Error) {
        self.problem.lock().unwrap().get_or_insert(error);
    }

    /// One of its tasks ended. After the last, the folder goes, and that ends one of the folder
    /// above.
    fn ends(&self, result: io::Result<()>) {
        let (mut folder, mut result) = (self, result);
        loop {
            if let Err(error) = result {
                folder.fails(error);
            }
            if folder.left.fetch_sub(1, AcqRel) != 1 {
                return;
            }
            // The handle closes here, and only then does the name disappear.
            let Some(file) = folder.file.lock().unwrap().take() else {
                return;
            };
            result = match folder.problem.lock().unwrap().take() {
                Some(problem) => Err(problem),
                None => dispose(&file, &folder.path),
            };
            drop(file);
            let Some(above) = &folder.above else {
                return;
            };
            folder = above;
        }
    }
}

enum Task {
    /// A folder, or what was one when it was listed.
    Empty { path: PathBuf, above: Arc<Folder>, depth: usize },
    /// Files, links and their sizes, all in one folder.
    Remove { from: Arc<Folder>, files: Vec<(OsString, u64)> },
}

fn empty_out(path: &Path, dev: u64, snapshot:&crate::snapshot::Snapshot, progress: &Progress) -> io::Result<()> {
    // Stands for the folder that `path` is in. That one stays, so it has no handle here.
    let top = Arc::new(Folder { left: AtomicUsize::new(1), ..Folder::default() });
    let crew = Crew::new(vec![Task::Empty { path: path.to_path_buf(), above: top.clone(), depth: 0 }]);
    let (crew, helpers) = (&crew, Helpers::default());
    std::thread::scope(|scope| {
        let mut done = 0;
        crew.work(&progress.cancel, |task, found| {
            do_task(task, dev, path, snapshot, progress, found);
            done += 1;
            if done != SMALL_JOB || found.is_empty() {
                return;
            }
            for _ in 0..helpers.hire() {
                let _ = std::thread::Builder::new().stack_size(256 << 10).spawn_scoped(scope, || {
                    crew::step_back();
                    crew.work(&progress.cancel, |task, found| do_task(task, dev, path, snapshot, progress, found));
                });
            }
        });
    });
    if progress.cancel.load(Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let problem = top.problem.lock().unwrap().take();
    problem.map_or(Ok(()), Err)
}

/// Several things may go at once, and together they get no more threads than one alone.
#[derive(Default)]
struct Helpers(Cell<usize>);

static HIRED: AtomicUsize = AtomicUsize::new(0);

impl Helpers {
    fn hire(&self) -> usize {
        let most = crew::hands().min(8) - 1;
        let before = HIRED.fetch_add(most, Relaxed);
        let granted = most.saturating_sub(before);
        HIRED.fetch_sub(most - granted, Relaxed);
        self.0.set(granted);
        granted
    }
}

impl Drop for Helpers {
    fn drop(&mut self) {
        HIRED.fetch_sub(self.0.get(), Relaxed);
    }
}

fn do_task(task: Task, dev: u64, root:&Path, snapshot:&crate::snapshot::Snapshot, progress: &Progress, found: &mut Vec<Task>) {
    match task {
        Task::Empty { path, above, depth } => {
            match empty(path, &above, dev, root, snapshot, depth, progress, found) {
                Ok(()) => {}
                Err(error) if depth > 0 && error.kind() == io::ErrorKind::NotFound => above.ends(Ok(())),
                Err(error) => above.ends(Err(error)),
            }
        }
        Task::Remove { from, files } => from.ends(remove_files(&from.path, &files, root, snapshot, progress)),
    }
}

/// Starts on a folder: its files go now or in tasks of their own, and each folder in it is a task.
/// An error means that nothing of it was started.
fn empty(
    path: PathBuf,
    above: &Arc<Folder>,
    dev: u64,
    root:&Path,
    snapshot:&crate::snapshot::Snapshot,
    depth: usize,
    progress: &Progress,
    found: &mut Vec<Task>,
) -> io::Result<()> {
    if depth > 256 {
        return Err(io::Error::other("Its folders are nested too deeply"));
    }
    let file = sys::open(&path, DELETE.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0, SHARE_PINNED)?;
    let (meta, link) = sys::inspect(&file)?;
    let relative=path.strip_prefix(root).map_err(io::Error::other)?;
    let expected=snapshot.get(relative).ok_or_else(||io::Error::other("New entry appeared after approval"))?;
    if link||meta.dev!=expected.dev||meta.ino!=expected.ino||crate::snapshot::Stamp::read(&path)?!=*expected{return Err(io::Error::other("Entry changed since approval"));}
    if meta.dev != dev {
        return Err(io::Error::other("Another disk is mounted inside it"));
    }
    if link || !meta.is_dir {
        dispose(&file, &path)?;
        drop(file);
        if !meta.is_dir && meta.links <= 1 {
            progress.freed.fetch_add(meta.bytes, Relaxed);
        }
        above.ends(Ok(()));
        return Ok(());
    }
    let entries = sys::read_dir(&path)?;
    let folder = Arc::new(Folder {
        path,
        file: Mutex::new(Some(file)),
        above: Some(above.clone()),
        left: AtomicUsize::new(1),
        problem: Mutex::default(),
    });
    let mut files = Vec::new();
    for entry in entries {
        if snapshot.get(&folder.path.join(&entry.name).strip_prefix(root).map_err(io::Error::other)?).is_none(){folder.fails(io::Error::other("New entry appeared after approval"));continue}
        if entry.is_dir {
            folder.left.fetch_add(1, Relaxed);
            let (path, above) = (folder.path.join(&entry.name), folder.clone());
            found.push(Task::Empty { path, above, depth: depth + 1 });
        } else {
            let size = entry.meta().map_or(0, |meta| meta.bytes);
            files.push((entry.name, size));
        }
    }
    while files.len() > STRIDE {
        folder.left.fetch_add(1, Relaxed);
        found.push(Task::Remove { from: folder.clone(), files: files.split_off(files.len() - STRIDE) });
    }
    folder.ends(remove_files(&folder.path, &files, root, snapshot, progress));
    Ok(())
}

/// The folder they are in is held open, so each path still leads where it did. A name that
/// became something else goes as what it is now: a link by itself, and a folder only if it is empty.
fn remove_files(folder: &Path, files: &[(OsString, u64)], root:&Path, snapshot:&crate::snapshot::Snapshot, progress: &Progress) -> io::Result<()> {
    let mut result = Ok(());
    for (name, size) in files {
        if progress.cancel.load(Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let path = folder.join(name);
        let removed = sys::open(&path, DELETE.0 | FILE_READ_ATTRIBUTES.0, SHARE_PINNED).and_then(|file| {
            let expected=snapshot.get(path.strip_prefix(root).map_err(io::Error::other)?).ok_or_else(||io::Error::other("New entry appeared after approval"))?;
            let (meta,link)=sys::inspect(&file)?;
            if link||meta.dev!=expected.dev||meta.ino!=expected.ino||crate::snapshot::Stamp::read(&path)?!=*expected{return Err(io::Error::other("Entry changed since approval"));}
            let alone = *size < WORTH_ASKING || sys::names(&file).is_ok_and(|names| names <= 1);
            dispose(&file, &path)?;
            Ok(if alone { *size } else { 0 })
        });
        match removed {
            Ok(freed) => {
                progress.freed.fetch_add(freed, Relaxed);
            }
            // Someone else was faster, which is just as well.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => result = result.and(Err(error)),
        }
    }
    result
}

/// Marks an open file or empty folder for removal. It goes when the handle closes.
fn dispose(file: &OwnedHandle, path: &Path) -> io::Result<()> {
    let modern = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    let classic = FILE_DISPOSITION_INFO {
        DeleteFile: true.into(),
    };
    // SAFETY: both structs are plain data of the size given.
    unsafe {
        let set = |modern_way: bool| {
            if modern_way {
                SetFileInformationByHandle(
                    sys::handle(file),
                    FileDispositionInfoEx,
                    (&raw const modern).cast(),
                    size_of_val(&modern) as u32,
                )
            } else {
                SetFileInformationByHandle(
                    sys::handle(file),
                    FileDispositionInfo,
                    (&raw const classic).cast(),
                    size_of_val(&classic) as u32,
                )
            }
        };
        if set(true).is_ok() {
            return Ok(());
        }
        // Disks that aren't NTFS, and Windows before 1809, only know the classic way.
        let Err(error) = set(false) else {
            return Ok(());
        };
        Err(io::Error::from_raw_os_error(
            (error.code().0 as u32 & 0xffff) as i32,
        ))
    }
}

/// Removes the note about where a file in the Recycle Bin came from.
pub fn forget(env: &Env, path: &Path) {
    if let Some(note) = path.file_name().and_then(sys::note_name) {
        let _ = fs::remove_file(env.trash.join(note));
    }
}

/// Notify Explorer about a change to the virtual Recycle Bin after direct removal.
/// This notification is best-effort; the actual cleanup result does not depend on
/// the desktop icon being refreshed.
pub fn show_trash() {
    // SAFETY: initialize COM for this call and balance a successful initialization.
    // The Shell allocates its known-folder PIDL, which we free after notifying it.
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_err() {
            return;
        }
        if let Ok(pidl) = SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, 0, None) {
            if !pidl.is_null() {
                SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_IDLIST, Some(pidl.cast()), None);
                SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_IDLIST, Some(pidl.cast()), None);
                CoTaskMemFree(Some(pidl.cast()));
            }
        }
        CoUninitialize();
    }
}

/// Hands files to the Recycle Bin through the shell, so "Restore" works as always. Getting the
/// shell ready takes longer than moving a file, so they go together.
///
/// The shell deletes a file for good when the bin can't hold it: on a disk without a bin, with
/// the bin turned off, or when the file is larger than the bin. The sink stops it before that.
pub fn move_to_trash(env: &Env, files: &[(PathBuf, u64)]) -> Vec<io::Result<()>> {
    let limit = bin_limit(env);
    let fits: Vec<bool> = files.iter().map(|(_, size)| limit.is_none_or(|limit| *size <= limit)).collect();
    let paths: Vec<PathBuf> =
        files.iter().zip(&fits).filter(|(_, fits)| **fits).map(|((path, _), _)| path.clone()).collect();
    let count = paths.len();
    // The shell wants a thread of its own kind.
    let answer = std::thread::spawn(move || {
        // SAFETY: COM is started on this new thread, and stopped after all its objects are gone.
        unsafe {
            if let Err(error) = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok() {
                let error = shell_error(error).to_string();
                return paths.iter().map(|_| Err(io::Error::other(error.clone()))).collect();
            }
            let results = recycle_all(&paths);
            CoUninitialize();
            results
        }
    })
    .join();
    let mut results = answer
        .unwrap_or_else(|_| {
            (0..count).map(|_| Err(io::Error::other("The Recycle Bin didn't answer"))).collect::<Vec<_>>()
        })
        .into_iter();
    fits.into_iter()
        .map(|fits| match fits {
            true => results.next().unwrap_or_else(|| Err(io::Error::other("The Recycle Bin didn't answer"))),
            false => Err(io::Error::other("It is too big for the Recycle Bin")),
        })
        .collect()
}

/// One file that can't go stops the others after it, so whatever is still there gets a turn alone.
/// That turn also says what was wrong with it.
///
/// # Safety
/// COM must be started on this thread.
unsafe fn recycle_all(paths: &[PathBuf]) -> Vec<io::Result<()>> {
    if paths.len() > 1 {
        // SAFETY: the caller has started COM.
        let _ = unsafe { recycle(paths) };
    }
    paths
        .iter()
        .map(|path| match sys::identify(path) {
            Err(error) if paths.len() > 1 && error.kind() == io::ErrorKind::NotFound => Ok(()),
            // SAFETY: the caller has started COM.
            _ => unsafe { recycle(std::slice::from_ref(path)) },
        })
        .collect()
}

fn shell_error(error: windows::core::Error) -> io::Error {
    match error.code().0 as u32 {
        code if code >> 16 == 0x8007 => io::Error::from_raw_os_error((code & 0xffff) as i32),
        // COPYENGINE_E_SHARING_VIOLATION_SRC
        0x8027_0027 => io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION.0 as i32),
        _ => io::Error::other(format!("The Recycle Bin refused it ({:?})", error.code())),
    }
}

/// # Safety
/// COM must be running on this thread.
unsafe fn recycle(paths: &[PathBuf]) -> io::Result<()> {
    let run = || -> windows::core::Result<bool> {
        // SAFETY: each name is NUL-terminated and outlives the call it is for.
        unsafe {
            let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            let quiet: FILEOPERATION_FLAGS = FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_SILENT
                // Otherwise `page.html` takes the folder `page_files` with it.
                | FOF_NO_CONNECTED_ELEMENTS
                | FOFX_EARLYFAILURE
                | FOFX_RECYCLEONDELETE;
            operation.SetOperationFlags(quiet)?;
            let sink: IFileOperationProgressSink = OnlyRecycle.into();
            for path in paths {
                // The shell doesn't take the `\\?\` form.
                let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
                name.push(0);
                let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)?;
                operation.DeleteItem(&item, &sink)?;
            }
            operation.PerformOperations()?;
            Ok(operation.GetAnyOperationsAborted()?.as_bool())
        }
    };
    let stopped = run().map_err(shell_error)?;
    if stopped || paths.iter().any(|path| sys::identify(path).is_ok()) {
        return Err(io::Error::other("The Recycle Bin can't hold it"));
    }
    Ok(())
}

/// Stops the shell when it is about to delete for good instead of recycling.
#[implement(IFileOperationProgressSink)]
struct OnlyRecycle;

type Item<'a> = Ref<'a, IShellItem>;

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for OnlyRecycle_Impl {
    fn PreDeleteItem(&self, flags: u32, _item: Item) -> windows::core::Result<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            Err(E_ABORT.into())
        } else {
            Ok(())
        }
    }

    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Item, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Item,
        _: &PCWSTR,
        _: HRESULT,
        _: Item,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Item,
        _: Item,
        _: &PCWSTR,
        _: HRESULT,
        _: Item,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Item,
        _: Item,
        _: &PCWSTR,
        _: HRESULT,
        _: Item,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, _: Item, _: HRESULT, _: Item) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Item, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Item,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Item,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

/// The largest file the bin takes, from its settings. `None` when Windows has none on record.
fn bin_limit(env: &Env) -> Option<u64> {
    let disk: PathBuf = env.home.ancestors().last()?.to_path_buf();
    let mut name: Vec<u16> =
        disk.as_os_str().encode_wide().collect();
    name.push(0);
    let mut volume = [0u16; 64];
    // SAFETY: the name is NUL-terminated, and the buffer is longer than the 50 units needed.
    unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(name.as_ptr()), &mut volume) }.ok()?;
    // `\\?\Volume{...}\`
    let text = String::from_utf16_lossy(&volume);
    let id = text.get(text.find('{')?..=text.find('}')?)?;
    let key = windows_registry::CURRENT_USER
        .open(format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{id}"
        ))
        .ok()?;
    if key.get_u32("NukeOnDelete").is_ok_and(|off| off != 0) {
        return Some(0);
    }
    Some(u64::from(key.get_u32("MaxCapacity").ok()?) << 20)
}


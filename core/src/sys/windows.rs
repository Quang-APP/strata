use std::{
    cell::RefCell,
    ffi::{OsStr, OsString},
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::{OsStrExt as _, OsStringExt as _},
        io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
    },
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::{ERROR_NO_MORE_FILES, HANDLE},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_SYSTEM, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
            FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO,
            FILE_WRITE_DATA, FileIdBothDirectoryInfo, FileStandardInfo, GetFileAttributesW,
            GetFileInformationByHandle, GetFileInformationByHandleEx, INVALID_FILE_ATTRIBUTES,
            OPEN_EXISTING, SYNCHRONIZE,
        },
    },
    core::PCWSTR,
};

use super::{Meta, Recycled};

/// Everyone else may do anything with the file while we look at it.
pub const SHARE_ALL: FILE_SHARE_MODE =
    FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);
/// Nobody can rename, replace or remove it, or a folder above it, while the handle is open.
pub const SHARE_PINNED: FILE_SHARE_MODE = FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0);

/// The bit in a reparse tag that says "this name stands for something elsewhere": symlinks,
/// junctions and mounted volumes have it, OneDrive files and compressed files don't.
const NAME_SURROGATE: u32 = 0x2000_0000;
const CLOUD_MASK: u32 = 0xFFFF_0FFF;
const CLOUD: u32 = 0x9000_001A;

/// Seconds between 1601, where Windows starts counting, and 1970.
const EPOCH: i64 = 11_644_473_600;

pub fn from_filetime(ticks: i64) -> i64 {
    ticks / 10_000_000 - EPOCH
}

/// `\\?\` turns off the length limit and the rewriting of odd names like `con` or `a.`.
pub fn wide(path: &Path) -> Vec<u16> {
    let text = path.as_os_str();
    let mut units: Vec<u16> = Vec::with_capacity(text.len() + 5);
    let encoded = text.as_encoded_bytes();
    if encoded.get(1) == Some(&b':') {
        units.extend(r"\\?\".encode_utf16());
    }
    units.extend(text.encode_wide());
    units.push(0);
    units
}

pub fn handle(owned: &OwnedHandle) -> HANDLE {
    HANDLE(owned.as_raw_handle())
}

fn os_error(error: windows::core::Error) -> io::Error {
    // An HRESULT made from a Win32 code carries it in the low half.
    match error.code().0 as u32 {
        code if code >> 16 == 0x8007 => io::Error::from_raw_os_error((code & 0xffff) as i32),
        _ => io::Error::other(error.message()),
    }
}

/// Opens a file or folder itself, never what a link points to.
pub fn open(path: &Path, access: u32, share: FILE_SHARE_MODE) -> io::Result<OwnedHandle> {
    let path = wide(path);
    // SAFETY: the path is NUL-terminated, and a handle that comes back is ours to close.
    unsafe {
        let handle = CreateFileW(
            PCWSTR(path.as_ptr()),
            access,
            share,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
        .map_err(os_error)?;
        Ok(OwnedHandle::from_raw_handle(handle.0))
    }
}

/// What an open handle refers to, and whether it is a link.
pub fn inspect(file: &OwnedHandle) -> io::Result<(Meta, bool)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut standard = FILE_STANDARD_INFO::default();
    // SAFETY: both structs are plain data of the size given.
    unsafe {
        GetFileInformationByHandle(handle(file), &mut info).map_err(os_error)?;
        GetFileInformationByHandleEx(
            handle(file),
            FileStandardInfo,
            (&raw mut standard).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
        .map_err(os_error)?;
    }
    let time = |time: windows::Win32::Foundation::FILETIME| {
        from_filetime((i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime))
    };
    let modified = time(info.ftLastWriteTime);
    let is_dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    let meta = Meta {
        dev: u64::from(info.dwVolumeSerialNumber),
        ino: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        links: u64::from(info.nNumberOfLinks),
        bytes: standard.AllocationSize.max(0) as u64,
        len: standard.EndOfFile.max(0) as u64,
        modified,
        used: used(
            is_dir,
            modified,
            time(info.ftLastAccessTime),
            time(info.ftCreationTime),
        ),
        is_dir,
    };
    let link = info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
    Ok((meta, link))
}

/// How many names an open file has.
pub fn names(file: &OwnedHandle) -> io::Result<u32> {
    let mut standard = FILE_STANDARD_INFO::default();
    // SAFETY: the struct is plain data of the size given.
    unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            FileStandardInfo,
            (&raw mut standard).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
        .map_err(os_error)?;
    }
    Ok(standard.NumberOfLinks)
}

/// A copied or unpacked file keeps its old change time, so when it arrived here counts too.
/// Listing a folder counts as reading it, so for folders that time says nothing.
fn used(is_dir: bool, modified: i64, read: i64, created: i64) -> i64 {
    let used = modified.max(created);
    if is_dir { used } else { used.max(read) }
}

/// Looks at `path` itself. A link is an error.
pub fn identify(path: &Path) -> io::Result<Meta> {
    let file = open(path, FILE_READ_ATTRIBUTES.0, SHARE_ALL)?;
    match inspect(&file)? {
        (_, true) => Err(io::Error::other("It is now a link")),
        (meta, false) => Ok(meta),
    }
}

/// The full path with every link resolved, written the way people write it.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    let resolved = std::fs::canonicalize(path)?;
    let text = resolved.as_os_str().to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(plain) if plain.as_bytes().get(1) == Some(&b':') => {
            let units: Vec<u16> = resolved.as_os_str().encode_wide().skip(4).collect();
            PathBuf::from(OsString::from_wide(&units))
        }
        _ => resolved.clone(),
    })
}

/// Windows treats `Documents` and `documents` as one name.
pub fn same_name(a: &OsStr, b: &OsStr) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

pub struct Entry {
    pub name: OsString,
    pub is_dir: bool,
    pub is_file: bool,
    /// A name for something elsewhere: a symlink, a junction or a mounted volume.
    pub is_link: bool,
    pub hidden: bool,
    pub cloud: bool,
    meta: Meta,
}

impl Entry {
    pub fn meta(&self) -> Option<Meta> {
        Some(self.meta)
    }
}

/// Lists a folder with sizes and times in one go, without opening the files in it.
pub fn read_dir(path: &Path) -> io::Result<Vec<Entry>> {
    const BUFFER: usize = 64 << 10;
    let folder = open(path, FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0, SHARE_ALL)?;
    // Entries hold 64-bit fields, so the buffer is aligned to 8 bytes.
    thread_local!(static LISTING: RefCell<Vec<u64>> = RefCell::new(vec![0; BUFFER / 8]));
    LISTING.with_borrow_mut(|buffer| list(&folder, buffer))
}

fn list(folder: &OwnedHandle, buffer: &mut [u64]) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    loop {
        // SAFETY: the buffer is writable for the length given. Windows fills it with a chain of
        // entries, each aligned and inside the buffer.
        unsafe {
            if let Err(error) = GetFileInformationByHandleEx(
                handle(folder),
                FileIdBothDirectoryInfo,
                buffer.as_mut_ptr().cast(),
                size_of_val(buffer) as u32,
            ) {
                if error.code() == ERROR_NO_MORE_FILES.to_hresult() {
                    return Ok(entries);
                }
                return Err(os_error(error));
            }
            let mut at = buffer.as_ptr().cast::<u8>();
            loop {
                let info = &*at.cast::<FILE_ID_BOTH_DIR_INFO>();
                let name = std::slice::from_raw_parts(
                    (&raw const info.FileName).cast::<u16>(),
                    info.FileNameLength as usize / 2,
                );
                if name != [b'.' as u16] && name != [b'.' as u16, b'.' as u16] {
                    entries.push(entry(info, name));
                }
                if info.NextEntryOffset == 0 {
                    break;
                }
                at = at.add(info.NextEntryOffset as usize);
            }
        }
    }
}

fn entry(info: &FILE_ID_BOTH_DIR_INFO, name: &[u16]) -> Entry {
    let has = |attribute: u32| info.FileAttributes & attribute != 0;
    let reparse = has(FILE_ATTRIBUTE_REPARSE_POINT.0);
    // For a reparse point this field holds the tag. Without one, treat it as a link.
    let tag = if reparse { info.EaSize } else { 0 };
    let link = reparse && (tag == 0 || tag & NAME_SURROGATE != 0);
    let is_dir = has(FILE_ATTRIBUTE_DIRECTORY.0);
    let modified = from_filetime(info.LastWriteTime);
    Entry {
        name: OsString::from_wide(name),
        is_dir: is_dir && !link,
        is_file: !is_dir && !link,
        is_link: link,
        hidden: has(FILE_ATTRIBUTE_HIDDEN.0) || has(FILE_ATTRIBUTE_SYSTEM.0),
        cloud: reparse && tag & CLOUD_MASK == CLOUD,
        meta: Meta {
            // A volume mounted in a folder is a reparse point, so this is still the same one.
            dev: 0,
            ino: info.FileId as u64,
            links: 0,
            bytes: if is_dir {
                0
            } else {
                info.AllocationSize.max(0) as u64
            },
            len: info.EndOfFile.max(0) as u64,
            modified,
            used: used(
                is_dir,
                modified,
                from_filetime(info.LastAccessTime),
                from_filetime(info.CreationTime),
            ),
            is_dir,
        },
    }
}

/// Only a Mac needs this. The Recycle Bin keeps its own notes.
pub fn placed(_path: &Path) -> Option<i64> {
    None
}

/// A deleted file is kept as `$R` and six characters. `$I` with the same ending says what it was.
pub fn recycled(bin: &Path) -> Vec<Recycled> {
    let Ok(entries) = read_dir(bin) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter(|entry| entry.is_dir || entry.is_file)
        .filter_map(|entry| {
            let note = note_name(&entry.name)?;
            let (name, deleted) = parse_note(&std::fs::read(bin.join(note)).ok()?)?;
            Some(Recycled {
                path: bin.join(&entry.name),
                name,
                deleted,
            })
        })
        .collect()
}

/// `$RABC123.txt` is described by `$IABC123.txt`.
pub fn note_name(name: &OsStr) -> Option<String> {
    Some(format!("$I{}", name.to_str()?.strip_prefix("$R")?))
}

/// `(name it had, time it was deleted)`. Version 1 is from before Windows 10.
pub fn parse_note(note: &[u8]) -> Option<(OsString, i64)> {
    let long = |at: usize| Some(i64::from_le_bytes(note.get(at..at + 8)?.try_into().ok()?));
    let path = match long(0)? {
        1 => note.get(24..)?,
        2 => note.get(28..)?,
        _ => return None,
    };
    let units: Vec<u16> = path
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    let start = units
        .iter()
        .rposition(|&unit| unit == u16::from(b'\\'))
        .map_or(0, |ix| ix + 1);
    Some((OsString::from_wide(&units[start..]), from_filetime(long(16)?)))
}

pub fn attributes(path: &Path) -> u32 {
    let path = wide(path);
    // SAFETY: the path is NUL-terminated.
    unsafe { GetFileAttributesW(PCWSTR(path.as_ptr())) }
}

/// Programs and their libraries can hide behind any name, but not behind these.
const DATA: &[&str] = &[
    "log", "txt", "json", "xml", "html", "htm", "css", "js", "mjs", "cjs", "ts", "map", "md", "yml", "yaml",
    "csv", "png", "jpg", "jpeg", "gif", "svg", "webp", "ico", "woff", "woff2", "ttf", "pdf", "zip", "gz",
    "db", "etl", "dmp",
];

/// Looks at `path` itself, unless a program has it open in a way that would stop its removal.
/// A running program and its libraries refuse to be written to, which is how those show.
pub fn identify_at_rest(path: &Path) -> io::Result<Meta> {
    let attributes = attributes(path);
    let data = path.extension().is_some_and(|kind| DATA.iter().any(|data| kind.eq_ignore_ascii_case(data)));
    // Asking to write has the virus scanner read the whole file first, so that is only for those
    // that may be programs.
    let write = attributes != INVALID_FILE_ATTRIBUTES
        && attributes & (FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_DIRECTORY.0) == 0
        && !data;
    let access = match attributes & FILE_ATTRIBUTE_DIRECTORY.0 {
        0 => DELETE.0 | FILE_READ_ATTRIBUTES.0 | if write { FILE_WRITE_DATA.0 } else { 0 },
        _ => FILE_READ_ATTRIBUTES.0,
    };
    match inspect(&open(path, access, SHARE_ALL)?)? {
        (_, true) => Err(io::Error::other("It is now a link")),
        (meta, false) => Ok(meta),
    }
}

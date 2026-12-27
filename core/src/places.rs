//! Where Windows keeps the folders Strata looks at.

use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt as _,
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::{
            Com::CoTaskMemFree,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
        UI::Shell::{FOLDERID_Downloads, FOLDERID_Profile, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    },
    core::{GUID, PWSTR},
};

use crate::{scan::Env, sys};

pub fn detect() -> Option<Env> {
    // `STRATA_HOME` points the app at a made-up home folder, to try it out.
    let home = std::env::var_os("STRATA_HOME")
        .map(PathBuf::from)
        .or_else(|| known_folder(&FOLDERID_Profile))
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))?;
    let home = sys::real_path(&home).ok()?;
    // `C:\` is no home folder.
    home.parent()?;
    let inside = |path: PathBuf| {
        sys::real_path(&path)
            .ok()
            .filter(|path| path.starts_with(&home) && *path != home)
    };
    let try_out = std::env::var_os("STRATA_HOME").is_some();
    let local = home.join("AppData").join("Local");
    let trash = if try_out {
        home.join("$Recycle.Bin")
    } else {
        // `C:\Users\q` has its Recycle Bin at the top of `C:`.
        let disk = home.ancestors().last()?.to_path_buf();
        disk.join("$Recycle.Bin").join(user_sid()?)
    };
    let mut cloud: Vec<PathBuf> = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
        .iter()
        .filter_map(|key| inside(PathBuf::from(std::env::var_os(key)?)))
        .collect();
    cloud.sort();
    cloud.dedup();
    Some(Env {
        cache: home.join(".cache"),
        downloads: known_folder(&FOLDERID_Downloads)
            .and_then(inside)
            .unwrap_or_else(|| home.join("Downloads")),
        // Only the usual place, since `TEMP` can be set to anything.
        temp: Some(local.join("Temp")).filter(|temp| is_plain_folder(temp)),
        trash,
        cloud,
        system: !try_out,
        home,
    })
}

fn is_plain_folder(path: &Path) -> bool {
    sys::identify(path).is_ok_and(|meta| meta.is_dir)
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the text that comes back is NUL-terminated and ours to free.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = PathBuf::from(OsString::from_wide(text.as_wide()));
        CoTaskMemFree(Some(text.0.cast()));
        Some(path)
    }
}

/// `S-1-5-21-...`, the name of the user's own Recycle Bin.
fn user_sid() -> Option<String> {
    // SAFETY: the buffer is aligned for TOKEN_USER, and Windows fills in no more than its length.
    // The text is NUL-terminated and ours to free.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut buffer = [0u64; 32];
        let mut length = 0;
        let filled = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut length,
        );
        let _ = CloseHandle(token);
        filled.ok()?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

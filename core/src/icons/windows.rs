//! Icons out of the programs themselves, as Windows Settings shows them.

use std::{ffi::OsStr, os::windows::ffi::OsStrExt as _, path::Path};

use windows::{
    Win32::{
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject,
            GetDIBits, GetObjectW, HBITMAP,
        },
        UI::{
            Shell::SHDefExtractIconW,
            WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO},
        },
    },
    core::PCWSTR,
};

use super::Picture;
use crate::apps::App;

pub struct Finder {
    side: u32,
}

impl Finder {
    pub fn new(_: &[App], side: u32) -> Self {
        Self { side }
    }

    pub fn load(&self, app: &App) -> Option<Picture> {
        app.icons.iter().find_map(|place| {
            let (path, index) = split(place);
            // A folder on another computer could keep the list waiting.
            let path = Path::new(path);
            if !path.is_absolute() || path.as_os_str().to_string_lossy().starts_with(r"\\") || !path.is_file() {
                return None;
            }
            extract(path.as_os_str(), index, self.side)
        })
    }
}

/// `"C:\Thing\thing.exe",-3` into the file and the number of the icon in it.
fn split(place: &str) -> (&str, i32) {
    let place = place.trim();
    let (path, index) = match place.rsplit_once(',') {
        Some((path, index)) => match index.trim().parse() {
            Ok(index) => (path, index),
            Err(_) => (place, 0),
        },
        None => (place, 0),
    };
    (path.trim().trim_matches('"'), index)
}

fn extract(path: &OsStr, index: i32, side: u32) -> Option<Picture> {
    let file: Vec<u16> = path.encode_wide().chain([0]).collect();
    let mut icon = HICON::default();
    // SAFETY: the name is NUL-terminated, and the icon is destroyed once.
    unsafe {
        SHDefExtractIconW(PCWSTR(file.as_ptr()), index, 0, Some(&mut icon), None, side).ok().ok()?;
        if icon.is_invalid() {
            return None;
        }
        let picture = read(icon);
        let _ = DestroyIcon(icon);
        picture
    }
}

/// # Safety
/// `icon` must be an icon that is not destroyed yet.
unsafe fn read(icon: HICON) -> Option<Picture> {
    let mut info = ICONINFO::default();
    // SAFETY: the two bitmaps that this makes are deleted below.
    unsafe {
        GetIconInfo(icon, &mut info).ok()?;
        let mut size = BITMAP::default();
        let got = GetObjectW(info.hbmColor.into(), size_of::<BITMAP>() as i32, Some((&raw mut size).cast()));
        let side = size.bmWidth;
        let picture = (got != 0 && side == size.bmHeight && (1..=256).contains(&side)).then(|| {
            let mut pixels = bits(info.hbmColor, side)?;
            // Old icons have no opacity. What they leave out is white in the second picture.
            if pixels.chunks_exact(4).all(|pixel| pixel[3] == 0) {
                let mask = bits(info.hbmMask, side)?;
                for (pixel, mask) in pixels.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                    pixel[3] = if mask[0] == 0 { 255 } else { 0 };
                }
            }
            Some(Picture { side: side as u32, pixels })
        });
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        picture.flatten()
    }
}

/// The pixels of a bitmap, from the top row down.
///
/// # Safety
/// `bitmap` must be a bitmap that is not deleted yet.
unsafe fn bits(bitmap: HBITMAP, side: i32) -> Option<Vec<u8>> {
    let mut pixels = vec![0; (side * side * 4) as usize];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: the room is what the header asks for, and the context is deleted once.
    unsafe {
        let context = CreateCompatibleDC(None);
        let room = Some(pixels.as_mut_ptr().cast());
        let rows = GetDIBits(context, bitmap, 0, side as u32, room, &mut info, DIB_RGB_COLORS);
        let _ = DeleteDC(context);
        (rows == side).then_some(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_places() {
        assert_eq!(split(r#""C:\A, B\a.exe",-3"#), (r"C:\A, B\a.exe", -3));
        assert_eq!(split(r"C:\A, B\a.exe"), (r"C:\A, B\a.exe", 0));
        assert_eq!(split(r"C:\a.ico, 2"), (r"C:\a.ico", 2));
    }
}

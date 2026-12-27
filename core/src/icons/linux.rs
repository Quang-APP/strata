//! Icons from the theme in use. Cairo and librsvg draw them, which every GTK desktop has, so
//! Strata needs no decoder of its own. Without them the apps show their first letter.

use std::{
    collections::{HashMap, HashSet},
    ffi::{CString, c_char, c_int, c_void},
    fs,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    process::Command,
};

use super::{Picture, restore};
use crate::{apps::App, background::run};

pub struct Finder {
    side: u32,
    files: HashMap<String, Vec<PathBuf>>,
    painter: Option<Painter>,
}

impl Finder {
    pub fn new(apps: &[App], side: u32) -> Self {
        let wanted: HashSet<&str> =
            apps.iter().flat_map(|app| &app.icons).map(|name| plain(name)).filter(|name| !name.contains('/')).collect();
        let files = search(&bases(), &themes(), &wanted, side);
        Self { side, files, painter: Painter::load() }
    }

    pub fn load(&self, app: &App) -> Option<Picture> {
        let painter = self.painter.as_ref()?;
        app.icons.iter().find_map(|name| {
            if name.starts_with('/') {
                return painter.paint(Path::new(name), self.side);
            }
            self.files.get(plain(name))?.iter().find_map(|path| painter.paint(path, self.side))
        })
    }
}

/// Some entries name a file where only the name of the icon belongs.
fn plain(name: &str) -> &str {
    [".png", ".svg", ".xpm"].iter().find_map(|end| name.strip_suffix(end)).unwrap_or(name)
}

/// The folders that hold themes, those of the user first.
fn bases() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let shared = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let mut bases = vec![home.join(".icons"), data.join("icons"), data.join("flatpak/exports/share/icons")];
    let known = ["/usr/local/share", "/usr/share", "/var/lib/flatpak/exports/share"];
    bases.extend(shared.split(':').filter(|path| path.starts_with('/')).chain(known).map(|path| Path::new(path).join("icons")));
    let mut seen = HashSet::new();
    bases.retain(|base| base.is_dir() && seen.insert(base.clone()));
    bases
}

/// The theme in use. The ones it builds on come from its own index.
fn themes() -> Vec<String> {
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|name| name.contains("KDE"));
    let name = if kde {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let text = fs::read_to_string(home.join(".config/kdeglobals")).unwrap_or_default();
        read_section(&text, "Icons").get("Theme").map(|name| name.to_string())
    } else {
        let mut command = Command::new("gsettings");
        run(command.args(["get", "org.gnome.desktop.interface", "icon-theme"])).ok()
    };
    let name = name.unwrap_or_default().trim().trim_matches('\'').to_string();
    if name.is_empty() || name.contains('/') { Vec::new() } else { vec![name] }
}

fn read_section<'a>(text: &'a str, name: &str) -> HashMap<&'a str, &'a str> {
    text.lines()
        .map(str::trim)
        .skip_while(|line| line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) != Some(name))
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect()
}

/// A folder of a theme, and how large its icons are. None means that they fit any size.
struct Folder {
    path: String,
    size: Option<u32>,
}

/// The folders of a theme that hold the icons of apps, and the themes it builds on.
fn read_theme(text: &str) -> (Vec<Folder>, Vec<String>) {
    let main = read_section(text, "Icon Theme");
    let list = |key: &str| main.get(key).into_iter().flat_map(|list| list.split(',')).map(str::trim);
    // One walk through the file, since some themes have hundreds of parts.
    let mut parts: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    let mut part = "";
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            part = name;
        } else if let Some((key, value)) = line.split_once('=') {
            parts.entry(part).or_default().insert(key.trim(), value.trim());
        }
    }
    let folders = list("Directories")
        .chain(list("ScaledDirectories"))
        .filter(|path| !path.is_empty() && !path.contains(".."))
        .filter_map(|path| {
            let part = parts.get(path)?;
            let apps = match part.get("Context") {
                Some(context) => context.eq_ignore_ascii_case("applications"),
                None => path.contains("apps"),
            };
            let number = |key: &str| part.get(key).and_then(|text| text.parse::<u32>().ok());
            let size = number("Size")? * number("Scale").unwrap_or(1);
            let any = part.get("Type").is_some_and(|kind| kind.eq_ignore_ascii_case("scalable"));
            apps.then(|| Folder { path: path.into(), size: (!any).then_some(size) })
        })
        .collect();
    (folders, list("Inherits").filter(|name| !name.is_empty() && !name.contains('/')).map(str::to_string).collect())
}

/// The files for each name, best first: the theme in use, then what it builds on, then the
/// icons that the apps bring themselves. Within one, the size that needs the least scaling.
fn search(bases: &[PathBuf], themes: &[String], wanted: &HashSet<&str>, side: u32) -> HashMap<String, Vec<PathBuf>> {
    let mut found: HashMap<String, Vec<(usize, u32, PathBuf)>> = HashMap::new();
    let mut themes = themes.to_vec();
    let mut at = 0;
    loop {
        if at == themes.len() {
            // Every theme ends there, whether it says so or not.
            if themes.iter().any(|name| name == "hicolor") {
                break;
            }
            themes.push("hicolor".into());
        }
        let theme = themes[at].clone();
        let index = bases.iter().find_map(|base| fs::read_to_string(base.join(&theme).join("index.theme")).ok());
        let (folders, parents) = index.as_deref().map(read_theme).unwrap_or_default();
        for parent in parents {
            if parent != "hicolor" && !themes.contains(&parent) && themes.len() < 12 {
                themes.push(parent);
            }
        }
        for folder in &folders {
            for base in bases {
                look(&base.join(&theme).join(&folder.path), wanted, |name, svg, path| {
                    let off = match folder.size {
                        None => 0,
                        // Up looks worse than down, except for a drawing.
                        Some(size) if size < side && !svg => 1000 + side - size,
                        Some(size) => size.abs_diff(side),
                    };
                    found.entry(name).or_default().push((at, off, path));
                });
            }
        }
        at += 1;
    }
    for folder in ["/usr/share/pixmaps", "/usr/local/share/pixmaps"] {
        look(Path::new(folder), wanted, |name, _, path| found.entry(name).or_default().push((at, 0, path)));
    }
    found
        .into_iter()
        .map(|(name, mut files)| {
            files.sort();
            files.truncate(4);
            (name, files.into_iter().map(|(_, _, path)| path).collect())
        })
        .collect()
}

fn look(folder: &Path, wanted: &HashSet<&str>, mut found: impl FnMut(String, bool, PathBuf)) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let file = entry.file_name();
        let Some((name, end)) = file.to_str().and_then(|file| file.rsplit_once('.')) else {
            continue;
        };
        if matches!(end, "png" | "svg") && wanted.contains(name) {
            found(name.to_string(), end == "svg", entry.path());
        }
    }
}

/// The few functions of cairo and librsvg that turn a file into pixels.
struct Painter {
    create: unsafe extern "C" fn(c_int, c_int, c_int) -> *mut c_void,
    read_png: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    status: unsafe extern "C" fn(*mut c_void) -> c_int,
    width: unsafe extern "C" fn(*mut c_void) -> c_int,
    height: unsafe extern "C" fn(*mut c_void) -> c_int,
    stride: unsafe extern "C" fn(*mut c_void) -> c_int,
    data: unsafe extern "C" fn(*mut c_void) -> *mut u8,
    flush: unsafe extern "C" fn(*mut c_void),
    drop_surface: unsafe extern "C" fn(*mut c_void),
    pen: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    translate: unsafe extern "C" fn(*mut c_void, f64, f64),
    scale: unsafe extern "C" fn(*mut c_void, f64, f64),
    set_source: unsafe extern "C" fn(*mut c_void, *mut c_void, f64, f64),
    source: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    set_filter: unsafe extern "C" fn(*mut c_void, c_int),
    paint: unsafe extern "C" fn(*mut c_void),
    drop_pen: unsafe extern "C" fn(*mut c_void),
    drawing: Option<Drawing>,
}

struct Drawing {
    open: unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> *mut c_void,
    render: unsafe extern "C" fn(*mut c_void, *mut c_void, *const [f64; 4], *mut *mut c_void) -> c_int,
    unref: unsafe extern "C" fn(*mut c_void),
}

impl Painter {
    fn load() -> Option<Self> {
        let open = |name: &std::ffi::CStr| {
            // SAFETY: the name is NUL-terminated.
            let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
            (!handle.is_null()).then_some(handle)
        };
        let cairo = open(c"libcairo.so.2")?;
        // Looking a name up in a library also looks in the ones that it needs.
        let rsvg = open(c"librsvg-2.so.2");
        macro_rules! symbol {
            ($library:expr, $name:literal) => {{
                // SAFETY: the handle came from `dlopen`, the name is NUL-terminated, and the
                // type of each field is the declaration in the header of the library.
                unsafe {
                    let address = libc::dlsym($library, $name.as_ptr());
                    if address.is_null() {
                        return None;
                    }
                    std::mem::transmute(address)
                }
            }};
        }
        let drawing = || {
            let rsvg = rsvg?;
            Some(Drawing {
                open: symbol!(rsvg, c"rsvg_handle_new_from_file"),
                render: symbol!(rsvg, c"rsvg_handle_render_document"),
                unref: symbol!(rsvg, c"g_object_unref"),
            })
        };
        Some(Self {
            create: symbol!(cairo, c"cairo_image_surface_create"),
            read_png: symbol!(cairo, c"cairo_image_surface_create_from_png"),
            status: symbol!(cairo, c"cairo_surface_status"),
            width: symbol!(cairo, c"cairo_image_surface_get_width"),
            height: symbol!(cairo, c"cairo_image_surface_get_height"),
            stride: symbol!(cairo, c"cairo_image_surface_get_stride"),
            data: symbol!(cairo, c"cairo_image_surface_get_data"),
            flush: symbol!(cairo, c"cairo_surface_flush"),
            drop_surface: symbol!(cairo, c"cairo_surface_destroy"),
            pen: symbol!(cairo, c"cairo_create"),
            translate: symbol!(cairo, c"cairo_translate"),
            scale: symbol!(cairo, c"cairo_scale"),
            set_source: symbol!(cairo, c"cairo_set_source_surface"),
            source: symbol!(cairo, c"cairo_get_source"),
            set_filter: symbol!(cairo, c"cairo_pattern_set_filter"),
            paint: symbol!(cairo, c"cairo_paint"),
            drop_pen: symbol!(cairo, c"cairo_destroy"),
            drawing: drawing(),
        })
    }

    fn paint(&self, path: &Path, side: u32) -> Option<Picture> {
        // No icon is this large, and a pipe or a device would never end.
        if !fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() < 8 << 20) {
            return None;
        }
        let svg = path.extension().is_some_and(|end| end == "svg");
        let file = CString::new(path.as_os_str().as_bytes()).ok()?;
        let size = side as c_int;
        // SAFETY: what cairo and librsvg make is checked before use and released once, and the
        // pixels are read while the surface lives, within its own stride and height. A surface
        // that failed is still an object that cairo accepts everywhere.
        unsafe {
            const ARGB32: c_int = 0;
            const GOOD: c_int = 1;
            let surface = (self.create)(ARGB32, size, size);
            let pen = (self.pen)(surface);
            let done = if svg {
                self.drawing.as_ref().is_some_and(|drawing| {
                    let handle = (drawing.open)(file.as_ptr(), std::ptr::null_mut());
                    if handle.is_null() {
                        return false;
                    }
                    let room = [0.0, 0.0, f64::from(side), f64::from(side)];
                    let done = (drawing.render)(handle, pen, &room, std::ptr::null_mut()) != 0;
                    (drawing.unref)(handle);
                    done
                })
            } else {
                let image = (self.read_png)(file.as_ptr());
                let (w, h) = (f64::from((self.width)(image)), f64::from((self.height)(image)));
                let fine = (self.status)(image) == 0 && w > 0.0 && h > 0.0;
                if fine {
                    let part = f64::from(side) / w.max(h);
                    (self.translate)(pen, (f64::from(side) - w * part) / 2.0, (f64::from(side) - h * part) / 2.0);
                    (self.scale)(pen, part, part);
                    (self.set_source)(pen, image, 0.0, 0.0);
                    (self.set_filter)((self.source)(pen), GOOD);
                    (self.paint)(pen);
                }
                (self.drop_surface)(image);
                fine
            };
            (self.drop_pen)(pen);
            (self.flush)(surface);
            let data = (self.data)(surface);
            let picture = (done && !data.is_null() && (self.status)(surface) == 0).then(|| {
                let stride = (self.stride)(surface) as usize;
                let row = side as usize * 4;
                let mut pixels = Vec::with_capacity(row * side as usize);
                for y in 0..side as usize {
                    pixels.extend_from_slice(std::slice::from_raw_parts(data.add(y * stride), row));
                }
                restore(&mut pixels);
                Picture { side, pixels }
            });
            (self.drop_surface)(surface);
            picture
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_draws_icons() {
        let root = std::env::temp_dir().join(format!("strata-icons-{}", std::process::id()));
        let file = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let square = |color: &str| {
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="8" fill="{color}"/></svg>"#)
        };
        file("mine/index.theme", "[Icon Theme]\nInherits=base,mine\nDirectories=apps/48,places/48\n[apps/48]\nSize=48\nContext=Applications\n[places/48]\nSize=48\nContext=Places\n");
        file("base/index.theme", "[Icon Theme]\nDirectories=16/apps,any/apps\n[16/apps]\nSize=16\n[any/apps]\nSize=64\nType=Scalable\n");
        file("mine/apps/48/one.svg", &square("#ff0000"));
        file("mine/places/48/two.svg", &square("#00ff00"));
        file("base/any/apps/one.svg", &square("#0000ff"));
        file("base/16/apps/two.svg", &square("#00ff00"));
        file("base/any/apps/two.svg", &square("#0000ff"));
        file("base/any/apps/broken.svg", "not a drawing");
        let wanted = HashSet::from(["one", "two", "broken"]);
        let files = search(std::slice::from_ref(&root), &["mine".into()], &wanted, 32);
        assert_eq!(files["one"][0], root.join("mine/apps/48/one.svg"));
        assert_eq!(files["two"], [root.join("base/any/apps/two.svg"), root.join("base/16/apps/two.svg")]);
        // The rest needs the libraries, which a server may lack.
        if let Some(painter) = Painter::load().filter(|painter| painter.drawing.is_some()) {
            let picture = painter.paint(&files["one"][0], 32).unwrap();
            assert_eq!(picture.pixels.len(), 32 * 32 * 4);
            assert_eq!(picture.pixels[..4], [0, 0, 255, 255], "blue comes first");
            assert_eq!(picture.pixels[32 * 32 * 4 - 1], 0, "the lower half is empty");
            assert!(painter.paint(&files["broken"][0], 32).is_none());
            assert!(painter.paint(&root.join("gone.png"), 32).is_none());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn restores_colors() {
        let mut pixels = [64, 0, 128, 128, 9, 9, 9, 255, 0, 0, 0, 0];
        restore(&mut pixels);
        assert_eq!(pixels, [127, 0, 255, 128, 9, 9, 9, 255, 0, 0, 0, 0]);
    }
}

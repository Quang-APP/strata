//! The icons of installed apps, drawn by the libraries that each system already has.

#[cfg(target_os = "linux")]
#[path = "icons/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "icons/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "icons/windows.rs"]
mod platform;

use crate::apps::App;

/// A square picture, four bytes to a pixel: blue, green, red and opacity.
pub struct Picture {
    pub side: u32,
    pub pixels: Vec<u8>,
}

/// Knows where the icons of these apps are. Finding out takes a moment, so make it off the
/// thread that draws.
pub struct Icons(platform::Finder);

impl Icons {
    pub fn new(apps: &[App], side: u32) -> Self {
        Self(platform::Finder::new(apps, side.clamp(16, 256)))
    }

    pub fn load(&self, app: &App) -> Option<Picture> {
        // An icon that can't be seen is none.
        self.0.load(app).filter(|picture| picture.pixels.chunks_exact(4).any(|pixel| pixel[3] > 24))
    }
}

/// Pixels whose colors were multiplied by the opacity, as they were before that.
#[cfg(unix)]
fn restore(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        let opacity = u32::from(pixel[3]);
        if opacity > 0 && opacity < 255 {
            for part in &mut pixel[..3] {
                *part = (u32::from(*part) * 255 / opacity).min(255) as u8;
            }
        }
    }
}

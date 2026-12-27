//! Icons as Finder shows them.

use objc2::AnyThread as _;
use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSWorkspace};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use super::{Picture, restore};
use crate::apps::App;

pub struct Finder {
    side: u32,
}

impl Finder {
    pub fn new(_: &[App], side: u32) -> Self {
        Self { side }
    }

    pub fn load(&self, app: &App) -> Option<Picture> {
        let side = self.side as usize;
        let path = NSString::from_str(app.source.bundle.to_str()?);
        objc2::rc::autoreleasepool(|_| {
            let image = NSWorkspace::sharedWorkspace().iconForFile(&path);
            // SAFETY: AppKit makes room for the pixels itself, as many as asked for here, and
            // both the picture and its context outlive the drawing. Each thread has a current
            // context of its own.
            unsafe {
                let bitmap = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                    NSBitmapImageRep::alloc(),
                    std::ptr::null_mut(),
                    side as isize,
                    side as isize,
                    8,
                    4,
                    true,
                    false,
                    NSDeviceRGBColorSpace,
                    (side * 4) as isize,
                    32,
                )?;
                let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
                NSGraphicsContext::saveGraphicsState_class();
                NSGraphicsContext::setCurrentContext(Some(&context));
                let whole = NSSize::new(side as f64, side as f64);
                image.drawInRect(NSRect::new(NSPoint::new(0.0, 0.0), whole));
                context.flushGraphics();
                NSGraphicsContext::restoreGraphicsState_class();
                let data = bitmap.bitmapData();
                if data.is_null() {
                    return None;
                }
                let mut pixels = std::slice::from_raw_parts(data, side * side * 4).to_vec();
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                restore(&mut pixels);
                Some(Picture { side: side as u32, pixels })
            }
        })
    }
}

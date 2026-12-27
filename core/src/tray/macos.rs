//! An item in the menu bar.

use std::{cell::RefCell, io, process::Command, ptr::NonNull};

use block2::RcBlock;
use objc2::{
    AnyThread as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage, NSMenu,
    NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSSize, NSString, NSTimer};

use super::{Alert, STEP, Watch, icon, open_window, switch_off};
use crate::background::detach;

struct Tray {
    watch: RefCell<Watch>,
    item: Retained<NSStatusItem>,
    figures: [Retained<NSMenuItem>; 3],
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct Target;

    impl Target {
        #[unsafe(method(openStrata:))]
        fn open(&self, _sender: Option<&AnyObject>) {
            open_window();
        }

        #[unsafe(method(removeIcon:))]
        fn remove(&self, _sender: Option<&AnyObject>) {
            switch_off();
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }

    unsafe impl NSObjectProtocol for Target {}
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: the plain `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

pub fn run(mut watch: Watch) -> io::Result<()> {
    let mtm = MainThreadMarker::new().ok_or_else(|| io::Error::other("Not on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    // No icon in the Dock.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    watch.step().unwrap_or_default().iter().for_each(notify);

    let target = Target::new(mtm);
    let menu = NSMenu::new(mtm);
    let add = |title: &str, action, enabled: bool| {
        // SAFETY: the target has these methods, and lives as long as the app.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                action,
                &NSString::from_str(""),
            )
        };
        if action.is_some() {
            // SAFETY: as above.
            unsafe { item.setTarget(Some(&target)) };
        }
        item.setEnabled(enabled);
        menu.addItem(&item);
        item
    };
    menu.setAutoenablesItems(false);
    add("Open Strata", Some(sel!(openStrata:)), true);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let figures = watch.now.lines().map(|line| add(&line, None, false));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Remove this icon", Some(sel!(removeIcon:)), true);

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    item.setMenu(Some(&menu));
    let tray = Tray { watch: RefCell::new(watch), item, figures };
    tray.draw(mtm);
    let tick = RcBlock::new(move |_: NonNull<NSTimer>| {
        // The step may take a while when it looks for the busiest app, never longer than a second.
        let Ok(mut watch) = tray.watch.try_borrow_mut() else {
            return;
        };
        let alerts = watch.step();
        drop(watch);
        match alerts {
            Some(alerts) => {
                tray.draw(mtm);
                alerts.iter().for_each(notify);
            }
            None => NSApplication::sharedApplication(mtm).terminate(None),
        }
    });
    // SAFETY: the timer fires on this thread, where the block may run.
    let _timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(STEP.as_secs_f64(), true, &tick) };
    app.run();
    Ok(())
}

impl Tray {
    fn draw(&self, mtm: MainThreadMarker) {
        let watch = self.watch.borrow();
        let lines = watch.now.lines();
        for (item, line) in self.figures.iter().zip(&lines) {
            item.setTitle(&NSString::from_str(line));
        }
        if let Some(button) = self.item.button(mtm) {
            button.setImage(picture(watch.now.cpu, watch.now.memory_share()).as_deref());
            button.setToolTip(Some(&NSString::from_str(&lines.join("\n"))));
        }
    }
}

fn picture(cpu: f32, memory: f32) -> Option<Retained<NSImage>> {
    // Twice the size it is shown at, for sharp screens.
    const SIZE: usize = 36;
    // SAFETY: with no planes given, the picture makes room for the rows itself. Each pixel has
    // four bytes, and the color space is a constant of AppKit.
    unsafe {
        let bitmap = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            SIZE as isize,
            SIZE as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (SIZE * 4) as isize,
            32,
        )?;
        let room = std::slice::from_raw_parts_mut(bitmap.bitmapData(), SIZE * SIZE * 4);
        for (to, [alpha, red, green, blue]) in room.chunks_exact_mut(4).zip(icon(SIZE, cpu, memory)) {
            // The colors are already multiplied by the opacity here.
            let part = |color: u8| (u16::from(color) * u16::from(alpha) / 255) as u8;
            to.copy_from_slice(&[part(red), part(green), part(blue), alpha]);
        }
        let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(18.0, 18.0));
        image.addRepresentation(&bitmap);
        Some(image)
    }
}

/// Through AppleScript, which needs no permission of its own.
fn notify(alert: &Alert) {
    let mut command = Command::new("/usr/bin/osascript");
    // The texts are arguments and not part of the script, so nothing in them can run.
    command.args([
        "-e",
        "on run argv",
        "-e",
        "display notification (item 2 of argv) with title (item 1 of argv)",
        "-e",
        "end run",
        &alert.title,
        &alert.text,
    ]);
    detach(&mut command);
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

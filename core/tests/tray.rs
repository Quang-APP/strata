//! The tray icon against a made-up panel. Needs a message bus of its own:
//! `dbus-run-session -- cargo test -p strata-core --test tray`
#![cfg(target_os = "linux")]

use std::{fs, time::{Duration, Instant}};

use strata_core::{
    dbus::{Bus, Kind, Message, Value},
    state::Settings,
    tray,
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";

/// Answers what comes in until `wanted` does.
fn wait_for(bus: &mut Bus, wanted: &str, seconds: u64) -> Message {
    let until = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < until {
        let Some(message) = bus.next(Duration::from_millis(200)).unwrap() else {
            continue;
        };
        if message.kind == Kind::Call {
            let answer = if message.member == "Notify" { vec![Value::U32(1)] } else { vec![] };
            bus.answer(&message, Some(&answer)).unwrap();
        }
        if message.member == wanted {
            return message;
        }
    }
    panic!("no {wanted}");
}

#[test]
fn shows_up_answers_and_leaves() {
    let Ok(mut bus) = Bus::session() else {
        eprintln!("skipped: no message bus");
        return;
    };
    const DBUS: &str = "org.freedesktop.DBus";
    for name in [WATCHER, NOTIFICATIONS] {
        let answer = bus
            .call(DBUS, "/org/freedesktop/DBus", DBUS, "RequestName", &[Value::text(name), Value::U32(4)])
            .unwrap();
        if answer != [Value::U32(1)] {
            eprintln!("skipped: a real desktop is running here");
            return;
        }
    }
    let base = std::env::temp_dir().join(format!("strata-tray-{}", std::process::id()));
    // SAFETY: the only test of this file, and no other thread runs yet.
    unsafe {
        std::env::set_var("STRATA_STATE", base.join("state"));
        std::env::set_var("XDG_CONFIG_HOME", base.join("config"));
    }
    let entry = base.join("config/autostart/strata-tray.desktop");
    fs::create_dir_all(entry.parent().unwrap()).unwrap();
    fs::write(&entry, "[Desktop Entry]\n").unwrap();
    // Half of a disk free counts as nearly full here, so an alert is due if this one is fuller.
    Settings::update(|settings| { settings.tray=true; settings.below=Some(50); Ok(()) }).unwrap();
    let home = strata_core::vitals::disk(&std::path::PathBuf::from(std::env::var("HOME").unwrap()));
    let low = home.free < home.total / 2;

    let icon = std::thread::spawn(tray::run);
    let register = wait_for(&mut bus, "RegisterStatusNotifierItem", 5);
    let item = register.sender.clone();
    assert_eq!(register.body[0].as_str(), Some("/StatusNotifierItem"));
    assert!(tray::is_running());
    assert_eq!(tray::run(), Ok(()), "a second icon steps back at once");
    if low {
        let alert = wait_for(&mut bus, "Notify", 6);
        assert!(alert.body[3].as_str().unwrap().contains("left on the disk"), "{alert:?}");
    }

    const ITEM: &str = "org.kde.StatusNotifierItem";
    const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
    let all = bus.call(&item, "/StatusNotifierItem", PROPERTIES, "GetAll", &[Value::text(ITEM)]).unwrap();
    assert_eq!(all[0].get("Title").and_then(Value::as_str), Some("Strata"));
    let picture = &all[0].get("IconPixmap").unwrap().items()[0];
    assert_eq!(picture.items()[2].items().len(), 22 * 22 * 4);
    let tip = &all[0].get("ToolTip").unwrap().items()[3];
    assert!(tip.as_str().unwrap().starts_with("CPU  "), "{tip:?}");

    const MENU: &str = "com.canonical.dbusmenu";
    let ask = [Value::I32(0), Value::I32(-1), Value::Array("s".into(), vec![])];
    let layout = bus.call(&item, "/MenuBar", MENU, "GetLayout", &ask).unwrap();
    let rows = layout[1].items()[2].items();
    let labels: Vec<_> =
        rows.iter().filter_map(|row| row.inner().items()[1].get("label")?.as_str().map(str::to_string)).collect();
    assert_eq!(labels.first().map(String::as_str), Some("Open Strata"));
    assert!(labels.iter().any(|label| label.starts_with("Memory  ")), "{labels:?}");

    // The panel starts anew, and the icon comes back.
    bus.call(DBUS, "/org/freedesktop/DBus", DBUS, "ReleaseName", &[Value::text(WATCHER)]).unwrap();
    bus.call(DBUS, "/org/freedesktop/DBus", DBUS, "RequestName", &[Value::text(WATCHER), Value::U32(4)]).unwrap();
    wait_for(&mut bus, "RegisterStatusNotifierItem", 5);

    let quit = [Value::I32(7), Value::text("clicked"), Value::I32(0).variant(), Value::U32(0)];
    bus.call(&item, "/MenuBar", MENU, "Event", &quit).unwrap();
    assert_eq!(icon.join().unwrap(), Ok(()));
    assert!(!Settings::load().tray, "it stays off");
    assert!(!entry.exists(), "and doesn't start at the next login");
    fs::remove_dir_all(&base).unwrap();
}

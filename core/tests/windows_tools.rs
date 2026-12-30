//! The parts of the Tools screen that change something on Windows, on throwaway entries.
//! They only touch keys and processes that the tests make.
#![cfg(windows)]

use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use strata_core::{
    apps, background::{self, Job}, end, icons::Icons, startup, vitals::Sampler,
};
use windows_registry::CURRENT_USER;

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

#[test]
fn runs_an_uninstaller_and_waits() {
    let id = format!("StrataTest{}", std::process::id());
    let key = format!(r"{UNINSTALL}\{id}");
    let make = |command: &str| {
        let entry = CURRENT_USER.create(&key).unwrap();
        entry.set_string("DisplayName", "Strata Test App 3.1").unwrap();
        entry.set_string("DisplayVersion", "3.1").unwrap();
        entry.set_string("Publisher", "Nobody").unwrap();
        entry.set_u32("EstimatedSize", 2048).unwrap();
        entry.set_string("UninstallString", command).unwrap();
    };
    let system = std::env::var("SystemRoot").unwrap();
    let find = || apps::list().into_iter().find(|app| app.name == "Strata Test App 3.1");

    make(r"C:\Program Files\Not There\unins.exe");
    let app = find().unwrap();
    assert_eq!((app.size, app.note.as_str()), (Some(2048 * 1024), "Nobody, 3.1"));
    assert!(apps::platform::plan(&app).refused.is_some());

    // One that does nothing leaves the app in the list, and that is what counts.
    make(&format!(r#""{system}\System32\cmd.exe" /c exit"#));
    let app = find().unwrap();
    assert!(apps::platform::plan(&app).refused.is_none());
    assert_eq!(apps::uninstall(&app), Err("It is still installed".into()));

    make(&format!(r#""{system}\System32\reg.exe" delete "HKCU\{key}" /f"#));
    assert_eq!(apps::uninstall(&find().unwrap()), Ok(()));
    assert!(find().is_none());
}

#[test]
fn draws_the_icon_of_an_app() {
    let id = format!("StrataIcon{}", std::process::id());
    let key = format!(r"{UNINSTALL}\{id}");
    let system = std::env::var("SystemRoot").unwrap();
    let draw = |icon: &str| {
        let entry = CURRENT_USER.create(&key).unwrap();
        entry.set_string("DisplayName", &id).unwrap();
        entry.set_string("UninstallString", "nothing.exe").unwrap();
        entry.set_string("DisplayIcon", icon).unwrap();
        let app = apps::list().into_iter().find(|app| app.name == id).unwrap();
        Icons::new(std::slice::from_ref(&app), 48).load(&app)
    };
    // The icon of this very program would do too, but tests have none.
    for icon in [format!(r"{system}\notepad.exe"), format!(r#""{system}\notepad.exe",0"#), r"%SystemRoot%\notepad.exe,0".into()] {
        let picture = draw(&icon).unwrap_or_else(|| panic!("nothing in {icon}"));
        assert_eq!((picture.side, picture.pixels.len()), (48, 48 * 48 * 4));
        let clear = picture.pixels.chunks_exact(4).filter(|pixel| pixel[3] == 0).count();
        assert!((1..48 * 48).contains(&clear), "a shape, and nothing around it");
    }
    assert!(draw(r"C:\nowhere\thing.exe").is_none());
    assert!(draw(r"\\server\share\thing.exe").is_none());
    CURRENT_USER.remove_tree(&key).unwrap();
}

#[test]
fn switches_startup_apps() {
    let name = format!("StrataTest{}", std::process::id());
    let run = CURRENT_USER.create(RUN).unwrap();
    run.set_string(&name, r"C:\nowhere\thing.exe").unwrap();
    let find = || startup::list().into_iter().find(|entry| entry.name == name).unwrap();
    assert!(find().on);
    startup::set(&find(), false).unwrap();
    assert!(!find().on);
    assert!(run.get_string(&name).is_ok(), "the entry itself stays");
    startup::set(&find(), true).unwrap();
    assert!(find().on);
    run.remove_value(&name).unwrap();
}

#[test]
fn ends_the_right_process() {
    let mut child =
        Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
    let mut sibling=Command::new("ping").args(["-n","60","127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let find = || {
        Sampler::new()
            .sample()
            .processes
            .into_iter()
            .find(|process| process.members.iter().any(|member| member.pid == child.id()))
    };
    let process = find().unwrap();
    // Two equal executable names are never grouped into one destructive action.
    assert_eq!(process.members.len(),1);
    assert_eq!(process.members[0].pid,child.id());
    assert_ne!(process.members[0].pid,sibling.id());
    assert_eq!(end::refusal(&process), None);
    assert!(end::end(&process, false).unwrap_err().contains("no window"));

    // The same number, but another start: a different process by now.
    let mut other = process.clone();
    other.members[0].started += 1;
    assert_eq!(end::refusal(&other), Some("It belongs to the system"));
    assert!(end::end(&other, true).is_err());
    assert_eq!(end::still_running(&process), 1);

    end::end(&process, true).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(end::still_running(&process), 0);
    assert!(sibling.try_wait().unwrap().is_none(),"same-name sibling survived");
    sibling.kill().unwrap();
    let _=sibling.wait();

    let me = Sampler::new().sample().processes.into_iter().find(|process| {
        process.members.iter().any(|member| member.pid == std::process::id())
    });
    assert_eq!(end::refusal(&me.unwrap()), Some("This is Strata"));
}

#[test]
fn registers_jobs_and_takes_them_away() {
    let state = std::env::temp_dir().join(format!("strata-jobs-{}", std::process::id()));
    // SAFETY: no other test here reads it.
    unsafe { std::env::set_var("STRATA_STATE", &state) };
    background::set(Job::Tray, true).unwrap();
    let run = CURRENT_USER.create(RUN).unwrap();
    assert!(run.get_string("Strata").unwrap().ends_with("\" --tray"));
    assert!(startup::list().iter().all(|entry| entry.name != "Strata"), "it has its own switch");
    background::set(Job::Tray, false).unwrap();
    assert!(run.get_string("Strata").is_err());

    // Scheduled cleanup is unavailable on Windows. Task-action ownership
    // parsing is tested without creating an unrelated scheduled cleanup.
    assert!(!strata_core::autopilot::supports_scheduling());
    let _ = std::fs::remove_dir_all(&state);
}

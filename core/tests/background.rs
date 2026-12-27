//! The jobs registered with systemd, with a stand-in for `systemctl` that only writes down what
//! it was told.
#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::PermissionsExt as _, process::Command};

use strata_core::background::{self, Job};

#[test]
fn registers_and_leaves_nothing_behind() {
    let base = std::env::temp_dir().join(format!("strata-jobs-{}", std::process::id()));
    let (tools, config) = (base.join("bin"), base.join("config"));
    fs::create_dir_all(&tools).unwrap();
    let told = base.join("told");
    let tool = tools.join("systemctl");
    fs::write(&tool, format!("#!/bin/sh\necho \"$@\" >> '{}'\n[ ! -e '{}' ]\n", told.display(), base.join("fail").display())).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var("PATH").unwrap_or_default();
    // SAFETY: the only test of this file, and no other thread runs yet.
    unsafe {
        std::env::set_var("PATH", format!("{}:{path}", tools.display()));
        std::env::set_var("XDG_CONFIG_HOME", &config);
    }
    let units = config.join("systemd/user");
    background::set(Job::Tidy, true).unwrap();
    background::set(Job::Tray, true).unwrap();
    assert!(fs::read_to_string(&told).unwrap().contains("--user enable --now strata-tidy.timer"));
    // systemd's own check, where it is installed.
    if let Ok(output) = Command::new("systemd-analyze")
        .args(["verify", "--user"])
        .args([units.join("strata-tidy.service"), units.join("strata-tidy.timer")])
        .env("XDG_RUNTIME_DIR", &base)
        .output()
    {
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        let about_us: Vec<&str> = said.lines().filter(|line| line.contains("strata-tidy")).collect();
        assert!(about_us.is_empty(), "{about_us:?}");
    }
    fs::write(&told, "").unwrap();
    background::refresh(Job::Tidy).unwrap();
    assert_eq!(fs::read_to_string(&told).unwrap(), "", "it is in place, so nothing is done");

    background::set(Job::Tidy, false).unwrap();
    background::set(Job::Tray, false).unwrap();
    assert!(fs::read_to_string(&told).unwrap().contains("disable --now strata-tidy.timer"));
    assert_eq!(fs::read_dir(&units).unwrap().count(), 0);
    assert_eq!(fs::read_dir(config.join("autostart")).unwrap().count(), 0);
    background::set(Job::Tidy, false).unwrap();

    // When systemd says no, no half of a schedule stays.
    fs::write(base.join("fail"), "").unwrap();
    assert!(background::set(Job::Tidy, true).is_err());
    assert_eq!(fs::read_dir(&units).unwrap().count(), 0);
    fs::remove_dir_all(&base).unwrap();
}

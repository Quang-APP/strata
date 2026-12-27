//! A systemd timer of the user, and an entry in the desktop's autostart folder.

use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};

use super::{Job, remove_file, run, write};

const UNIT: &str = "strata-tidy";

fn config() -> io::Result<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))
        .ok_or_else(|| io::Error::other("There is no home folder"))
}

fn unit(ending: &str) -> io::Result<PathBuf> {
    Ok(config()?.join("systemd/user").join(format!("{UNIT}.{ending}")))
}

fn autostart() -> io::Result<PathBuf> {
    Ok(config()?.join("autostart/strata-tray.desktop"))
}

fn text(program: &Path) -> io::Result<&str> {
    program
        .to_str()
        .filter(|path| !path.contains(['\n', '\r']))
        .ok_or_else(|| io::Error::other("Strata is in a folder whose name isn't readable text"))
}

pub fn service(program: &str) -> String {
    // systemd reads % as a placeholder and $ as a variable.
    let program = program.replace('\\', r"\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$");
    format!(
        "[Unit]\nDescription=Strata scheduled cleanup\n\n[Service]\nType=oneshot\n\
         ExecStart=\"{program}\" --tidy\nNice=19\nIOSchedulingClass=idle\n"
    )
}

const TIMER: &str = "[Unit]\nDescription=Strata looks once an hour whether a cleanup is due\n\n\
    [Timer]\nOnCalendar=hourly\nRandomizedDelaySec=10m\nPersistent=true\n\n\
    [Install]\nWantedBy=timers.target\n";

pub fn desktop_entry(program: &str) -> String {
    // Quoting rules of the Desktop Entry Specification, where the string itself is escaped too.
    let mut quoted = String::new();
    for c in program.chars() {
        match c {
            '"' | '`' | '$' => quoted.extend(['\\', '\\', c]),
            '\\' => quoted.push_str(r"\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Strata tray icon\nIcon=strata\n\
         Exec=\"{quoted}\" --tray\nX-GNOME-Autostart-Delay=5\nNoDisplay=true\n"
    )
}

fn systemctl(arguments: &[&str]) -> io::Result<()> {
    run(Command::new("systemctl").arg("--user").args(arguments))
        .map(drop)
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::other("Schedules need systemd, which isn't here"),
            _ => error,
        })
}

pub fn install(job: Job, program: &Path) -> io::Result<()> {
    let program = text(program)?;
    match job {
        Job::Tidy => {
            write(&unit("service")?, &service(program))?;
            write(&unit("timer")?, TIMER)?;
            let started = systemctl(&["daemon-reload"])
                .and_then(|()| systemctl(&["enable", "--now", &format!("{UNIT}.timer")]));
            if started.is_err() {
                let _ = remove(job);
            }
            started
        }
        Job::Tray => write(&autostart()?, &desktop_entry(program)),
    }
}

pub fn remove(job: Job) -> io::Result<()> {
    match job {
        Job::Tidy => {
            if unit("timer")?.exists() {
                let _ = systemctl(&["disable", "--now", &format!("{UNIT}.timer")]);
            }
            remove_file(&unit("timer")?)?;
            remove_file(&unit("service")?)?;
            let _ = systemctl(&["daemon-reload"]);
            Ok(())
        }
        Job::Tray => remove_file(&autostart()?),
    }
}

pub fn is_installed(job: Job, program: &Path) -> bool {
    let same = |path: io::Result<PathBuf>, wanted: String| {
        path.is_ok_and(|path| std::fs::read_to_string(path).is_ok_and(|text| text == wanted))
    };
    let Ok(program) = text(program) else {
        return false;
    };
    match job {
        Job::Tidy => same(unit("service"), service(program)) && unit("timer").is_ok_and(|path| path.exists()),
        Job::Tray => same(autostart(), desktop_entry(program)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_paths_are_quoted() {
        let path = r#"/home/q/my apps/100% "s$x"/strata"#;
        assert!(service(path).contains(r#"ExecStart="/home/q/my apps/100%% \"s$$x\"/strata" --tidy"#));
        assert!(desktop_entry(path).contains(r#"Exec="/home/q/my apps/100%% \\"s\\$x\\"/strata" --tray"#));
        assert!(text(Path::new("/a\nExecStart=/bin/sh")).is_err());
    }
}

//! Launch agents. Apps under "Open at Login" are only in System Settings, since macOS lets no
//! other program list them.

use std::{fs, path::{Path, PathBuf}, process::Command};

use super::Entry;
use crate::{background::run, plist};

#[derive(Clone, PartialEq, Debug)]
pub struct Source {
    label: String,
}

fn domain() -> String {
    // SAFETY: getuid has no preconditions.
    format!("gui/{}", unsafe { libc::getuid() })
}

pub fn list() -> Vec<Entry> {
    let disabled = run(Command::new("/bin/launchctl").arg("print-disabled").arg(domain())).unwrap_or_default();
    let mut folders = vec![PathBuf::from("/Library/LaunchAgents")];
    if let Some(home) = std::env::var_os("HOME") {
        folders.push(PathBuf::from(home).join("Library/LaunchAgents"));
    }
    let mut entries = Vec::new();
    for file in folders.iter().flat_map(|folder| fs::read_dir(folder).into_iter().flatten().flatten()) {
        let path = file.path();
        if path.extension().is_none_or(|end| end != "plist") {
            continue;
        }
        let Some(agent) = fs::read(&path).ok().and_then(|bytes| plist::read(&bytes)) else {
            continue;
        };
        let Some(label) = plist::text(&agent, "Label").filter(|label| !label.starts_with("app.strata.")) else {
            continue;
        };
        let program = plist::text(&agent, "Program").or_else(|| plist::first(&agent, "ProgramArguments"));
        let program = program.unwrap_or_default();
        entries.push(Entry {
            name: name(&label, &program),
            note: label.clone(),
            on: !is_disabled(&disabled, &label),
            locked: None,
            source: Source { label },
        });
    }
    entries
}

/// Lines read `"com.example.agent" => disabled`, and `=> true` before macOS 13.
fn is_disabled(text: &str, label: &str) -> bool {
    let quoted = format!("\"{label}\"");
    text.lines()
        .filter_map(|line| line.trim().split_once(" => "))
        .any(|(name, state)| name == quoted && (state == "disabled" || state == "true"))
}

fn name(label: &str, program: &str) -> String {
    let app = crate::vitals::app_of(program);
    if program.contains(".app/") {
        return app;
    }
    let short = label.rsplit('.').next().unwrap_or(label);
    if short.len() > 2 { short.into() } else { Path::new(program).file_name().map_or(label.into(), |name| name.to_string_lossy().into_owned()) }
}

pub fn set(source: &Source, on: bool) -> Result<(), String> {
    let service = format!("{}/{}", domain(), source.label);
    run(Command::new("/bin/launchctl").args([if on { "enable" } else { "disable" }, &service]))
        .map(drop)
        .map_err(|error| error.to_string())
}

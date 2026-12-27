//! Launch agents of the user, which `launchd` starts.

use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};

use super::{Job, remove_file, run, write, xml};

fn label(job: Job) -> &'static str {
    match job {
        Job::Tidy => "app.strata.tidy",
        Job::Tray => "app.strata.tray",
    }
}

fn agent(job: Job) -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("There is no home folder"))?;
    Ok(PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("{}.plist", label(job))))
}

fn domain() -> String {
    // SAFETY: getuid has no preconditions.
    format!("gui/{}", unsafe { libc::getuid() })
}

fn plist(job: Job, program: &str) -> String {
    let when = match job {
        Job::Tidy => {
            "<key>StartInterval</key><integer>3600</integer>\n\
             <key>ProcessType</key><string>Background</string>\n\
             <key>LowPriorityIO</key><true/>"
        }
        Job::Tray => {
            "<key>RunAtLoad</key><true/>\n\
             <key>LimitLoadToSessionType</key><string>Aqua</string>"
        }
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\"><dict>\n\
         <key>Label</key><string>{}</string>\n\
         <key>ProgramArguments</key><array><string>{}</string><string>{}</string></array>\n\
         {when}\n</dict></plist>\n",
        label(job),
        xml(program),
        job.argument()
    )
}

fn text(program: &Path) -> io::Result<&str> {
    program
        .to_str()
        .ok_or_else(|| io::Error::other("Strata is in a folder whose name isn't readable text"))
}

pub fn install(job: Job, program: &Path) -> io::Result<()> {
    let program = text(program)?;
    // macOS runs a freshly downloaded app from a copy that is gone later.
    if program.contains("/AppTranslocation/") {
        return Err(io::Error::other("Move Strata to the Applications folder first"));
    }
    let path = agent(job)?;
    let known = path.exists();
    write(&path, &plist(job, program))?;
    if job == Job::Tray {
        // It starts at the next login. Strata starts this one itself.
        return Ok(());
    }
    if known {
        let _ = run(Command::new("/bin/launchctl").args(["bootout", &format!("{}/{}", domain(), label(job))]));
    }
    run(Command::new("/bin/launchctl").arg("bootstrap").arg(domain()).arg(&path))
        .map(drop)
        .inspect_err(|_| {
            let _ = remove_file(&path);
        })
}

pub fn remove(job: Job) -> io::Result<()> {
    let path = agent(job)?;
    if job == Job::Tidy && path.exists() {
        let _ = run(Command::new("/bin/launchctl").args(["bootout", &format!("{}/{}", domain(), label(job))]));
    }
    remove_file(&path)
}

pub fn is_installed(job: Job, program: &Path) -> bool {
    let Ok(program) = text(program) else {
        return false;
    };
    agent(job).is_ok_and(|path| {
        std::fs::read_to_string(path).is_ok_and(|text| text == plist(job, program))
    })
}

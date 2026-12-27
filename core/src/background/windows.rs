//! A task of the Task Scheduler, and an entry in the user's `Run` key.

use std::{io, path::Path, process::Command};

use super::{Job, run, xml};

const TASK: &str = "Strata cleanup";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const ENTRY: &str = "Strata";

fn scheduler() -> Command {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Command::new(Path::new(&system).join(r"System32\schtasks.exe"))
}

fn text(program: &Path) -> io::Result<&str> {
    program
        .to_str()
        .ok_or_else(|| io::Error::other("Strata is in a folder whose name isn't readable text"))
}

fn user() -> String {
    let get = |key| std::env::var(key).unwrap_or_default();
    format!("{}\\{}", get("USERDOMAIN"), get("USERNAME"))
}

pub fn task(program: &str, user: &str) -> String {
    let (program, user) = (xml(program), xml(user));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
         <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\
         <RegistrationInfo><Description>Strata looks once an hour whether a cleanup is due.\
         </Description></RegistrationInfo>\
         <Triggers><TimeTrigger><Repetition><Interval>PT1H</Interval>\
         <StopAtDurationEnd>false</StopAtDurationEnd></Repetition>\
         <StartBoundary>2025-01-01T00:07:00</StartBoundary><Enabled>true</Enabled></TimeTrigger>\
         </Triggers>\
         <Principals><Principal id=\"Author\"><UserId>{user}</UserId>\
         <LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal>\
         </Principals>\
         <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\
         <DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>\
         <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\
         <StartWhenAvailable>true</StartWhenAvailable>\
         <ExecutionTimeLimit>PT1H</ExecutionTimeLimit><Priority>8</Priority></Settings>\
         <Actions Context=\"Author\"><Exec><Command>{program}</Command>\
         <Arguments>--tidy</Arguments></Exec></Actions></Task>\r\n"
    )
}

pub fn install(job: Job, program: &Path) -> io::Result<()> {
    let program = text(program)?;
    match job {
        Job::Tidy => {
            let mut bytes = vec![0xff, 0xfe];
            bytes.extend(task(program, &user()).encode_utf16().flat_map(u16::to_le_bytes));
            let draft = std::env::temp_dir().join(format!("strata-task-{}.xml", std::process::id()));
            std::fs::write(&draft, bytes)?;
            let made = run(scheduler().args(["/Create", "/F", "/TN", TASK, "/XML"]).arg(&draft));
            let _ = std::fs::remove_file(&draft);
            made?;
            // Remembered, to notice when Strata has moved.
            crate::state::save("scheduled", program)
        }
        Job::Tray => windows_registry::CURRENT_USER
            .create(RUN)
            .and_then(|key| key.set_string(ENTRY, format!("\"{program}\" --tray")))
            .map_err(io::Error::other),
    }
}

pub fn remove(job: Job) -> io::Result<()> {
    match job {
        Job::Tidy => {
            let known = run(scheduler().args(["/Query", "/TN", TASK])).is_ok();
            if known {
                run(scheduler().args(["/Delete", "/F", "/TN", TASK]))?;
            }
            if let Some(folder) = crate::state::folder() {
                let _ = std::fs::remove_file(folder.join("scheduled"));
            }
            Ok(())
        }
        Job::Tray => {
            let key = windows_registry::CURRENT_USER.create(RUN).map_err(io::Error::other)?;
            if key.get_string(ENTRY).is_ok() {
                key.remove_value(ENTRY).map_err(io::Error::other)?;
            }
            Ok(())
        }
    }
}

pub fn is_installed(job: Job, program: &Path) -> bool {
    let Ok(program) = text(program) else {
        return false;
    };
    match job {
        Job::Tidy => crate::state::folder()
            .and_then(|folder| std::fs::read_to_string(folder.join("scheduled")).ok())
            .is_some_and(|path| path == program),
        Job::Tray => windows_registry::CURRENT_USER
            .open(RUN)
            .and_then(|key| key.get_string(ENTRY))
            .is_ok_and(|command| command == format!("\"{program}\" --tray")),
    }
}

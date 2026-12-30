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

/// The Task Scheduler name is shared across users. A settings marker and
/// the actual action must both match before removing anything by that name.
fn task_action_matches(xml_text:&str,program:&str)->bool{
    fn only_tag<'a>(text:&'a str,tag:&str)->Option<&'a str>{
        let open=format!("<{tag}>");let close=format!("</{tag}>");
        let (_,rest)=text.split_once(open.as_str())?;
        let (value,after)=rest.split_once(close.as_str())?;
        if after.contains(open.as_str()){return None}
        Some(value.trim())
    }
    only_tag(xml_text,"Command").is_some_and(|command|command.trim_matches('"').eq_ignore_ascii_case(&xml(program)))
        &&only_tag(xml_text,"Arguments")==Some("--tidy")
}

fn scheduler_xml()->io::Result<String>{
    use std::os::windows::process::CommandExt as _;
    let output=scheduler().args(["/Query","/TN",TASK,"/XML"]).creation_flags(0x0800_0000).output()?;
    if !output.status.success(){return Err(io::Error::other("Could not inspect the scheduled task"))}
    let bytes=output.stdout;
    if bytes.starts_with(&[0xff,0xfe])||bytes.get(1)==Some(&0){
        let start=if bytes.starts_with(&[0xff,0xfe]){2}else{0};
        let wide=bytes[start..].chunks_exact(2).map(|pair|u16::from_le_bytes([pair[0],pair[1]])).collect::<Vec<_>>();
        String::from_utf16(&wide).map_err(io::Error::other)
    }else{String::from_utf8(bytes).map_err(io::Error::other)}
}

pub fn remove(job: Job) -> io::Result<()> { remove_owned(job).map(drop) }

pub fn remove_owned(job:Job)->io::Result<bool>{
    let exe=std::env::current_exe()?;
    let program=text(&exe)?;
    match job {
        Job::Tidy => {
            let Some(folder)=crate::state::folder() else{return Ok(false)};
            let marker=folder.join("scheduled");
            // A portable copy or another user's task must be left alone.
            if !std::fs::read_to_string(&marker).is_ok_and(|path|path.eq_ignore_ascii_case(program)){return Ok(false)}
            let actual=scheduler_xml()?;
            if !task_action_matches(&actual,program){return Err(io::Error::other("The scheduled task no longer points to this installation; it was left alone"))}
            run(scheduler().args(["/Delete","/F","/TN",TASK]))?;
            crate::background::remove_file(&marker)?;
            Ok(true)
        }
        Job::Tray => {
            let key = windows_registry::CURRENT_USER.create(RUN).map_err(io::Error::other)?;
            let expected=format!("\"{program}\" --tray");
            if key.get_string(ENTRY).is_ok_and(|command|command.eq_ignore_ascii_case(&expected)) {
                key.remove_value(ENTRY).map_err(io::Error::other)?;
                return Ok(true);
            }
            Ok(false)
        }
    }
}

#[cfg(test)]
#[test]
fn only_our_exact_scheduled_action_is_removed(){
    let program=r"C:\Users\Example\Strata\strata.exe";
    assert!(task_action_matches(&task(program,"User"),program));
    assert!(!task_action_matches(&task(r"C:\Elsewhere\strata.exe","User"),program));
    assert!(!task_action_matches(&task(program,"User").replace("--tidy","--other"),program));
    assert!(!task_action_matches(&task(program,"User").replace("</Actions>","<Exec><Command>other.exe</Command><Arguments>--tidy</Arguments></Exec></Actions>"),program));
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

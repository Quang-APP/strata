//! What runs without the window: the scheduled cleanup, and the icon in the tray.
//!
//! The system's own scheduler starts the cleanup, so nothing of Strata stays in memory for it.
//! Both are off until switched on, need no administrator, and leave nothing behind when switched
//! off.

#[cfg(target_os = "linux")]
#[path = "background/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "background/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "background/windows.rs"]
mod platform;

use std::{io, path::Path, process::Command};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Job {
    /// Once an hour, `strata --tidy` looks whether a cleanup is due. That takes a few milliseconds.
    Tidy,
    /// At login, `strata --tray` puts the icon up.
    Tray,
}

impl Job {
    pub fn argument(self) -> &'static str {
        match self {
            Job::Tidy => "--tidy",
            Job::Tray => "--tray",
        }
    }
}

/// Registers a job for this copy of Strata, or takes it away.
pub fn set(job: Job, on: bool) -> io::Result<()> {
    if on {
        platform::install(job, &std::env::current_exe()?)
    } else {
        platform::remove(job)
    }
}

/// Uninstaller helper: remove only registrations proven to belong to this
/// Windows installation, returning whether a registration was removed.
#[cfg(windows)]
pub fn stop_owned_windows_job(job:Job)->io::Result<bool>{
    platform::remove_owned(job)
}

/// Registers a job again if Strata was moved since.
pub fn refresh(job: Job) -> io::Result<()> {
    let program = std::env::current_exe()?;
    if platform::is_installed(job, &program) {
        return Ok(());
    }
    platform::install(job, &program)
}

/// Starts the tray icon now, next to this process.
pub fn start_tray() -> io::Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(Job::Tray.argument());
    detach(&mut command);
    let mut child = command.spawn()?;
    // Collects it when it ends, so it doesn't linger as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub(crate) fn detach(command: &mut Command) {
    use std::process::Stdio;
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // A group of its own, so closing a terminal doesn't take it along.
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const DETACHED: u32 = 8;
        command.creation_flags(DETACHED);
    }
}

/// Runs a tool of the system quietly, and turns its complaint into an error.
pub(crate) fn run(command: &mut Command) -> io::Result<String> {
    use std::process::Stdio;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(NO_WINDOW);
    }
    let output = command.stdin(Stdio::null()).output()?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let complaint = String::from_utf8_lossy(&output.stderr);
    let line = complaint.lines().map(str::trim).rfind(|line| !line.is_empty());
    Err(io::Error::other(line.map_or_else(
        || format!("{} failed", command.get_program().to_string_lossy()),
        str::to_string,
    )))
}

#[allow(dead_code, reason = "Windows writes its text in another encoding")]
fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, text)
}

#[allow(dead_code, reason = "Linux has no XML here")]
fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Removes a file of Strata's own. One that isn't there is fine.
#[allow(dead_code, reason = "Windows keeps these in the registry")]
fn remove_file(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Bounded read-only Linux package query. Never use for a transaction or auth.
#[cfg(target_os="linux")]
pub(crate) fn run_query(command:&mut Command)->io::Result<String>{
    run_query_for(command,std::time::Duration::from_secs(12))
}
#[cfg(target_os="linux")]
fn run_query_for(command:&mut Command,timeout:std::time::Duration)->io::Result<String>{
    use std::{io::Read,os::unix::process::CommandExt,process::Stdio,sync::mpsc,time::Instant};
    const CAP:u64=32*1024*1024;
    let mut child=command.process_group(0).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let id=child.id() as i32;
    let (tx,rx)=mpsc::channel();
    let reader=move |kind:usize,pipe:Box<dyn Read+Send>,tx:mpsc::Sender<_>| {
        std::thread::spawn(move||{
            let mut bytes=Vec::new();
            let result=pipe.take(CAP+1).read_to_end(&mut bytes).and_then(|n|{
                if n as u64>CAP{Err(io::Error::other("Query output too large"))}else{Ok(bytes)}
            });
            let _=tx.send((kind,result));
        });
    };
    reader(0,Box::new(child.stdout.take().unwrap()),tx.clone());
    reader(1,Box::new(child.stderr.take().unwrap()),tx);
    let start=Instant::now();
    let mut data=[None,None];
    // While child is owned and unreaped, its process-group identifier belongs
    // to this query, never to a process selected by the user.
    loop {
        while let Ok((ix,result))=rx.try_recv(){data[ix]=Some(result);}
        if data.iter().all(Option::is_some) {
            if let Some(status)=child.try_wait()?{
                let out=data[0].take().unwrap()?;
                let err=data[1].take().unwrap()?;
                return if status.success(){Ok(String::from_utf8_lossy(&out).into_owned())}
                    else{Err(io::Error::other(String::from_utf8_lossy(&err).lines().last().unwrap_or("Query failed").to_string()))}
            }
        }
        if start.elapsed()>=timeout || data.iter().any(|r|r.as_ref().is_some_and(Result::is_err)){
            // SAFETY: group created solely for this command; child has not been reaped.
            unsafe { libc::kill(-id,libc::SIGKILL); }
            let _=child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut,"Package query timed out or exceeded output limit"));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(all(test,target_os="linux"))]
#[test]
fn read_only_query_times_out_and_reads_output(){
    use std::time::{Duration,Instant};
    assert_eq!(run_query_for(Command::new("/bin/sh").args(["-c","printf ok"]),Duration::from_secs(1)).unwrap(),"ok");
    let start=Instant::now();
    assert!(run_query_for(Command::new("/bin/sh").args(["-c","sleep 3"]),Duration::from_millis(80)).is_err());
    assert!(start.elapsed()<Duration::from_secs(2));
}

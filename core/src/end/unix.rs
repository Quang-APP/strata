use std::io;

use super::Member;
use crate::vitals::{owner, started};

pub fn is_running(member: Member) -> bool {
    started(member.pid) == Some(member.started)
}

pub fn is_ours(member: Member) -> bool {
    // SAFETY: geteuid has no preconditions.
    member.pid > 1 && owner(member.pid) == Some(unsafe { libc::geteuid() })
}

#[cfg(not(target_os="linux"))]
pub fn end(member: Member, force: bool) -> io::Result<()> {
    if !is_running(member) {
        return Err(io::ErrorKind::NotFound.into());
    }
    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
    // SAFETY: the number is that of one process, never 0 or below, which would mean many.
    if unsafe { libc::kill(member.pid as i32, signal) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Linux: pin the exact process before rechecking its start time, owner and executable scope.
/// If this kernel cannot provide pidfds, refuse rather than signal a reused numeric PID.
#[cfg(target_os="linux")]
pub fn end_verified(member:Member, expected:&crate::vitals::ProcessIdentity, force:bool)->io::Result<()>{
    use std::os::fd::{FromRawFd,AsRawFd,OwnedFd};
    if member.pid<=1||member.pid==std::process::id()||!is_ours(member)||!is_running(member){
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // SAFETY: Linux pidfd_open takes this positive PID and zero flags. The owned descriptor
    // refers to that task even if the PID later exits/reappears.
    let fd=unsafe{libc::syscall(libc::SYS_pidfd_open,member.pid as libc::pid_t,0u32)};
    if fd<0{return Err(io::Error::last_os_error())}
    let fd=unsafe{OwnedFd::from_raw_fd(fd as i32)};
    if !is_ours(member)||crate::vitals::identity(member.pid,member.started).as_ref()!=Some(expected){
        return Err(io::Error::other("The app changed after you reviewed it"));
    }
    let signal=if force{libc::SIGKILL}else{libc::SIGTERM};
    let result=unsafe{libc::syscall(libc::SYS_pidfd_send_signal,fd.as_raw_fd(),signal,std::ptr::null::<libc::siginfo_t>(),0u32)};
    if result==0{Ok(())}else{Err(io::Error::last_os_error())}
}

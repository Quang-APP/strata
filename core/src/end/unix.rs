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

use std::io;

use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WAIT_TIMEOUT, WPARAM},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
            WM_CLOSE,
        },
    },
    core::BOOL,
};

use super::Member;

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and still open.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Opens the process if it is still the same one.
fn open(member: Member, rights: PROCESS_ACCESS_RIGHTS) -> io::Result<Handle> {
    let rights = rights | PROCESS_QUERY_LIMITED_INFORMATION;
    // SAFETY: the call has no preconditions, and the handle is closed when dropped.
    let handle = Handle(unsafe { OpenProcess(rights, false, member.pid) }?);
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the calls fill in plain data.
    unsafe { GetProcessTimes(handle.0, created, exited, kernel, user) }?;
    let started = (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime);
    if started == member.started {
        Ok(handle)
    } else {
        Err(io::ErrorKind::NotFound.into())
    }
}

pub fn is_running(member: Member) -> bool {
    // A process that ended can still be opened while something holds on to it.
    open(member, PROCESS_SYNCHRONIZE)
        .is_ok_and(|handle| unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_TIMEOUT)
}

/// Windows only opens a process for this if the user may end it.
pub fn is_ours(member: Member) -> bool {
    member.pid > 4 && open(member, PROCESS_TERMINATE).is_ok()
}

pub fn end(member: Member, force: bool) -> io::Result<()> {
    if force {
        let handle = open(member, PROCESS_TERMINATE)?;
        // SAFETY: the handle has the right to do this.
        return Ok(unsafe { TerminateProcess(handle.0, 1) }?);
    }
    open(member, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut search = (member.pid, 0usize);
    // SAFETY: the callback has the right signature, and the context outlives the call.
    let _ = unsafe { EnumWindows(Some(close), LPARAM((&raw mut search) as isize)) };
    if search.1 > 0 {
        Ok(())
    } else {
        Err(io::Error::other("It has no window to close"))
    }
}

unsafe extern "system" fn close(window: HWND, context: LPARAM) -> BOOL {
    // SAFETY: Windows passes the context given above and a window that exists.
    unsafe {
        let search = &mut *(context.0 as *mut (u32, usize));
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let main = IsWindowVisible(window).as_bool() && GetWindow(window, GW_OWNER).is_err();
        if pid == search.0 && main && PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() {
            search.1 += 1;
        }
    }
    true.into()
}

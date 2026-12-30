use std::io;

use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE, HWND, HLOCAL, LocalFree, LPARAM, WAIT_TIMEOUT, WPARAM},
        Security::{Authorization::ConvertSidToStringSidW,GetTokenInformation,TOKEN_QUERY,TOKEN_USER,TokenUser},
        System::Threading::{
            GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
            WM_CLOSE,
        },
    },
    core::{BOOL,PWSTR},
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

/// Access rights alone are not ownership: administrators may open other
/// users' processes. Compare the actual token SID and fail closed.
fn owner_sid(process:HANDLE)->Option<String>{
    // SAFETY: same aligned TOKEN_USER buffer and SID conversion as places.rs.
    unsafe{
        let mut token=HANDLE::default();
        OpenProcessToken(process,TOKEN_QUERY,&mut token).ok()?;
        let mut buffer=[0u64;32];
        let mut length=0;
        let filled=GetTokenInformation(token,TokenUser,Some(buffer.as_mut_ptr().cast()),std::mem::size_of_val(&buffer) as u32,&mut length);
        let _=CloseHandle(token);
        filled.ok()?;
        let user=&*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text=PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid,&mut text).ok()?;
        let sid=text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}
fn same_user(handle:&Handle)->bool{
    owner_sid(handle.0).zip(owner_sid(unsafe{GetCurrentProcess()})).is_some_and(|(target,current)|target==current)
}
pub fn is_ours(member: Member) -> bool {
    member.pid > 4 && open(member, PROCESS_TERMINATE).is_ok_and(|handle|same_user(&handle))
}

pub fn end(member: Member, force: bool) -> io::Result<()> {
    if force {
        let handle = open(member, PROCESS_TERMINATE)?;
        if !same_user(&handle){return Err(io::ErrorKind::PermissionDenied.into());}
        // SAFETY: the handle has the right to do this.
        return Ok(unsafe { TerminateProcess(handle.0, 1) }?);
    }
    // Keep the verified handle alive through enumeration. This pins the
    // process object, preventing PID reuse between verification and WM_CLOSE.
    let verified=open(member,PROCESS_SYNCHRONIZE)?;
    if !same_user(&verified){return Err(io::ErrorKind::PermissionDenied.into());}
    if unsafe{WaitForSingleObject(verified.0,0)}!=WAIT_TIMEOUT{return Err(io::ErrorKind::NotFound.into());}
    let mut search = (member.pid, 0usize);
    // SAFETY: the callback has the right signature, and the context outlives the call.
    let _ = unsafe { EnumWindows(Some(close), LPARAM((&raw mut search) as isize)) };
    drop(verified);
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

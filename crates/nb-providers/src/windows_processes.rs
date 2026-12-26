//! What `ps` and `kill` do elsewhere.

use std::collections::HashSet;
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, UNICODE_STRING};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess};

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: it is open, and nobody else closes it.
        unsafe { CloseHandle(self.0) };
    }
}

fn open(pid: u32, rights: u32) -> Option<Handle> {
    // SAFETY: a process that isn't there gives no handle.
    let handle = unsafe { OpenProcess(rights, 0, pid) };
    (!handle.is_null()).then_some(Handle(handle))
}

/// The command line without quotation marks, which is how `ps` shows it.
fn command_of(process: &Handle) -> Option<String> {
    // Room for the longest command line. It has to lie where a `UNICODE_STRING` may.
    let mut answer = vec![0u64; 9000];
    let bytes = (answer.len() * size_of::<u64>()) as u32;
    // SAFETY: Windows writes at most `bytes`: a `UNICODE_STRING`, and behind it the text that it leads to.
    unsafe {
        let status =
            NtQueryInformationProcess(process.0, ProcessCommandLineInformation, answer.as_mut_ptr().cast(), bytes, std::ptr::null_mut());
        let text = &*answer.as_ptr().cast::<UNICODE_STRING>();
        if status != 0 || text.Buffer.is_null() {
            return None;
        }
        let text = std::slice::from_raw_parts(text.Buffer, usize::from(text.Length / 2));
        Some(String::from_utf16_lossy(text).replace('"', ""))
    }
}

pub fn command(pid: u32) -> Option<String> {
    command_of(&open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?)
}

/// Every process with its parent and its command, as far as this user may see them. As elsewhere, the parent is 1 when it
/// is gone.
pub fn all() -> Vec<(u32, u32, String)> {
    let mut found = Vec::new();
    // SAFETY: the list is closed at the end, and `entry` has the size that it says.
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if list == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let list = Handle(list);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(list.0, &mut entry) != 0;
        while more {
            found.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(list.0, &mut entry) != 0;
        }
    }
    let there: HashSet<u32> = found.iter().map(|(pid, _)| *pid).collect();
    let parent = |pid| if there.contains(&pid) { pid } else { 1 };
    found.iter().filter_map(|(pid, of)| Some((*pid, parent(*of), command(*pid)?))).collect()
}

/// Ends a process if its command is the right one. Windows soon gives the number of a process that ended to another one,
/// but not while it is open here.
pub fn end_if(pid: u32, is_right: impl FnOnce(&str) -> bool) {
    let Some(process) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE) else { return };
    if command_of(&process).is_some_and(|command| is_right(&command)) {
        // SAFETY: the process is open.
        unsafe { TerminateProcess(process.0, 1) };
    }
}

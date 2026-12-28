//! What this computer has.

/// Its memory in bytes. Nothing where NB Code doesn't know how to ask.
#[cfg(target_os = "macos")]
pub fn all_memory() -> Option<u64> {
    let (mut bytes, mut size) = (0u64, size_of::<u64>());
    // SAFETY: `size` is the length of `bytes`.
    let read = unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(), (&raw mut bytes).cast(), &mut size, std::ptr::null_mut(), 0) };
    (read == 0 && size == size_of::<u64>()).then_some(bytes)
}

#[cfg(target_os = "linux")]
pub fn all_memory() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find_map(|line| line.strip_prefix("MemTotal:"))?;
    Some(line.split_whitespace().next()?.parse::<u64>().ok()? * 1024)
}

#[cfg(target_os = "windows")]
pub fn windows_memory_status() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `status` is initialized with `dwLength == size_of::<MEMORYSTATUSEX>()` as required by Win32.
    let ok = unsafe { GlobalMemoryStatusEx(&raw mut status) };
    (ok != 0 && status.ullTotalPhys > 0).then_some((status.ullTotalPhys, status.ullAvailPhys))
}

#[cfg(target_os = "windows")]
pub fn all_memory() -> Option<u64> {
    windows_memory_status().map(|(total, _)| total)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn all_memory() -> Option<u64> {
    None
}

/// Names the time since the computer was started.
#[cfg(target_os = "linux")]
pub fn system_start() -> std::io::Result<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn system_start() -> std::io::Result<String> {
    let mut name = [0u8; 64];
    let mut len = name.len();
    // SAFETY: the system writes at most `len` bytes, and says how many it wrote.
    let done = unsafe { libc::sysctlbyname(c"kern.bootsessionuuid".as_ptr(), name.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if done != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(String::from_utf8_lossy(&name[..len]).into_owned())
}

/// Windows has no name for it, only how long ago it was.
#[cfg(windows)]
pub fn system_start() -> std::io::Result<String> {
    // SAFETY: it takes nothing and can't fail.
    let on_for = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
    Ok((chrono::Utc::now() - chrono::Duration::milliseconds(on_for as i64)).to_rfc3339())
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod tests {
    #[test]
    fn a_computer_knows_its_memory() {
        let all = super::all_memory().unwrap();
        assert!((256 << 20..1 << 50).contains(&all), "{all}");
    }
}

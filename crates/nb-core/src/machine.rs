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

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn all_memory() -> Option<u64> {
    None
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    #[test]
    fn a_computer_knows_its_memory() {
        let all = super::all_memory().unwrap();
        assert!((256 << 20..1 << 50).contains(&all), "{all}");
    }
}

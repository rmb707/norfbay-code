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

/// Whether this computer may have a graphics card with memory of its own, where a model can be that is larger than the
/// computer's. No is only said where it is sure.
pub fn may_have_graphics_card() -> bool {
    static KNOWN: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        if cfg!(target_os = "linux") {
            // Windows lends its card to a Linux inside it, without listing it.
            return std::path::Path::new("/dev/dxg").exists() || lists_graphics_card(std::path::Path::new("/sys/bus/pci/devices"));
        }
        // A Mac with a chip of Apple's own has one memory for all.
        !cfg!(all(target_os = "macos", target_arch = "aarch64"))
    });
    *KNOWN
}

/// `devices` has a folder for each device, as Linux lists them.
fn lists_graphics_card(devices: &std::path::Path) -> bool {
    let Ok(listed) = std::fs::read_dir(devices) else { return true };
    listed.into_iter().any(|device| {
        let Ok(device) = device else { return true };
        let read = |name: &str| std::fs::read_to_string(device.path().join(name)).map(|text| text.trim().to_lowercase());
        let (Ok(class), Ok(vendor)) = (read("class"), read("vendor")) else { return true };
        // Displays, and accelerators without one.
        if !class.starts_with("0x03") && !class.starts_with("0x12") {
            return false;
        }
        // The screen of a server or of a virtual machine, and the graphics inside an Intel processor.
        let has_no_memory = ["0x1a03", "0x102b", "0x1234", "0x1af4", "0x15ad", "0x80ee"].contains(&vendor.as_str())
            || (vendor == "0x8086" && device.file_name() == "0000:00:02.0");
        !has_no_memory
    })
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

    #[test]
    fn a_graphics_card_is_ruled_out_only_when_every_device_is_known() {
        let folder = crate::files::Temporary::at(std::env::temp_dir().join(crate::new_id("nb-pci")));
        let device = |name: &str, class: &str, vendor: &str| {
            let device = folder.join(name);
            std::fs::create_dir_all(&device).unwrap();
            std::fs::write(device.join("class"), format!("{class}\n")).unwrap();
            std::fs::write(device.join("vendor"), format!("{vendor}\n")).unwrap();
        };
        assert!(super::lists_graphics_card(&folder), "nothing can be read");
        // Two at the bus of a network card and of a server's own screen, and the graphics inside a processor.
        device("0000:01:00.0", "0x020000", "0x10de");
        device("0000:03:00.0", "0x030000", "0x1a03");
        device("0000:00:02.0", "0x030000", "0x8086");
        assert!(!super::lists_graphics_card(&folder));
        device("0000:04:00.0", "0x030000", "0x8086");
        assert!(super::lists_graphics_card(&folder), "Intel also makes cards");
        std::fs::remove_dir_all(folder.join("0000:04:00.0")).unwrap();
        device("0000:09:00.0", "0x030200", "0x10de");
        assert!(super::lists_graphics_card(&folder));
    }
}

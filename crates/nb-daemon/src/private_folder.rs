//! Keeps NB Code's folder from the other users of this computer, on Windows. Elsewhere the mode of the folder does that.

use anyhow::{Context, Result, bail, ensure};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath};

/// Something that Windows made and wants back.
struct Lent(*mut core::ffi::c_void);

impl Drop for Lent {
    fn drop(&mut self) {
        // SAFETY: Windows made it with `LocalAlloc`, and nobody else frees it.
        unsafe { LocalFree(self.0) };
    }
}

impl Lent {
    fn text(&self) -> String {
        let start = self.0.cast::<u16>();
        // SAFETY: only asked of texts, which end with a zero.
        unsafe {
            let length = (0..).take_while(|at| *start.add(*at) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(start, length))
        }
    }
}

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// The number of the account that runs this. Its name isn't always the one in the environment.
pub fn user() -> Result<String> {
    // SAFETY: always succeeds, and needn't be closed.
    unsafe { user_of(GetCurrentProcess()) }
}

/// The number of the account that a program runs in.
///
/// # Safety
/// `program` has to be open.
pub unsafe fn user_of(program: HANDLE) -> Result<String> {
    let mut answer = [0u64; 32];
    let mut text = std::ptr::null_mut();
    // SAFETY: Windows writes at most the size of `answer`: a `TOKEN_USER`, and behind it the number that it leads to.
    unsafe {
        let mut token = std::ptr::null_mut();
        ensure!(OpenProcessToken(program, TOKEN_QUERY, &mut token) != 0, std::io::Error::last_os_error());
        let told = GetTokenInformation(token, TokenUser, answer.as_mut_ptr().cast(), size_of_val(&answer) as u32, &mut 0);
        CloseHandle(token);
        let sid = (*answer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        ensure!(told != 0 && ConvertSidToStringSidW(sid, &mut text) != 0, std::io::Error::last_os_error());
    }
    Ok(Lent(text.cast()).text())
}

fn made_from(rights: &str) -> Result<Lent> {
    let mut made: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let rights = wide(rights.as_ref());
    // SAFETY: the text ends with a zero.
    let done =
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(rights.as_ptr(), SDDL_REVISION_1, &mut made, std::ptr::null_mut()) };
    ensure!(done != 0, std::io::Error::last_os_error());
    Ok(Lent(made))
}

/// As in `O:BAD:P(A;OICI;FA;;;SY)`: the owner, then one bracket for each entry, with the account at its end.
fn written(rights: &Lent) -> Result<String> {
    let mut text = std::ptr::null_mut();
    // SAFETY: `rights` are what Windows gave.
    let done = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            rights.0,
            SDDL_REVISION_1,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut text,
            std::ptr::null_mut(),
        )
    };
    ensure!(done != 0, std::io::Error::last_os_error());
    Ok(Lent(text.cast()).text())
}

fn rights_of(path: &Path) -> Result<String> {
    let mut found: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: the path ends with a zero, and what isn't asked for may be null.
    let code = unsafe {
        GetNamedSecurityInfoW(
            wide(path.as_os_str()).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut found,
        )
    };
    ensure!(code == 0, std::io::Error::from_raw_os_error(code as i32));
    written(&Lent(found))
}

/// Puts these rights on the folder and on everything in it, instead of those that come from the folder around it.
fn set_rights(path: &Path, rights: &Lent) -> Result<()> {
    let mut list: *mut ACL = std::ptr::null_mut();
    // SAFETY: `list` lies in `rights`, which outlives both calls.
    let code = unsafe {
        ensure!(GetSecurityDescriptorDacl(rights.0, &mut 0, &mut list, &mut 0) != 0, std::io::Error::last_os_error());
        SetNamedSecurityInfoW(
            wide(path.as_os_str()).as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            list,
            std::ptr::null(),
        )
    };
    ensure!(code == 0, std::io::Error::from_raw_os_error(code as i32));
    Ok(())
}

/// The accounts that these rights let in. `None` is everybody: a disk without rights, or a file on which none were set.
fn let_in(rights: &str) -> Option<Vec<&str>> {
    let (_, entries) = rights.split_once("D:").filter(|(_, entries)| !entries.contains("NO_ACCESS_CONTROL"))?;
    let entries = entries.split('(').map(|entry| entry.split([';', ')']).collect::<Vec<_>>());
    Some(entries.filter(|entry| !matches!(entry[0], "D" | "OD" | "XD")).filter_map(|entry| entry.get(5).copied()).collect())
}

/// Whether these rights keep everybody out but the accounts in `own`. An owner can always change the rights back.
fn is_closed(rights: &str, own: &[&str]) -> bool {
    let owner = rights.strip_prefix("O:").and_then(|rights| rights.split_once("D:"));
    // `CO` and `OW` are whoever made a file and whoever owns it.
    let may = |account: &&str| own.contains(account) || matches!(*account, "CO" | "OW");
    owner.is_some_and(|(owner, _)| own.contains(&owner)) && let_in(rights).is_some_and(|accounts| accounts.iter().all(may))
}

/// The folder in which programs keep what counts for every user. The variable for it is no help: anybody can change theirs.
pub fn for_every_user() -> PathBuf {
    let mut found = std::ptr::null_mut();
    // SAFETY: Windows gives a text that ends with a zero, also when it fails, and wants it back.
    let text = unsafe {
        let code = SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, std::ptr::null_mut(), &mut found);
        let length = if code == 0 { (0..).take_while(|at| *found.add(*at) != 0).count() } else { 0 };
        let text = if length == 0 { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(found, length)) };
        CoTaskMemFree(found.cast());
        text
    };
    if text.is_empty() { r"C:\ProgramData".into() } else { text.into() }
}

/// Whether nobody but administrators and Windows itself can change this file, or put another one in its place.
pub fn only_administrators_change(file: &Path) -> bool {
    let is_fixed = |path: Option<&Path>| path.and_then(|path| rights_of(path).ok()).is_some_and(|rights| is_fixed(&rights));
    is_fixed(Some(file)) && is_fixed(file.parent())
}

fn is_fixed(rights: &str) -> bool {
    // The system, administrators, and the part of Windows that installs its own files.
    let is_administrator =
        |account: &str| matches!(account, "SY" | "BA" | "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464");
    // Reading, listing and starting, as numbers and in the letters Windows has for some of them.
    let only_reads = |right: &str| match right.strip_prefix("0x") {
        Some(number) => u32::from_str_radix(number, 16).is_ok_and(|right| right & !0x0012_00a9 == 0),
        None => right.as_bytes().chunks(2).all(|letters| [b"FR", b"FX", b"GR", b"GX"].iter().any(|reads| letters == *reads)),
    };
    let Some((owner, entries)) = rights.strip_prefix("O:").and_then(|rights| rights.split_once("D:")) else { return false };
    // `CO` is whoever makes a file in this folder, and says nothing about the files that are there.
    let is_harmless = |entry: &str| {
        let parts: Vec<&str> = entry.split([';', ')']).collect();
        let [kind, flags, right, _, _, account, ..] = parts.as_slice() else { return false };
        matches!(*kind, "D" | "OD" | "XD") || is_administrator(account) || only_reads(right) || (*account == "CO" && flags.contains("IO"))
    };
    is_administrator(owner) && !entries.contains("NO_ACCESS_CONTROL") && entries.split('(').skip(1).all(is_harmless)
}

/// Lets only the person who runs this into `home`, or fails. The key in it opens everything that NB Code can do.
pub fn keep(home: &Path) -> Result<()> {
    let own = user().context("could not find out who runs NB Code")?;
    // With the system and administrators, who can read everything anyway.
    let own = made_from(&format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{own})"))?;
    // As Windows writes them, which has short names for some accounts.
    let own_text = written(&own)?;
    let accounts = let_in(&own_text).unwrap_or_default();
    let is_open = |path: &Path| -> Result<bool> {
        let rights = rights_of(path).with_context(|| format!("could not check who can read {}", path.display()))?;
        Ok(!is_closed(&rights, &accounts))
    };

    let key = home.join("access-key.json");
    let key_was_open = key.exists() && is_open(&key)?;
    if is_open(home)?
        && let Err(e) = set_rights(home, &own)
    {
        tracing::warn!("could not close {} to other users: {e}", home.display());
    }
    if key_was_open {
        // Somebody else may know it by now, so the daemon makes another one.
        std::fs::remove_file(&key).with_context(|| format!("other users can read {}, and it could not be deleted", key.display()))?;
    }
    if is_open(home)? {
        bail!(
            "Other users of this computer can read {}, where NB Code keeps its key, so it did not start. Set NB_CODE_HOME to a folder in \
             your own user folder, or remove NB_CODE_HOME, and start NB Code again.",
            home.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_others_can_read_is_closed_and_gets_another_key() {
        let disk = std::env::temp_dir().join(nb_core::new_id("nb-home"));
        let home = disk.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let icacls = |path: &Path, args: &[&str]| {
            let done = std::process::Command::new("icacls").arg(path).args(args).output().unwrap();
            assert!(done.status.success());
            String::from_utf8_lossy(&done.stdout).into_owned()
        };
        // Everyone on this computer.
        icacls(&disk, &["/grant", "*S-1-1-0:(OI)(CI)R"]);
        // One line for each of those who may open it.
        let may_open = |path: &Path| icacls(path, &[]).lines().filter(|line| line.contains(":(")).count();
        let (key, note) = (home.join("access-key.json"), home.join("note.txt"));
        // Copied here from another computer.
        std::fs::write(&key, "copied").unwrap();
        std::fs::write(&note, "").unwrap();
        assert!(may_open(&home) > 3);
        keep(&home).unwrap();
        assert!(!key.exists());
        std::fs::write(&key, "new").unwrap();
        assert_eq!((may_open(&home), may_open(&key), may_open(&note)), (3, 3, 3));
        keep(&home).unwrap();
        assert_eq!(std::fs::read_to_string(&key).unwrap(), "new");
        // The folder is closed, but not this file.
        icacls(&key, &["/grant", "*S-1-1-0:R"]);
        keep(&home).unwrap();
        assert!(!key.exists());
        std::fs::remove_dir_all(&disk).unwrap();
    }

    #[test]
    fn a_folder_of_somebody_else_is_never_closed() {
        let closed = |rights: &str| is_closed(rights, &["SY", "BA", "S-1-5-21-1-2-3-1001"]);
        for owner in ["S-1-5-21-1-2-3-1001", "BA", "SY"] {
            assert!(closed(&format!("O:{owner}D:PAI(A;OICI;FA;;;SY)(A;OICIIO;FA;;;CO)(A;OICI;FA;;;S-1-5-21-1-2-3-1001)")), "{owner}");
        }
        for open in [
            "O:S-1-5-21-1-2-3-1002D:PAI(A;OICI;FA;;;SY)",
            "O:WDD:PAI(A;OICI;FA;;;SY)",
            "D:PAI(A;OICI;FA;;;SY)",
            "O:BAD:PAI(A;OICI;FA;;;SY)(A;;FR;;;BU)",
            "O:BAD:NO_ACCESS_CONTROL",
            "O:BA",
            "",
        ] {
            assert!(!closed(open), "{open}");
        }
    }

    #[test]
    fn what_only_administrators_change_is_told_from_the_rest() {
        for fixed in [
            "O:BAD:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;0x1200a9;;;BU)",
            "O:SYD:PAI(A;OICI;FA;;;SY)(A;OICIIO;GA;;;CO)(A;OICI;FRFX;;;WD)(A;OICIIO;GXGR;;;AC)(D;;FA;;;BU)",
            "O:BAD:P",
        ] {
            assert!(is_fixed(fixed), "{fixed}");
        }
        for open in [
            "O:S-1-5-21-1-2-3-1001D:(A;ID;FA;;;SY)",
            "O:BAD:AI(A;ID;FA;;;SY)(A;CIID;DCLCRPCR;;;BU)",
            "O:BAD:AI(A;ID;0x1301bf;;;AU)",
            "O:BAD:(A;;FA;;;CO)",
            "O:BAD:(A;;FRFW;;;BU)",
            "O:BAD:NO_ACCESS_CONTROL",
            "D:(A;;FR;;;BU)",
            "",
        ] {
            assert!(!is_fixed(open), "{open}");
        }
        // A file of Windows itself, and one that anybody here can make.
        let system = for_every_user().parent().unwrap().join("Windows").join("System32");
        assert!(only_administrators_change(&system.join("drivers").join("etc").join("hosts")));
        let own = std::env::temp_dir().join(nb_core::new_id("nb-own"));
        std::fs::write(&own, "").unwrap();
        assert!(!only_administrators_change(&own));
        std::fs::remove_file(&own).unwrap();
    }

    #[test]
    fn whoever_is_let_in_is_found_in_every_way_to_write_it() {
        assert_eq!(
            let_in("D:PAI(A;OICI;FA;;;SY)(D;;FA;;;WD)(A;ID;0x1200a9;;;S-1-5-21-1-2-3-1001)"),
            Some(vec!["SY", "S-1-5-21-1-2-3-1001"])
        );
        assert_eq!(let_in("D:(XA;;FR;;;AU;(@USER.x == \"y\"))"), Some(vec!["AU"]));
        assert_eq!(let_in("D:P"), Some(vec![]));
        assert_eq!((let_in("D:NO_ACCESS_CONTROL"), let_in("")), (None, None));
    }
}

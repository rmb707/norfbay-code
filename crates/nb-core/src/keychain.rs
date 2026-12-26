//! Saved secrets: in the platform's secret store (macOS Keychain, Windows Credential Manager,
//! or Linux Secret Service) when available, otherwise in a file only the user can read.
//!
//! Secrets never appear in a command line, where other users and process monitors can see them, or
//! in an error message.

use anyhow::{Result, bail};

#[cfg(any(windows, all(test, unix), target_os = "macos"))]
/// Marks a secret split into numbered parts when a platform backend has a per-item size limit.
const PARTS: &str = "nb-code-parts:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    #[cfg(target_os = "macos")]
    MacKeychain,
    #[cfg(target_os = "windows")]
    WindowsCred,
    #[cfg(target_os = "linux")]
    LinuxSecretService,
    PrivateFile,
}

/// On a Mac account without a Keychain, `security` opens a dialog about that and waits for an answer.
/// Accounts that only run services have none, and neither does another HOME.
#[cfg(target_os = "macos")]
fn has_macos_keychain() -> bool {
    !crate::is_trial() && std::env::home_dir().is_some_and(|home| home.join("Library/Keychains").is_dir())
}

fn backend() -> Backend {
    if crate::is_trial() {
        return Backend::PrivateFile;
    }
    #[cfg(target_os = "macos")]
    {
        if has_macos_keychain() { Backend::MacKeychain } else { Backend::PrivateFile }
    }
    #[cfg(target_os = "windows")]
    {
        Backend::WindowsCred
    }
    #[cfg(target_os = "linux")]
    {
        if linux_secret_service::available() { Backend::LinuxSecretService } else { Backend::PrivateFile }
    }
}

/// Where secrets are kept, in words that fit after "Saved in".
pub fn store_name() -> &'static str {
    match backend() {
        #[cfg(target_os = "macos")]
        Backend::MacKeychain => "macOS Keychain",
        #[cfg(target_os = "windows")]
        Backend::WindowsCred => "Windows Credential Manager",
        #[cfg(target_os = "linux")]
        Backend::LinuxSecretService => "Linux Secret Service",
        Backend::PrivateFile => "a private file on this computer",
    }
}

/// The secret saved for `service`, or None. Without an account, the first one saved for the service.
pub fn read(service: &str, account: Option<&str>) -> Result<Option<String>> {
    match backend() {
        #[cfg(target_os = "macos")]
        Backend::MacKeychain => security_tool::read(service, account),
        #[cfg(target_os = "windows")]
        Backend::WindowsCred => windows_cred::read(service, account),
        #[cfg(target_os = "linux")]
        Backend::LinuxSecretService => linux_secret_service::read(service, account),
        Backend::PrivateFile => private_file::read(service, account),
    }
}

/// Saves a secret, replacing the one saved before, and checks that it can be read back.
pub fn write(service: &str, account: &str, secret: &str) -> Result<()> {
    // Control characters would split line-oriented store commands or corrupt target keys.
    if [service, account].iter().any(|name| name.is_empty() || name.contains(char::is_control)) {
        bail!("the name of a saved secret can't be empty or contain line breaks");
    }
    match backend() {
        #[cfg(target_os = "macos")]
        Backend::MacKeychain => security_tool::write(service, account, secret)?,
        #[cfg(target_os = "windows")]
        Backend::WindowsCred => windows_cred::write(service, account, secret)?,
        #[cfg(target_os = "linux")]
        Backend::LinuxSecretService => linux_secret_service::write(service, account, secret)?,
        Backend::PrivateFile => private_file::write(service, account, secret)?,
    }
    if read(service, Some(account))?.as_deref() != Some(secret) {
        bail!("“{service}” was not saved: {} did not return the same value", store_name());
    }
    Ok(())
}

/// Deletes a secret. False when there was none.
pub fn delete(service: &str, account: Option<&str>) -> Result<bool> {
    match backend() {
        #[cfg(target_os = "macos")]
        Backend::MacKeychain => security_tool::delete(service, account),
        #[cfg(target_os = "windows")]
        Backend::WindowsCred => windows_cred::delete(service, account),
        #[cfg(target_os = "linux")]
        Backend::LinuxSecretService => linux_secret_service::delete(service, account),
        Backend::PrivateFile => private_file::delete(service, account),
    }
}

/// The account name saved for a service. Doesn't read the secret.
pub fn account(service: &str) -> Result<Option<String>> {
    match backend() {
        #[cfg(target_os = "macos")]
        Backend::MacKeychain => security_tool::account(service),
        #[cfg(target_os = "windows")]
        Backend::WindowsCred => windows_cred::account(service),
        #[cfg(target_os = "linux")]
        Backend::LinuxSecretService => linux_secret_service::account(service),
        Backend::PrivateFile => private_file::account(service),
    }
}

/// The service and account of every secret whose service starts with `start`. Doesn't read the secrets.
pub fn names(start: &str) -> Result<Vec<(String, String)>> {
    match backend() {
        #[cfg(target_os = "macos")]
        Backend::MacKeychain => security_tool::names(start),
        #[cfg(target_os = "windows")]
        Backend::WindowsCred => windows_cred::names(start),
        #[cfg(target_os = "linux")]
        Backend::LinuxSecretService => linux_secret_service::names(start),
        Backend::PrivateFile => private_file::names(start),
    }
}

#[cfg(any(windows, all(test, unix), target_os = "macos"))]
fn part_count(value: &[u8]) -> Option<usize> {
    std::str::from_utf8(value).ok()?.strip_prefix(PARTS)?.parse().ok()
}

/// The service and account of every item that `secret-tool search` lists. Which of the two outputs they are in
/// differs between versions, and so does their order.
#[cfg(any(target_os = "linux", test))]
fn parse_secret_tool_search(output: &str, start: &str) -> Vec<(String, String)> {
    let (mut found, mut service, mut account) = (Vec::new(), None, None);
    for line in output.lines() {
        if let Some(value) = line.strip_prefix("attribute.service = ") {
            service = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("attribute.account = ") {
            account = Some(value.to_string());
        }
        if service.is_some() && account.is_some() {
            found.extend(service.take().zip(account.take()));
        }
    }
    found.retain(|(service, _)| service.starts_with(start));
    found
}

/// The name of a secret in the Windows Credential Manager, which has one value for each. So the account is in it, and no
/// two pairs of service and account share a name.
#[cfg(any(target_os = "windows", test))]
fn windows_target_name(service: &str, account: &str) -> String {
    format!("nb-code:{}:{account}", service.replace('%', "%25").replace(':', "%3A"))
}

#[cfg(any(target_os = "macos", all(test, unix)))]
mod security_tool {
    use super::{PARTS, part_count};
    use anyhow::{Context, Result, bail};
    use std::io::Write;
    use std::process::{Command, Output, Stdio};

    #[cfg(not(test))]
    fn tool() -> Command {
        Command::new("/usr/bin/security")
    }

    #[cfg(test)]
    pub(super) fn tool() -> Command {
        let mut command = Command::new("python3");
        command.args(["-I", "-c", super::tests::FAKE_SECURITY]);
        command
    }

    const NOT_FOUND: i32 = 44;
    /// `security -i` cuts longer lines without saying so.
    const MAX_LINE: usize = 4_094;

    fn find(service: &str, account: Option<&str>, flag: Option<&str>) -> Result<Option<Output>> {
        let mut command = tool();
        command.args(["find-generic-password", "-s", service]);
        if let Some(account) = account {
            command.args(["-a", account]);
        }
        let out = command.args(flag).stdin(Stdio::null()).output().context("could not run /usr/bin/security")?;
        found(&out, "read", service).map(|found| found.then_some(out))
    }

    fn found(out: &Output, action: &str, service: &str) -> Result<bool> {
        if out.status.success() {
            return Ok(true);
        }
        if out.status.code() == Some(NOT_FOUND) {
            return Ok(false);
        }
        let reason = String::from_utf8_lossy(&out.stderr);
        bail!("macOS Keychain could not {action} “{service}”: {}", reason.trim())
    }

    fn read_item(service: &str, account: Option<&str>) -> Result<Option<Vec<u8>>> {
        let Some(out) = find(service, account, Some("-w"))? else {
            return Ok(None);
        };
        let mut value = out.stdout;
        value.pop_if(|last| *last == b'\n');
        // Values with line breaks or non-English letters are printed as hex, and nothing marks them.
        // Only `-g` tells them from a key that is hex itself.
        if let Ok(bytes) = hex::decode(&value)
            && bytes.iter().any(|b| !(b' '..=b'~').contains(b))
            && let Some(marked) = find(service, account, Some("-g"))?
            && String::from_utf8_lossy(&marked.stderr).lines().any(|line| line.starts_with("password: 0x"))
        {
            return Ok(Some(bytes));
        }
        Ok(Some(value))
    }

    pub fn read(service: &str, account: Option<&str>) -> Result<Option<String>> {
        let Some(mut value) = read_item(service, account)? else {
            return Ok(None);
        };
        if let Some(parts) = part_count(&value) {
            value.clear();
            for part in 1..=parts {
                let next = read_item(&format!("{service}#{part}"), account)?;
                value.extend(next.with_context(|| format!("part {part} of “{service}” is missing; save it again"))?);
            }
        }
        String::from_utf8(value).map(Some).with_context(|| format!("“{service}” is not text"))
    }

    fn quoted(text: &str) -> String {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }

    fn add_line(service: &str, account: &str, value: &[u8]) -> String {
        format!("add-generic-password -U -s {} -a {} -X {}\n", quoted(service), quoted(account), hex::encode(value))
    }

    fn write_item(service: &str, account: &str, value: &[u8]) -> Result<()> {
        let mut child = tool()
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not run /usr/bin/security")?;
        child.stdin.take().expect("stdin is piped").write_all(add_line(service, account, value).as_bytes())?;
        let out = child.wait_with_output()?;
        found(&out, "save", service)?;
        Ok(())
    }

    pub fn write(service: &str, account: &str, secret: &str) -> Result<()> {
        let room = MAX_LINE.saturating_sub(add_line(&format!("{service}#99"), account, b"").len()) / 2;
        if room == 0 {
            bail!("the name “{service}” is too long to save");
        }
        let old_parts = read_item(service, Some(account))?.and_then(|old| part_count(&old)).unwrap_or(0);
        let mut parts = 0;
        if secret.len() <= room {
            write_item(service, account, secret.as_bytes())?;
        } else {
            for piece in secret.as_bytes().chunks(room) {
                parts += 1;
                write_item(&format!("{service}#{parts}"), account, piece)?;
            }
            write_item(service, account, format!("{PARTS}{parts}").as_bytes())?;
        }
        for stale in parts + 1..=old_parts {
            delete_item(&format!("{service}#{stale}"), Some(account))?;
        }
        Ok(())
    }

    fn delete_item(service: &str, account: Option<&str>) -> Result<bool> {
        let mut command = tool();
        command.args(["delete-generic-password", "-s", service]);
        if let Some(account) = account {
            command.args(["-a", account]);
        }
        let out = command.stdin(Stdio::null()).output().context("could not run /usr/bin/security")?;
        found(&out, "delete", service)
    }

    pub fn delete(service: &str, account: Option<&str>) -> Result<bool> {
        let parts = read_item(service, account)?.and_then(|value| part_count(&value)).unwrap_or(0);
        for part in 1..=parts {
            delete_item(&format!("{service}#{part}"), account)?;
        }
        delete_item(service, account)
    }

    pub fn account(service: &str) -> Result<Option<String>> {
        Ok(find(service, None, None)?.and_then(|out| parse_account(&String::from_utf8_lossy(&out.stdout))))
    }

    pub fn names(start: &str) -> Result<Vec<(String, String)>> {
        let out = tool().arg("dump-keychain").stdin(Stdio::null()).output().context("could not run /usr/bin/security")?;
        found(&out, "list", start)?;
        let all = String::from_utf8_lossy(&out.stdout);
        let named = |item: &str| Some((parse_name(item, "svce")?, parse_account(item)?));
        // The parts of a long secret go with the first one.
        Ok(all
            .split("\nkeychain: ")
            .filter_map(named)
            .filter(|(service, _)| service.starts_with(start) && !service.contains('#'))
            .collect())
    }

    fn parse_account(attributes: &str) -> Option<String> {
        parse_name(attributes, "acct")
    }

    /// Reads `"acct"<blob>="name"`, or `"acct"<blob>=0x6E616D65  "name"` for non-English names.
    fn parse_name(attributes: &str, which: &str) -> Option<String> {
        let start = format!("\"{which}\"<blob>=");
        let value = attributes.lines().find_map(|line| line.trim().strip_prefix(start.as_str()))?;
        match value.strip_prefix("0x") {
            Some(rest) => String::from_utf8(hex::decode(rest.split_whitespace().next()?).ok()?).ok(),
            None => Some(value.strip_prefix('"')?.strip_suffix('"')?.to_string()),
        }
        .filter(|name| !name.is_empty())
    }
}

#[cfg(target_os = "windows")]
mod windows_cred {
    use super::{PARTS, part_count, windows_target_name};
    use anyhow::{Context, Result, bail};
    use std::ptr;
    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
    };

    /// Windows Credential Manager caps blobs at 2,560 bytes (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
    const MAX_CHUNK: usize = 2048;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn wide_to_string(ptr: *const u16) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        String::from_utf16(slice).ok().filter(|s| !s.is_empty())
    }

    fn read_raw(service: &str, account: &str) -> Result<Option<Vec<u8>>> {
        let target = wide(&windows_target_name(service, account));
        let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is NUL-terminated UTF-16 and `cred_ptr` is freed via `CredFree`.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_NOT_FOUND {
                return Ok(None);
            }
            bail!("Windows Credential Manager could not read “{service}” (error {err})");
        }
        // SAFETY: Windows filled in `cred_ptr`, and it is freed after the last use.
        unsafe {
            let cred = &*cred_ptr;
            let blob = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize).to_vec()
            };
            CredFree(cred_ptr.cast());
            Ok(Some(blob))
        }
    }

    fn write_raw(service: &str, account: &str, bytes: &[u8]) -> Result<()> {
        let mut target = wide(&windows_target_name(service, account));
        let mut user = wide(account);
        let mut blob = bytes.to_vec();
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            Comment: ptr::null_mut(),
            LastWritten: windows_sys::Win32::Foundation::FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: if blob.is_empty() { ptr::null_mut() } else { blob.as_mut_ptr() },
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: ptr::null_mut(),
            TargetAlias: ptr::null_mut(),
            UserName: user.as_mut_ptr(),
        };
        // SAFETY: all pointers inside `cred` remain valid for the duration of `CredWriteW`.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            bail!("Windows Credential Manager could not save “{service}” (error {err})");
        }
        Ok(())
    }

    fn delete_raw(service: &str, account: &str) -> Result<bool> {
        let target = wide(&windows_target_name(service, account));
        // SAFETY: `target` is NUL-terminated UTF-16.
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_NOT_FOUND {
                return Ok(false);
            }
            bail!("Windows Credential Manager could not delete “{service}” (error {err})");
        }
        Ok(true)
    }

    /// The account that is meant: the first one of the service when none is named.
    fn which(service: &str, account: Option<&str>) -> Result<Option<String>> {
        match account {
            Some(account) => Ok(Some(account.into())),
            None => self::account(service),
        }
    }

    pub fn read(service: &str, account: Option<&str>) -> Result<Option<String>> {
        let Some(account) = which(service, account)? else { return Ok(None) };
        let Some(mut value) = read_raw(service, &account)? else { return Ok(None) };
        if let Some(parts) = part_count(&value) {
            value.clear();
            for part in 1..=parts {
                let next = read_raw(&format!("{service}#{part}"), &account)?;
                value.extend(next.with_context(|| format!("part {part} of “{service}” is missing; save it again"))?);
            }
        }
        String::from_utf8(value).map(Some).with_context(|| format!("“{service}” is not text"))
    }

    pub fn write(service: &str, account: &str, secret: &str) -> Result<()> {
        let old_parts = read_raw(service, account)?.and_then(|old| part_count(&old)).unwrap_or(0);
        let mut parts = 0;
        if secret.len() <= MAX_CHUNK {
            write_raw(service, account, secret.as_bytes())?;
        } else {
            for piece in secret.as_bytes().chunks(MAX_CHUNK) {
                parts += 1;
                write_raw(&format!("{service}#{parts}"), account, piece)?;
            }
            write_raw(service, account, format!("{PARTS}{parts}").as_bytes())?;
        }
        for stale in parts + 1..=old_parts {
            let _ = delete_raw(&format!("{service}#{stale}"), account);
        }
        Ok(())
    }

    pub fn delete(service: &str, account: Option<&str>) -> Result<bool> {
        let Some(account) = which(service, account)? else { return Ok(false) };
        let Some(value) = read_raw(service, &account)? else { return Ok(false) };
        for part in 1..=part_count(&value).unwrap_or(0) {
            let _ = delete_raw(&format!("{service}#{part}"), &account);
        }
        delete_raw(service, &account)
    }

    pub fn account(service: &str) -> Result<Option<String>> {
        Ok(names(service)?.into_iter().find(|(found, _)| found == service).map(|(_, account)| account))
    }

    pub fn names(start: &str) -> Result<Vec<(String, String)>> {
        let filter = wide(&format!("{}*", windows_target_name(start, "").trim_end_matches(':')));
        let mut count = 0u32;
        let mut creds: *mut *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `filter` is NUL-terminated UTF-16; returned array is freed with `CredFree`.
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut creds) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_NOT_FOUND {
                return Ok(Vec::new());
            }
            bail!("Windows Credential Manager could not list “{start}” (error {err})");
        }
        let mut found = Vec::new();
        unsafe {
            let items = std::slice::from_raw_parts(creds, count as usize);
            for &item in items {
                if item.is_null() {
                    continue;
                }
                let cred = &*item;
                if let (Some(target), Some(account)) = (wide_to_string(cred.TargetName), wide_to_string(cred.UserName))
                    && let Some(service) = target.strip_prefix("nb-code:").and_then(|rest| rest.split_once(':')).map(|(service, _)| service)
                    && let service = service.replace("%3A", ":").replace("%25", "%")
                    && service.starts_with(start)
                    // The parts of a long one aren't secrets of their own.
                    && !service.contains('#')
                {
                    found.push((service, account));
                }
            }
            CredFree(creds.cast());
        }
        Ok(found)
    }
}

#[cfg(target_os = "linux")]
mod linux_secret_service {
    use super::{parse_secret_tool_search, private_file};
    use anyhow::{Context, Result, bail};
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::OnceLock;

    fn has_dbus_session() -> bool {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()) {
            return true;
        }
        // SAFETY: always succeeds and touches no memory.
        let uid = unsafe { libc::getuid() };
        Path::new(&format!("/run/user/{uid}/bus")).exists()
    }

    /// `secret-tool` waits for as long as a dialog of the keyring is open, and without a desktop nobody answers it.
    fn secret_tool(seconds: &str) -> Command {
        let mut command = Command::new("timeout");
        command.args([seconds, "secret-tool"]).stdin(Stdio::null());
        command
    }

    fn store(seconds: &str, service: &str, account: &str, secret: &str) -> Result<()> {
        let label = format!("NB Code: {service}");
        let mut child = secret_tool(seconds)
            .args(["store", "--label", &label, "application", "nb-code", "service", service, "account", account])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not run secret-tool")?;
        // Never pass secret values in command-line arguments.
        child.stdin.take().expect("stdin is piped").write_all(secret.as_bytes())?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            let why = if out.status.code() == Some(124) { "the keyring did not answer" } else { said.trim() };
            bail!("Linux Secret Service could not save “{service}”: {why}");
        }
        Ok(())
    }

    /// Whether a keyring takes what is saved. Servers often have the tool and nothing behind it, or a keyring that
    /// nobody can unlock. With a screen there is someone who can, and what they saved before is in there.
    pub fn available() -> bool {
        static ANSWERS: OnceLock<bool> = OnceLock::new();
        *ANSWERS.get_or_init(|| {
            if !has_dbus_session() || crate::find_cli("secret-tool").is_none() || find("nb-code-probe", None).is_err() {
                return false;
            }
            if ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty())) {
                return true;
            }
            let works = store("5", "nb-code-probe", "nb-code", "probe").is_ok();
            if works {
                let _ = secret_tool("5").args(["clear", "application", "nb-code", "service", "nb-code-probe"]).output();
            }
            works
        })
    }

    /// What was saved before this computer had a keyring is in the private file.
    pub fn read(service: &str, account: Option<&str>) -> Result<Option<String>> {
        Ok(find(service, account)?.or(private_file::read(service, account)?))
    }

    fn find(service: &str, account: Option<&str>) -> Result<Option<String>> {
        let mut cmd = secret_tool("60");
        cmd.args(["lookup", "application", "nb-code", "service", service]);
        if let Some(account) = account {
            cmd.args(["account", account]);
        }
        let out = cmd.output().context("could not run secret-tool")?;
        if out.status.success() {
            let value = String::from_utf8(out.stdout).with_context(|| format!("“{service}” is not text"))?;
            return Ok(Some(value));
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        if out.status.code() == Some(1) && stderr.trim().is_empty() {
            return Ok(None);
        }
        bail!("Linux Secret Service could not read “{service}”: {}", stderr.trim())
    }

    pub fn write(service: &str, account: &str, secret: &str) -> Result<()> {
        store("60", service, account, secret)?;
        private_file::delete(service, Some(account))?;
        Ok(())
    }

    pub fn delete(service: &str, account: Option<&str>) -> Result<bool> {
        let was_in_file = private_file::delete(service, account)?;
        if find(service, account)?.is_none() {
            return Ok(was_in_file);
        }
        let mut cmd = secret_tool("60");
        cmd.args(["clear", "application", "nb-code", "service", service]);
        if let Some(account) = account {
            cmd.args(["account", account]);
        }
        let out = cmd.output().context("could not run secret-tool")?;
        if !out.status.success() {
            bail!("Linux Secret Service could not delete “{service}”: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(true)
    }

    pub fn account(service: &str) -> Result<Option<String>> {
        Ok(names(service)?.into_iter().find(|(svc, _)| svc == service).map(|(_, acc)| acc))
    }

    pub fn names(start: &str) -> Result<Vec<(String, String)>> {
        let out = secret_tool("60").args(["search", "--all", "application", "nb-code"]).output().context("could not run secret-tool")?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if out.status.code() == Some(1) && stderr.trim().is_empty() {
                return private_file::names(start);
            }
            bail!("Linux Secret Service could not list “{start}”: {}", stderr.trim());
        }
        let listed = [out.stdout, out.stderr].map(|text| String::from_utf8_lossy(&text).into_owned()).join("\n");
        let mut found = parse_secret_tool_search(&listed, start);
        found.extend(private_file::names(start)?);
        found.sort();
        found.dedup();
        Ok(found)
    }
}

mod private_file {
    use crate::files::write_without_copy;
    use anyhow::{Context, Result};
    use serde::{Deserialize, Serialize};
    use std::path::PathBuf;
    use std::sync::Mutex;

    static LOCK: Mutex<()> = Mutex::new(());

    #[derive(Serialize, Deserialize)]
    struct Saved {
        service: String,
        account: String,
        secret: String,
    }

    impl Saved {
        fn is(&self, service: &str, account: Option<&str>) -> bool {
            self.service == service && account.is_none_or(|a| a == self.account)
        }
    }

    fn path() -> PathBuf {
        crate::nb_home_dir().join("secrets.json")
    }

    fn load() -> Result<Vec<Saved>> {
        match std::fs::read(path()) {
            // The parser's message can quote what it read, so it is left out.
            Ok(raw) => serde_json::from_slice(&raw).map_err(|_| anyhow::anyhow!("{} is damaged; fix it or move it away", path().display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e).with_context(|| format!("could not read {}", path().display())),
        }
    }

    fn change<T>(edit: impl FnOnce(&mut Vec<Saved>) -> T) -> Result<T> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = load()?;
        let result = edit(&mut all);
        write_without_copy(&path(), &all)?;
        Ok(result)
    }

    pub fn read(service: &str, account: Option<&str>) -> Result<Option<String>> {
        Ok(load()?.into_iter().find(|s| s.is(service, account)).map(|s| s.secret))
    }

    pub fn write(service: &str, account: &str, secret: &str) -> Result<()> {
        change(|all| {
            all.retain(|s| !s.is(service, Some(account)));
            all.push(Saved { service: service.into(), account: account.into(), secret: secret.into() });
        })
    }

    pub fn delete(service: &str, account: Option<&str>) -> Result<bool> {
        if read(service, account)?.is_none() {
            return Ok(false);
        }
        change(|all| all.retain(|s| !s.is(service, account)))?;
        Ok(true)
    }

    pub fn account(service: &str) -> Result<Option<String>> {
        Ok(load()?.into_iter().find(|s| s.is(service, None)).map(|s| s.account))
    }

    pub fn names(start: &str) -> Result<Vec<(String, String)>> {
        Ok(load()?.into_iter().filter(|s| s.service.starts_with(start)).map(|s| (s.service, s.account)).collect())
    }
}

#[cfg(test)]
mod tests {
    /// Behaves like `/usr/bin/security` in Apple's published source: stdin lines are cut at 4,095
    /// characters, a last line without a newline is ignored, and `-w` prints hex without a marker.
    /// It also refuses secrets in its arguments.
    #[cfg(unix)]
    pub const FAKE_SECURITY: &str = r#"
import json, os, shlex, sys
path = os.environ["NB_FAKE_KEYCHAIN"]
items = json.load(open(path)) if os.path.exists(path) else []
args = sys.argv[1:]
def option(args, flag):
    return args[args.index(flag) + 1] if flag in args else None
def find(args):
    s, a = option(args, "-s"), option(args, "-a")
    return next((i for i in items if i[0] == s and a in (None, i[1])), None)
if args == ["-i"]:
    raw = sys.stdin.buffer.read().decode()
    code = 0
    while "\n" in raw:
        cut = min(raw.index("\n"), 4095)
        line, raw = raw[:cut], raw[cut:].removeprefix("\n")
        args = shlex.split(line)
        code = 0
        if args[:2] != ["add-generic-password", "-U"]:
            code = 1
            continue
        old = find(args)
        if old: items.remove(old)
        items.append([option(args, "-s"), option(args, "-a"), option(args, "-X")])
    json.dump(items, open(path, "w"))
    sys.exit(code)
assert "-X" not in args and args.count("-w") + args.count("-g") <= 1 and args[-1] != "-p"
def name(what, text):
    shown = f'"{text}"' if text.isascii() else f'0x{text.encode().hex().upper()}  "?"'
    print(f'    "{what}"<blob>={shown}')
if args == ["dump-keychain"]:
    for item in items:
        print('keychain: "login.keychain-db"\nattributes:')
        name("acct", item[1])
        name("svce", item[0])
    sys.exit(0)
item = find(args)
if item is None:
    sys.exit(44)
if args[0] == "delete-generic-password":
    items.remove(item)
    json.dump(items, open(path, "w"))
    sys.exit(0)
data = bytes.fromhex(item[2])
plain = all(32 <= b <= 126 for b in data)
if "-w" in args:
    print(data.decode() if plain else data.hex())
else:
    name("acct", item[1])
    if "-g" in args:
        print("password: " + (f'"{data.decode()}"' if plain else f'0x{data.hex().upper()}  "?"'), file=sys.stderr)
"#;

    #[cfg(unix)]
    #[test]
    fn the_mac_keychain_returns_every_kind_of_secret_unchanged() {
        use super::security_tool as mac;
        let path = std::env::temp_dir().join(format!("nb-fake-keychain-{}", std::process::id()));
        // SAFETY: only this test reads the variable, and only in child processes.
        unsafe { std::env::set_var("NB_FAKE_KEYCHAIN", &path) };
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", "MIIEvQ+/\n".repeat(300));
        for secret in [
            "sk-ant-api03-plain",
            "deadbeefcafe0123456789abcdef0123456789abcdef0123456789abcdefabcd",
            "pässwörd 🔑",
            "quotes \" and \\ and $(id) `id`",
            pem.as_str(),
            "short again",
        ] {
            mac::write("dev.nbcode.test one", "me \"quoted\"", secret).unwrap();
            assert_eq!(mac::read("dev.nbcode.test one", None).unwrap().as_deref(), Some(secret));
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap().matches("dev.nbcode.test one").count(), 1, "old parts are gone");
        assert_eq!(mac::account("dev.nbcode.test one").unwrap().as_deref(), Some("me \"quoted\""));

        mac::write("site", "zoë@example.com", &pem).unwrap();
        assert_eq!(mac::account("site").unwrap().as_deref(), Some("zoë@example.com"));
        assert_eq!(mac::names("si").unwrap(), [("site".to_string(), "zoë@example.com".to_string())], "once, although it has several parts");
        assert_eq!(mac::read("site", Some("someone else")).unwrap(), None);
        assert!(mac::delete("site", None).unwrap());
        assert!(!mac::delete("site", None).unwrap());
        assert!(!std::fs::read_to_string(&path).unwrap().contains("site"), "every part is deleted");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn names_that_would_start_another_keychain_command_are_refused() {
        for (service, account) in [("a\ndelete-generic-password -s b", "me"), ("a", "me\r\n"), ("", "me"), ("a", "")] {
            assert!(super::write(service, account, "secret").is_err());
        }
    }

    #[test]
    fn parses_linux_secret_tool_search_and_windows_targets() {
        let sample = "\
[/org/freedesktop/secrets/collection/login/1]
label = NB Code: dev.nbcode.openai
attribute.application = nb-code
attribute.service = dev.nbcode.openai
attribute.account = default
[/org/freedesktop/secrets/collection/login/2]
label = NB Code: other.key
attribute.application = nb-code
attribute.service = other.key
attribute.account = me
";
        assert_eq!(super::parse_secret_tool_search(sample, "dev.nbcode."), vec![("dev.nbcode.openai".into(), "default".into())]);
        assert_eq!(super::windows_target_name("dev.nbcode.openai", "me"), "nb-code:dev.nbcode.openai:me");
        assert_ne!(super::windows_target_name("a:b", "c"), super::windows_target_name("a", "b:c"));
        assert_eq!(super::part_count(b"nb-code-parts:3"), Some(3));
        assert_eq!(super::part_count(b"plain-secret"), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_credential_manager_keeps_the_accounts_of_a_service_apart() {
        use super::windows_cred as store;
        let service = format!("dev.nbcode.test:{}", crate::new_id("kc"));
        // Whoever signed in over SSH has no Credential Manager.
        if let Err(error) = store::write(&service, "ONE", "first") {
            assert!(error.to_string().contains("error 1312"), "{error}");
            return println!("not checked: this session has no Credential Manager");
        }
        let long = "pässwörd 🔑\n".repeat(600);
        store::write(&service, "TWO", &long).unwrap();
        let read = |account| store::read(&service, account).unwrap();
        assert_eq!((read(Some("ONE")).as_deref(), read(Some("TWO")).as_deref()), (Some("first"), Some(long.as_str())));
        assert!(read(None).is_some() && read(Some("other")).is_none());
        let mut names = store::names(&service).unwrap();
        names.sort();
        assert_eq!(names, ["ONE", "TWO"].map(|account| (service.clone(), account.to_string())));
        assert!(store::delete(&service, Some("TWO")).unwrap() && !store::delete(&service, Some("TWO")).unwrap());
        assert_eq!(read(Some("ONE")).as_deref(), Some("first"), "the other one stays");
        assert!(store::delete(&service, None).unwrap());
        assert_eq!(store::names("dev.nbcode.test:").unwrap().iter().filter(|(name, _)| name.starts_with(&service)).count(), 0);
    }

    #[test]
    fn trial_mode_uses_private_file_round_trip() {
        let svc = format!("dev.nbcode.test.{}", crate::new_id("kc"));
        super::write(&svc, "alice", "s3cr3t-value").unwrap();
        assert_eq!(super::read(&svc, Some("alice")).unwrap().as_deref(), Some("s3cr3t-value"));
        assert_eq!(super::read(&svc, Some("bob")).unwrap(), None);
        assert_eq!(super::account(&svc).unwrap().as_deref(), Some("alice"));
        assert!(super::names(&svc).unwrap().contains(&(svc.clone(), "alice".into())));
        assert!(super::delete(&svc, Some("alice")).unwrap());
        assert!(!super::delete(&svc, Some("alice")).unwrap());
    }
}

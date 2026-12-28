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
    use super::private_file;
    use anyhow::{Context, Result, anyhow};
    use secret_service::{EncryptionType, Error, SecretService};
    use std::cell::LazyCell;
    use std::collections::HashMap;
    use std::sync::OnceLock;
    use std::time::Duration;

    /// A keyring can open a dialog first, which asks for its password.
    const WITH_DIALOG: Duration = Duration::from_secs(60);
    const WITHOUT_DIALOG: Duration = Duration::from_secs(5);

    /// Gives up after `wait`, because without a desktop nobody answers a dialog.
    fn ask<T: Send>(what: &str, wait: Duration, question: impl AsyncFnOnce(&SecretService) -> Result<T> + Send) -> Result<T> {
        // The caller's thread can already be running async code, and then it can't wait for more of it.
        let answer = std::thread::scope(|scope| {
            let asked = scope.spawn(|| {
                tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
                    let answer = async { question(&SecretService::connect(EncryptionType::Dh).await?).await };
                    tokio::time::timeout(wait, answer).await.context("the keyring did not answer")?
                })
            });
            asked.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
        answer.map_err(|why: anyhow::Error| anyhow!("Linux Secret Service could not {what}: {why}"))
    }

    /// What `secret-tool` calls them too, so it finds the same secrets.
    fn attributes<'a>(service: &'a str, account: Option<&'a str>) -> HashMap<&'a str, &'a str> {
        let mut all = HashMap::from([("application", "nb-code"), ("service", service)]);
        all.extend(account.map(|account| ("account", account)));
        all
    }

    /// Whether a keyring takes what is saved. Servers often have one that nobody can unlock. With a screen there is
    /// someone who can, and what they saved before is in there.
    pub fn available() -> bool {
        static ANSWERS: OnceLock<bool> = OnceLock::new();
        *ANSWERS.get_or_init(|| {
            const PROBE: &str = "nb-code-probe";
            let has_screen =
                ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
            let wait = if has_screen { WITH_DIALOG } else { WITHOUT_DIALOG };
            let works = find(wait, PROBE, None).is_ok() && (has_screen || store(wait, PROBE, "nb-code", "probe").is_ok());
            if works {
                if !has_screen {
                    let _ = remove(wait, PROBE, None);
                }
                move_in();
            }
            works
        })
    }

    /// What was saved while there was no keyring is in the private file. It stays there while the keyring is locked:
    /// nobody expects a dialog about keys that they are not using.
    fn move_in() {
        let is_open = LazyCell::new(|| {
            ask("say whether it is open", WITHOUT_DIALOG, async |keyring| Ok(!keyring.get_default_collection().await?.is_locked().await?))
                .unwrap_or(false)
        });
        let _ = private_file::hand_over(|service, account, secret| {
            *is_open
                && store(WITHOUT_DIALOG, service, account, secret).is_ok()
                && find(WITHOUT_DIALOG, service, Some(account)).is_ok_and(|found| found.as_deref() == Some(secret))
        });
    }

    fn find(wait: Duration, service: &str, account: Option<&str>) -> Result<Option<String>> {
        ask(&format!("read “{service}”"), wait, async |keyring| {
            let found = keyring.search_items(attributes(service, account)).await?;
            let Some(item) = found.unlocked.first().or(found.locked.first()) else { return Ok(None) };
            item.unlock().await?;
            Ok(Some(String::from_utf8(item.get_secret().await?).ok().context("it is not text")?))
        })
    }

    fn store(wait: Duration, service: &str, account: &str, secret: &str) -> Result<()> {
        ask(&format!("save “{service}”"), wait, async |keyring| {
            let collection = match keyring.get_default_collection().await {
                Err(Error::NoResult) => keyring.create_collection("Default keyring", "default").await?,
                found => found?,
            };
            collection.unlock().await?;
            let label = format!("NB Code: {service}");
            collection.create_item(&label, attributes(service, Some(account)), secret.as_bytes(), true, "text/plain").await?;
            Ok(())
        })
    }

    fn remove(wait: Duration, service: &str, account: Option<&str>) -> Result<bool> {
        ask(&format!("delete “{service}”"), wait, async |keyring| {
            let found = keyring.search_items(attributes(service, account)).await?;
            for item in found.unlocked.iter().chain(&found.locked) {
                item.unlock().await?;
                item.delete().await?;
            }
            Ok(!found.unlocked.is_empty() || !found.locked.is_empty())
        })
    }

    /// What the keyring did not take is still in the private file, and newer than what it has.
    pub fn read(service: &str, account: Option<&str>) -> Result<Option<String>> {
        match private_file::read(service, account)? {
            None => find(WITH_DIALOG, service, account),
            secret => Ok(secret),
        }
    }

    pub fn write(service: &str, account: &str, secret: &str) -> Result<()> {
        store(WITH_DIALOG, service, account, secret)?;
        private_file::delete(service, Some(account))?;
        move_in();
        Ok(())
    }

    pub fn delete(service: &str, account: Option<&str>) -> Result<bool> {
        let was_in_file = private_file::delete(service, account)?;
        Ok(remove(WITH_DIALOG, service, account)? || was_in_file)
    }

    pub fn account(service: &str) -> Result<Option<String>> {
        Ok(names(service)?.into_iter().find(|(name, _)| name == service).map(|(_, account)| account))
    }

    pub fn names(start: &str) -> Result<Vec<(String, String)>> {
        let mut found = ask("list what is saved", WITH_DIALOG, async |keyring| {
            let items = keyring.search_items(HashMap::from([("application", "nb-code")])).await?;
            let mut found = Vec::new();
            for item in items.unlocked.iter().chain(&items.locked) {
                let mut attributes = item.get_attributes().await?;
                found.extend(attributes.remove("service").zip(attributes.remove("account")));
            }
            Ok(found)
        })?;
        found.retain(|(service, _)| service.starts_with(start));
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
        std::fs::create_dir_all(crate::nb_home_dir())?;
        // Another NB Code may be saving too. The system gives the lock back when a process ends, however it ends.
        let lock = std::fs::File::create(path().with_extension("lock"))?;
        lock.lock().context("could not wait for another NB Code that is saving a key")?;
        let mut all = load()?;
        let result = edit(&mut all);
        write_without_copy(&path(), &all)?;
        Ok(result)
    }

    /// Offers everything in here to `takes`, and keeps only what it did not take.
    #[cfg(target_os = "linux")]
    pub fn hand_over(mut takes: impl FnMut(&str, &str, &str) -> bool) -> Result<()> {
        if load()?.is_empty() {
            return Ok(());
        }
        change(|all| all.retain(|saved| !takes(&saved.service, &saved.account, &saved.secret)))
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
    fn windows_names_and_parts_are_told_apart() {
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

    #[test]
    fn processes_that_save_at_once_lose_nothing() {
        const WRITER: &str = "NB_TEST_KEY_WRITER";
        let start = "dev.nbcode.test.at-once.";
        if let Ok(writer) = std::env::var(WRITER) {
            return (0..10).for_each(|n| super::write(&format!("{start}{writer}"), &n.to_string(), "a key").unwrap());
        }
        let started = ["a", "b", "c", "d"].map(|writer| {
            let mut again = std::process::Command::new(std::env::current_exe().unwrap());
            again.args(["--exact", "keychain::tests::processes_that_save_at_once_lose_nothing"]).env(WRITER, writer).spawn().unwrap()
        });
        for mut writer in started {
            assert!(writer.wait().unwrap().success());
        }
        let saved = super::names(start).unwrap();
        assert_eq!(saved.len(), 40);
        for (service, account) in saved {
            assert!(super::delete(&service, Some(&account)).unwrap());
        }
    }

    /// With a real keyring, on a bus of its own. This process has neither, so the test starts itself again with both.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_linux_keyring_keeps_secrets_and_takes_over_those_in_the_file() {
        use super::{linux_secret_service as keyring, private_file};
        const INSIDE: &str = "NB_TEST_IN_KEYRING";
        if std::env::var_os(INSIDE).is_none() {
            if ["dbus-run-session", "gnome-keyring-daemon"].iter().any(|name| crate::find_cli(name).is_none()) {
                return println!("not checked: this computer has no keyring to try");
            }
            let home = std::env::temp_dir().join(crate::new_id("keyring"));
            std::fs::create_dir(&home).unwrap();
            let done = std::process::Command::new("dbus-run-session")
                .args(["sh", "-c", r#"printf secret | gnome-keyring-daemon --unlock --components=secrets && exec "$0" --exact "$1""#])
                .arg(std::env::current_exe().unwrap())
                .arg("keychain::tests::a_linux_keyring_keeps_secrets_and_takes_over_those_in_the_file")
                .envs(["HOME", "XDG_RUNTIME_DIR", "XDG_DATA_HOME", "NB_CODE_HOME"].map(|name| (name, &home)))
                .env(INSIDE, "1")
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .status();
            // The keyring may still be ending in there.
            let _ = std::fs::remove_dir_all(home);
            return assert!(done.unwrap().success());
        }
        let read = |service, account| keyring::read(service, account).unwrap();
        let long = "pässwörd 🔑\n".repeat(600);
        private_file::write("dev.nbcode.one", "me", &long).unwrap();
        private_file::write("dev.nbcode.two", "me", "from the file").unwrap();
        assert!(keyring::available());
        assert_eq!(private_file::names("").unwrap(), [], "nothing stays in the file");
        assert_eq!(read("dev.nbcode.one", Some("me")).as_deref(), Some(long.as_str()));

        keyring::write("dev.nbcode.two", "me", "replaced").unwrap();
        keyring::write("dev.nbcode.two", "you", "yours").unwrap();
        assert_eq!(
            (read("dev.nbcode.two", Some("me")).as_deref(), read("dev.nbcode.two", Some("you")).as_deref()),
            (Some("replaced"), Some("yours"))
        );
        assert!(read("dev.nbcode.two", None).is_some() && read("dev.nbcode.two", Some("nobody")).is_none());
        let named = |service: &str, account: &str| (service.to_string(), account.to_string());
        assert_eq!(keyring::names("dev.nbcode.t").unwrap(), [named("dev.nbcode.two", "me"), named("dev.nbcode.two", "you")]);
        assert_eq!(keyring::account("dev.nbcode.one").unwrap().as_deref(), Some("me"));

        private_file::write("dev.nbcode.two", "me", "saved over SSH").unwrap();
        assert_eq!(read("dev.nbcode.two", Some("me")).as_deref(), Some("saved over SSH"), "the file has the newer one");
        assert!(keyring::delete("dev.nbcode.two", Some("me")).unwrap() && !keyring::delete("dev.nbcode.two", Some("me")).unwrap());
        assert_eq!(read("dev.nbcode.two", None).as_deref(), Some("yours"), "the other one stays");

        // Most callers run async code.
        let runtime = tokio::runtime::Runtime::new().unwrap();
        assert!(runtime.block_on(async { keyring::read("dev.nbcode.one", None) }).unwrap().is_some());
    }
}

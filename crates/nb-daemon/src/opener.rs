//! Hands web addresses, files and folders to the owner's own apps. What to open can come from a model's
//! reply, and opening some files runs them, so those are only shown in their folder.

use anyhow::{Context, Result, bail};
use reqwest::Url;
#[cfg(not(windows))]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Types that start a program, change the system or lead somewhere else when they are opened.
const LAUNCHERS: &[&str] = &[
    "action",
    "app",
    "appimage",
    "command",
    "desktop",
    "fileloc",
    "inetloc",
    "jar",
    "jnlp",
    "mobileconfig",
    "mpkg",
    "pkg",
    "prefpane",
    "pyw",
    "scpt",
    "scptd",
    "terminal",
    "tool",
    "url",
    "webloc",
    "workflow",
];

/// More files that start something there. Elsewhere, and for folders, these are ordinary names: `example.com`, `news.ws`.
const WINDOWS_LAUNCHERS: &[&str] = &[
    "application",
    "appref-ms",
    "bash",
    "bat",
    "chm",
    "cmd",
    "com",
    "cpl",
    "diagcab",
    "exe",
    "hta",
    "js",
    "jse",
    "library-ms",
    "lnk",
    "msc",
    "msi",
    "msp",
    "msu",
    "pif",
    "pl",
    "ps1",
    "py",
    "pyc",
    "pyz",
    "pyzw",
    "rb",
    "reg",
    "scf",
    "scr",
    "search-ms",
    "settingcontent-ms",
    "sh",
    "vb",
    "vbe",
    "vbs",
    "ws",
    "wsf",
    "wsh",
];

pub fn web_address(text: &str) -> Option<Url> {
    Url::parse(text.trim()).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

pub async fn open_web(url: &Url) -> Result<()> {
    #[cfg(windows)]
    {
        shell_execute(url.as_str().into(), None).await
    }
    #[cfg(not(windows))]
    {
        run(&[url.as_str().as_ref()]).await
    }
}

/// Opens a file or folder, or shows it in its folder. Says which of the two happened.
pub async fn open_path(path: &Path, app: Option<&str>, reveal: bool) -> Result<bool> {
    let path = &path.canonicalize()?;
    let reveal = runs_when_opened(path) || (reveal && path.is_file());
    #[cfg(windows)]
    {
        // Explorer and most apps don't know the `\\?\` that `canonicalize` puts in front.
        let full = path.to_string_lossy();
        let path = full.strip_prefix(r"\\?\UNC\").map(|share| format!(r"\\{share}"));
        let path = path.unwrap_or_else(|| full.strip_prefix(r"\\?\").unwrap_or(&full).to_string());
        match app {
            _ if reveal => shell_execute("explorer.exe".into(), Some(format!("/select,\"{path}\""))).await?,
            Some(app) => shell_execute(app.into(), Some(format!("\"{path}\""))).await?,
            None => shell_execute(path, None).await?,
        }
        Ok(reveal)
    }
    #[cfg(not(windows))]
    {
        match (app, path.parent()) {
            (_, Some(folder)) if reveal && !cfg!(target_os = "macos") => run(&[folder.as_ref()]).await?,
            _ if reveal => run(&["-R".as_ref(), path.as_ref()]).await?,
            (Some(app), _) => run(&["-a".as_ref(), app.as_ref(), path.as_ref()]).await?,
            _ => run(&[path.as_ref()]).await?,
        }
        Ok(reveal)
    }
}

/// What a double-click in the Explorer does. No shell reads the text, so a name can't bring a command along.
#[cfg(windows)]
async fn shell_execute(file: String, args: Option<String>) -> Result<()> {
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let code = tokio::task::spawn_blocking(move || {
        let (file, args) = (wide(&file), args.as_deref().map(wide));
        let args = args.as_ref().map_or(std::ptr::null(), |args| args.as_ptr());
        // SAFETY: all texts end with a zero and live until the call returns.
        unsafe { ShellExecuteW(std::ptr::null_mut(), std::ptr::null(), file.as_ptr(), args, std::ptr::null(), SW_SHOWNORMAL) as isize }
    })
    .await?;
    if code <= 32 {
        bail!("Windows could not open it (error {code})");
    }
    Ok(())
}

/// Puts a file or folder itself on the clipboard, as copying it in the Finder does.
pub async fn copy_file(path: &Path) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("Copying files works only on a Mac so far");
    }
    const SCRIPT: &str = "ObjC.import('AppKit'); function run([path, name]) {
        const board = name ? $.NSPasteboard.pasteboardWithName(name) : $.NSPasteboard.generalPasteboard;
        board.clearContents;
        if (!board.writeObjects($([$.NSURL.fileURLWithPath(path)]))) throw new Error('the clipboard did not take it');
    }";
    let mut copies = tokio::process::Command::new("/usr/bin/osascript");
    copies.args(["-l", "JavaScript", "-e", SCRIPT]).arg(path.canonicalize()?);
    if nb_core::is_trial() {
        copies.arg(TRIAL_CLIPBOARD);
    }
    let done = copies.kill_on_drop(true).output().await.context("could not run osascript")?;
    if !done.status.success() {
        bail!("{}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(())
}

/// What is on the user's own clipboard stays there while NB Code is only tried out.
const TRIAL_CLIPBOARD: &str = "nb-code-trial";

fn runs_when_opened(path: &Path) -> bool {
    let extension = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
    #[cfg(unix)]
    let is_program = || path.is_file() && path.metadata().is_ok_and(|file| file.permissions().mode() & 0o111 != 0);
    #[cfg(not(unix))]
    let is_program = || false;
    match extension {
        Some(extension) if cfg!(windows) && path.is_file() && WINDOWS_LAUNCHERS.contains(&extension.as_str()) => true,
        Some(extension) => LAUNCHERS.contains(&extension.as_str()) || path.join("Contents").is_dir(),
        None => is_program(),
    }
}

#[cfg(not(windows))]
async fn run(args: &[&OsStr]) -> Result<()> {
    let opener = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
    let done = tokio::process::Command::new(opener).args(args).output().await.with_context(|| format!("could not run {opener}"))?;
    if !done.status.success() {
        bail!("{opener} failed: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_are_web_addresses() {
        for good in ["https://example.com/keys?a=b", "http://127.0.0.1:5173/", " https://example.com "] {
            assert!(web_address(good).is_some(), "{good}");
        }
        for bad in
            ["file:///Applications/Calculator.app", "javascript:alert(1)", "vscode://x", "ssh://-oProxyCommand=x", "/tmp/a", "-a", ""]
        {
            assert!(web_address(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn programs_are_told_from_documents() {
        let root = std::env::temp_dir().join(nb_core::new_id("opener"));
        std::fs::create_dir_all(root.join("Evil.app/Contents/MacOS")).unwrap();
        std::fs::create_dir_all(root.join("Quiet.plugin/Contents")).unwrap();
        std::fs::create_dir_all(root.join("project.v2/src")).unwrap();
        let file = |name: &str, _mode: u32| {
            std::fs::write(root.join(name), "echo hi").unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(root.join(name), std::fs::Permissions::from_mode(_mode)).unwrap();
        };
        for (name, mode) in [
            ("run.command", 0o644),
            ("Setup.PKG", 0o644),
            ("Read me.webloc", 0o644),
            ("a.url", 0o644),
            ("a.jnlp", 0o644),
            ("a.pyw", 0o644),
            ("installer.exe", 0o644),
            ("run.bat", 0o644),
            ("script.ps1", 0o644),
            ("shortcut.lnk", 0o644),
            ("tool", 0o755),
            ("notes.txt", 0o755),
            ("build.sh", 0o755),
            ("LICENSE", 0o644),
        ] {
            file(name, mode);
        }
        for runs in ["Evil.app", "Quiet.plugin", "run.command", "Setup.PKG", "Read me.webloc", "a.url", "a.jnlp", "a.pyw"] {
            assert!(runs_when_opened(&root.join(runs)), "{runs}");
        }
        #[cfg(unix)]
        assert!(runs_when_opened(&root.join("tool")));
        for runs_on_windows in ["build.sh", "installer.exe", "run.bat", "script.ps1", "shortcut.lnk"] {
            assert_eq!(runs_when_opened(&root.join(runs_on_windows)), cfg!(windows), "{runs_on_windows}");
        }
        for folder in ["example.com", "news.ws", "build.sh.d"] {
            std::fs::create_dir(root.join(folder)).unwrap();
            assert!(!runs_when_opened(&root.join(folder)), "{folder} is a folder");
        }
        for safe in ["", "project.v2", "notes.txt", "LICENSE"] {
            assert!(!runs_when_opened(&root.join(safe)), "{safe}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}

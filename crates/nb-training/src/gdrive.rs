use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveSyncStatus {
    /// Whether finished turns are kept at the moment.
    pub capture_enabled: bool,
    /// Whether copies leave the default folder: a chosen local folder or an rclone remote.
    pub upload_enabled: bool,
    /// "local", "folder", or "rclone".
    #[serde(default)]
    pub destination: String,
    pub local_dir: String,
    #[serde(default)]
    pub local_export_folder: String,
    pub remote_target: String,
    pub rclone_available: bool,
    #[serde(default)]
    pub rclone_remotes: Vec<String>,
    pub total_records: i64,
    pub synced_records: i64,
    pub pending_records: i64,
    pub open_weight_trainable: i64,
    pub frontier_eval_only: i64,
    pub shard_count: usize,
    pub local_bytes: u64,
    pub last_sync_at: Option<String>,
    pub last_sync_ok: bool,
    pub last_message: Option<String>,
}

/// Uploading a first batch over a slow connection takes a while.
const TIME_LIMIT: Duration = Duration::from_secs(20 * 60);

pub fn rclone_binary() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin"));
    // An app started from an icon has a short PATH, without the usual places for tools.
    let usual = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from);
    home.into_iter().chain(usual).map(|dir| dir.join("rclone")).find(|path| path.is_file())
}

/// The remotes that rclone is set up for, such as `gdrive:`. Empty when it can't say.
pub async fn rclone_remotes() -> Vec<String> {
    let Some(rclone) = rclone_binary() else { return vec![] };
    let listed = Command::new(rclone).arg("listremotes").stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output();
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(5), listed).await else { return vec![] };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut remotes: Vec<String> = text.lines().map(str::trim).filter(|line| line.ends_with(':')).map(String::from).collect();
    remotes.sort();
    remotes
}

/// Copies the kept turns from `from` to the folder `to`. Never deletes anything there.
pub fn copy_to_folder(from: &Path, to: &Path) -> Result<String> {
    if !to.is_absolute() {
        bail!("Enter the folder in full, starting with /.");
    }
    // A drive that isn't connected must not become a folder on this one.
    let Some(there) = std::iter::once(to).chain(to.parent()).find(|folder| folder.is_dir()) else {
        bail!("{} isn't there. Connect the drive or create the folder first.", to.display());
    };
    if from.canonicalize().is_ok_and(|from| there.canonicalize().is_ok_and(|there| there.starts_with(from))) {
        bail!("The chats are kept in {} already. Choose another folder for the copies.", from.display());
    }
    std::fs::create_dir_all(to).with_context(|| format!("{} can't be created", to.display()))?;
    let mut copied = 0;
    for entry in walkdir::WalkDir::new(from).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() || !entry.path().to_string_lossy().ends_with(".jsonl.gz") {
            continue;
        }
        let target = to.join(entry.path().strip_prefix(from)?);
        let is_there = match (entry.metadata(), std::fs::metadata(&target)) {
            (Ok(kept), Ok(copy)) => kept.len() == copy.len() && copy.modified()? >= kept.modified()?,
            _ => false,
        };
        if is_there {
            continue;
        }
        if let Some(folder) = target.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // Put in place at once, so nobody finds half a file.
        let half = target.with_extension("part");
        std::fs::copy(entry.path(), &half)
            .and_then(|_| std::fs::rename(&half, &target))
            .inspect_err(|_| drop(std::fs::remove_file(&half)))
            .with_context(|| format!("{} can't be written", target.display()))?;
        copied += 1;
    }
    Ok(match copied {
        0 => format!("Everything is in {} already", to.display()),
        1 => format!("Copied 1 file to {}", to.display()),
        _ => format!("Copied {copied} files to {}", to.display()),
    })
}

/// Copies the kept turns to `folder`, an rclone address such as `gdrive:nb-code/training`, with the
/// user's own rclone setup.
pub async fn rclone_sync_to_drive(local_dir: &Path, folder: &str) -> Result<String> {
    let Some(rclone) = rclone_binary() else {
        bail!("rclone is not installed. Install it and connect it to your Drive, then try again.");
    };
    let copy = Command::new(rclone)
        .arg("copy")
        .args(["--transfers", "8", "--checkers", "16", "--drive-chunk-size", "8M", "--stats-one-line", "-v", "--"])
        .arg(local_dir)
        .arg(folder)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let Ok(done) = tokio::time::timeout(TIME_LIMIT, copy).await else {
        bail!("Copying to {folder} took too long and was stopped. The next copy goes on from there.");
    };
    let done = done.context("rclone could not be started")?;
    if done.status.success() {
        return Ok(format!("Copied to {folder}"));
    }
    let output = String::from_utf8_lossy(&done.stderr);
    let reason = output.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("it gave no reason");
    bail!("Copying to {folder} failed: {}", nb_core::redact_text(reason.trim()))
}

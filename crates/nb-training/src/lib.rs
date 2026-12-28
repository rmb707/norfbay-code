nb_core::these_are_tests!();

pub mod gdrive;

pub use gdrive::{DriveSyncStatus, copy_to_folder, rclone_remotes, rclone_sync_to_drive};

use anyhow::{Result, bail};
use chrono::Utc;
use flate2::Compression;
use flate2::write::GzEncoder;
use nb_core::settings::PrivacyConfig;
use nb_core::{Store, load_user_settings, new_id, redact_json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrainingCaptureInput {
    pub project_id: String,
    pub project_title: String,
    pub epoch_id: String,
    pub lane_id: Option<String>,
    pub agent_role: String,
    pub is_open_weight: bool,
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    pub node: Option<String>,
    pub system_prompt: String,
    pub user_prompt: String,
    pub reasoning: String,
    pub assistant_response: String,
    /// What the agent said about the work between its steps.
    pub notes: Vec<nb_core::work_log::WorkNote>,
    pub tool_trace: Vec<Value>,
    pub outcome: Option<String>, // "passed_gates" | "failed_gates" | "human_approved" | "human_steered" | "unverified"
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub cached_tokens: i64,
    pub latency_ms: i64,
}

/// Copies of finished turns for training a model, kept only while the user has that switched on in
/// Settings. Secrets are removed before anything is written. Turns answered by open-weight models are
/// kept apart from the rest, which may only be used for testing.
pub struct TrainingLake {
    pub root_dir: PathBuf,
    store: Store,
    write_lock: Mutex<()>,
    last_sync: Mutex<Option<DriveSyncStatus>>,
}

#[derive(PartialEq)]
enum ExportTarget<'a> {
    Folder(&'a str),
    Rclone(&'a str),
}

fn export_target(privacy: &PrivacyConfig) -> Option<ExportTarget<'_>> {
    match privacy.effective_destination() {
        "folder" => {
            let dir = privacy.local_export_folder.trim();
            (!dir.is_empty()).then_some(ExportTarget::Folder(dir))
        }
        "rclone" => {
            let folder = privacy.rclone_remote.trim();
            (!folder.is_empty()).then_some(ExportTarget::Rclone(folder))
        }
        _ => None,
    }
}

impl TrainingLake {
    pub fn new(store: Store) -> Self {
        Self { root_dir: nb_core::nb_home_dir().join("training"), store, write_lock: Mutex::new(()), last_sync: Mutex::new(None) }
    }

    /// Keeps a finished turn, if the user wants that.
    pub fn capture(&self, input: TrainingCaptureInput) {
        if !load_user_settings().privacy.local_training_capture {
            return;
        }
        if let Err(e) = self.keep(input) {
            tracing::warn!("a turn was not saved for training: {e}");
        }
    }

    fn keep(&self, input: TrainingCaptureInput) -> Result<()> {
        let id = new_id("trn");
        let provenance = if input.is_open_weight { "open_weight_trainable" } else { "frontier_eval_only" };
        let raw_record = json!({
            "id": id,
            "ts": Utc::now().to_rfc3339(),
            "schema": "nb-code-trajectory-v1",
            "provenance": provenance,
            "project_id": input.project_id,
            "project_title": input.project_title,
            "epoch_id": input.epoch_id,
            "lane_id": input.lane_id,
            "agent_role": input.agent_role,
            "provider_id": input.provider_id,
            "model": input.model,
            "effort": input.effort,
            "node": input.node,
            "outcome": input.outcome.clone().unwrap_or_else(|| "unverified".into()),
            "metrics": {
                "tokens_in": input.tokens_in,
                "tokens_out": input.tokens_out,
                "cached_tokens": input.cached_tokens,
                "latency_ms": input.latency_ms,
            },
            "messages": [
                { "role": "system", "content": input.system_prompt },
                { "role": "user", "content": input.user_prompt },
                {
                    "role": "assistant",
                    "reasoning": if input.reasoning.is_empty() { Value::Null } else { json!(input.reasoning) },
                    "content": input.assistant_response
                }
            ],
            "notes": input.notes,
            "tool_trace": input.tool_trace
        });

        let serialized = serde_json::to_string(&redact_json(&raw_record))?;

        let shard_dir = self.root_dir.join(provenance);
        {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder.create(&shard_dir)?;
        }
        let day = Utc::now().format("%Y-%m-%d").to_string();
        let shard_path = shard_dir.join(format!("{day}.jsonl.gz"));

        {
            let _guard = self.write_lock.lock().expect("training lock poisoned");
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            options.mode(0o600);
            let file = options.open(&shard_path)?;
            let mut enc = GzEncoder::new(file, Compression::default());
            enc.write_all(serialized.as_bytes())?;
            enc.write_all(b"\n")?;
            enc.finish()?;
        }

        self.store.insert_training_record(
            &id,
            &input.project_id,
            &input.epoch_id,
            input.lane_id.as_deref(),
            provenance,
            &input.provider_id,
            &input.model,
            input.outcome.as_deref(),
            Some(&shard_path.display().to_string()),
        )
    }

    pub fn status(&self) -> DriveSyncStatus {
        let (total, synced, open_weight, frontier_eval) = self.store.training_counts().unwrap_or((0, 0, 0, 0));
        let mut local_bytes = 0u64;
        let mut shard_count = 0usize;
        for entry in walkdir::WalkDir::new(&self.root_dir).into_iter().filter_map(|e| e.ok()) {
            if entry.file_type().is_file() && entry.path().to_string_lossy().ends_with(".jsonl.gz") {
                shard_count += 1;
                local_bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
        let privacy = load_user_settings().privacy;
        let prev = self.last_sync.lock().expect("sync mutex").clone();
        let destination = privacy.effective_destination().to_string();
        DriveSyncStatus {
            local_dir: self.root_dir.display().to_string(),
            capture_enabled: privacy.local_training_capture,
            upload_enabled: export_target(&privacy).is_some(),
            destination,
            local_export_folder: privacy.local_export_folder,
            remote_target: privacy.rclone_remote,
            rclone_available: gdrive::rclone_binary().is_some(),
            rclone_remotes: vec![],
            total_records: total,
            synced_records: synced,
            pending_records: (total - synced).max(0),
            open_weight_trainable: open_weight,
            frontier_eval_only: frontier_eval,
            shard_count,
            local_bytes,
            last_sync_at: prev.as_ref().and_then(|p| p.last_sync_at.clone()),
            last_sync_ok: prev.as_ref().map(|p| p.last_sync_ok).unwrap_or(false),
            last_message: prev.and_then(|p| p.last_message),
        }
    }

    /// Call it with the settings from before and after a change: a new place has no copies yet.
    pub fn place_changed(&self, before: &PrivacyConfig, after: &PrivacyConfig) -> Result<()> {
        if export_target(after).is_some_and(|place| Some(place) != export_target(before)) {
            self.store.forget_training_copies()?;
        }
        Ok(())
    }

    /// Copies what is kept to the user's chosen destination. Never deletes anything there.
    pub async fn sync_now(&self) -> Result<DriveSyncStatus> {
        let privacy = load_user_settings().privacy;
        let Some(target) = export_target(&privacy) else {
            bail!("Copying to another place is off. Choose a folder or Drive remote under Settings, Privacy.");
        };
        // Turns kept while the copy runs may not be part of it, so they stay due for the next one.
        let started = Utc::now().to_rfc3339();
        let copied = match target {
            ExportTarget::Folder(path) => {
                let (from, to) = (self.root_dir.clone(), PathBuf::from(path));
                tokio::task::spawn_blocking(move || copy_to_folder(&from, &to)).await?
            }
            ExportTarget::Rclone(folder) => rclone_sync_to_drive(&self.root_dir, folder).await,
        }
        .and_then(|message| self.store.mark_training_synced(&started).map(|_| message));
        let mut status = self.status();
        status.last_sync_at = Some(Utc::now().to_rfc3339());
        status.last_sync_ok = copied.is_ok();
        status.last_message = Some(copied.unwrap_or_else(|e| e.to_string()));
        *self.last_sync.lock().expect("sync mutex") = Some(status.clone());
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nb_core::{PersistedUserSettings, save_user_settings};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn turn() -> TrainingCaptureInput {
        TrainingCaptureInput {
            project_id: "p1".into(),
            project_title: "Test".into(),
            epoch_id: "e1".into(),
            lane_id: None,
            agent_role: "builder".into(),
            is_open_weight: true,
            provider_id: "fleet-local".into(),
            model: "local-coder".into(),
            effort: "xhigh".into(),
            node: Some("studio".into()),
            system_prompt: "sys".into(),
            user_prompt: "use token sk-ant-api03-1234567890abcdefghijklmnop".into(),
            reasoning: "thinking".into(),
            assistant_response: "done".into(),
            notes: vec![],
            tool_trace: vec![],
            outcome: Some("passed_gates".into()),
            tokens_in: 10,
            tokens_out: 20,
            cached_tokens: 0,
            latency_ms: 150,
        }
    }

    /// One test, because the NB Code folder is chosen for the whole process.
    #[tokio::test]
    async fn turns_are_kept_and_copied_only_when_the_user_says_so() {
        let home = std::env::temp_dir().join(new_id("nb-training-test"));
        std::fs::create_dir_all(&home).unwrap();
        // SAFETY: the only test in this crate, so no other thread reads the environment.
        unsafe { std::env::set_var("NB_CODE_HOME", &home) };
        let choose = |capture: bool, upload: bool, folder: &str| {
            let mut settings = PersistedUserSettings::default();
            settings.privacy.local_training_capture = capture;
            settings.privacy.google_drive_sync_enabled = upload;
            settings.privacy.rclone_remote = folder.into();
            save_user_settings(&settings).unwrap();
        };
        let lake = TrainingLake::new(Store::open_in_memory().unwrap());

        // A new user, and one who switched it off.
        lake.capture(turn());
        choose(false, true, "drive:chats");
        lake.capture(turn());
        assert!(!lake.root_dir.exists(), "nothing may be written");
        assert_eq!(lake.status().total_records, 0);

        for (upload, folder) in [(false, "drive:chats"), (true, " ")] {
            choose(true, upload, folder);
            assert!(!lake.status().upload_enabled);
            assert!(lake.sync_now().await.unwrap_err().to_string().contains("Settings"));
        }

        // A choice saved as on stays on.
        choose(true, true, "drive:chats");
        lake.capture(turn());
        let status = lake.status();
        assert!(status.capture_enabled && status.upload_enabled);
        assert_eq!((status.total_records, status.open_weight_trainable, status.shard_count), (1, 1, 1));

        let folder = lake.root_dir.join("open_weight_trainable");
        let shard = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
        #[cfg(unix)]
        {
            let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&lake.root_dir), mode(&folder), mode(&shard)), (0o700, 0o700, 0o600));
        }
        let mut text = String::new();
        let raw = std::fs::File::open(shard).unwrap();
        std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(raw), &mut text).unwrap();
        assert!(!text.contains("sk-ant-api03") && text.contains("[TOKEN]"), "{text}");

        // A turn kept while a copy runs is still due afterwards.
        let copy_started = Utc::now().to_rfc3339();
        lake.capture(turn());
        lake.store.mark_training_synced(&copy_started).unwrap();
        assert_eq!((lake.status().synced_records, lake.status().pending_records), (1, 1));

        // Choosing a local folder copies redacted shards there without needing rclone.
        let export_dir = home.join("export-target");
        let mut settings = PersistedUserSettings::default();
        settings.privacy.local_training_capture = true;
        settings.privacy.training_destination = "folder".into();
        settings.privacy.local_export_folder = export_dir.display().to_string();
        settings.privacy.google_drive_sync_enabled = false;
        save_user_settings(&settings).unwrap();
        let status = lake.sync_now().await.unwrap();
        assert!(status.last_sync_ok && status.destination == "folder" && status.pending_records == 0, "{status:?}");
        assert!(export_dir.join("open_weight_trainable").exists());
        assert!(lake.sync_now().await.unwrap().last_message.unwrap().contains("already"), "nothing is copied twice");

        // A new place has nothing yet. The same one, or none, changes nothing.
        let mut moved = settings.privacy.clone();
        lake.place_changed(&settings.privacy, &moved).unwrap();
        moved.training_destination = "local".into();
        lake.place_changed(&settings.privacy, &moved).unwrap();
        assert_eq!(lake.status().pending_records, 0);
        moved.training_destination = "folder".into();
        moved.local_export_folder = home.join("other").display().to_string();
        lake.place_changed(&settings.privacy, &moved).unwrap();
        assert_eq!(lake.status().pending_records, lake.status().total_records);

        let refused = |to: std::path::PathBuf| copy_to_folder(&lake.root_dir, &to).unwrap_err().to_string();
        assert!(refused(lake.root_dir.join("copy")).contains("already") && !lake.root_dir.join("copy").exists());
        assert!(refused("relative".into()).contains("in full"));
        assert!(refused(home.join("unplugged/drive/chats")).contains("isn't there") && !home.join("unplugged").exists());
        std::fs::remove_dir_all(&home).unwrap();
    }
}

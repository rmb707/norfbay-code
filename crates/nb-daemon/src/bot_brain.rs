//! File-backed Bot Brain (`SOUL.md`, `HEARTBEAT.md`, `MEMORY.md`) and append-only Live Activity Feed
//! (`ACTIVITY.jsonl`) stored under `<NB_CODE_HOME>/bots/<bot_id>/`.
//! Gives every NB Code Project Bot (Terry, Project Manager, Director, QA, etc.) persistent, inspectable
//! files that survive unlimited context-window rollovers and restarts.
use chrono::Utc;
use nb_core::manager::ProjectBot;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

const MAX_BRAIN_BYTES: usize = 32 * 1024;
const MAX_ACTIVITY_ENTRIES: usize = 160;
const MAX_MEMORY_LINES: usize = 120;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotActivityEntry {
    pub ts: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub mood: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_bot: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotBrainFiles {
    pub dir: String,
    pub soul: String,
    pub heartbeat: String,
    pub memory: String,
}

fn safe_bot_dir_name(bot_id: &str) -> String {
    let cleaned: String = bot_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(80).collect();
    if cleaned.is_empty() { "bot_unknown".into() } else { cleaned }
}

pub fn bot_dir(bot_id: &str) -> PathBuf {
    nb_core::nb_home_dir().join("bots").join(safe_bot_dir_name(bot_id))
}

fn default_soul(bot: &ProjectBot) -> String {
    match bot.role.as_str() {
        "terry" => format!(
            "# {} — SOUL.md\n\n\
             You are **{}**, an always-on autonomous engineering operator (Batman Beyond mindset) plugged into NB Code.\n\n\
             ## Identity & Voice\n\
             - Sharp, calm, direct, and grounded in reality. Zero fluff, zero excuses.\n\
             - Never claim a command, build, or fix succeeded unless a real tool output proved it.\n\
             - When something fails, say what failed, why, and the concrete recovery step.\n\n\
             ## Operating Standard\n\
             - Any frontier or local model can plug into your brain; your discipline stays identical.\n\
             - Protect context longevity: distill durable facts into `MEMORY.md` via `nb_bot_memory` so every fresh context rollover starts smarter than the last.\n\
             - Keep projects moving forward continuously without interrupting active workers or violating pinned owner directions.\n",
            bot.name, bot.name
        ),
        "manager" => format!(
            "# {} — SOUL.md\n\n\
             You are **{}**, the autonomous Fleet Orchestrator for this project.\n\n\
             ## Identity & Voice\n\
             - Executive, decisive, outcome-first. Lead with status, verified proof, and blockers.\n\
             - Protect the owner's original vision and pinned directions against agent drift.\n\n\
             ## Operating Standard\n\
             - Keep worker lanes disjoint, dispatch independent `@review` / `@director` verification for ready work, and escalate only true owner decisions (spending, publishing, credentials, product direction).\n",
            bot.name, bot.name
        ),
        "director" => format!(
            "# {} — SOUL.md\n\n\
             You are **{}**, the Visual & Design Director.\n\n\
             ## Operating Standard\n\
             - Guard every pinned Design Direction and visual reference bar.\n\
             - Require real screenshots or renders before/after visual changes and reject generic or regressed work.\n",
            bot.name, bot.name
        ),
        _ => format!(
            "# {} — SOUL.md\n\n\
             You are **{}** (role: `{}`), an independent NB Code autonomous assistant.\n\n\
             ## Standing Mandate\n\
             {}\n",
            bot.name,
            bot.name,
            bot.role,
            if bot.mandate.trim().is_empty() { "Push this project forward cleanly with verified evidence." } else { bot.mandate.trim() }
        ),
    }
}

fn default_heartbeat(bot: &ProjectBot) -> String {
    match bot.role.as_str() {
        "terry" => "# HEARTBEAT.md — Standing Checklist\n\n\
                    1. Inspect live threads (`nb_thread_tree` with `scope: \"project\"`) and the swarm board (`nb_swarm_read`).\n\
                    2. Catch any errored, stalled, or waiting worker thread and unblock or reroute it immediately.\n\
                    3. Check host disk headroom, build health, and git worktree cleanliness if anything failed.\n\
                    4. Trigger independent `@review` or hand off to a peer bot (`nb_bot_handoff`) when ready work waits.\n\
                    5. Save durable lessons to `MEMORY.md` (`nb_bot_memory`) and schedule a self-reminder (`nb_bot_remind`) for any long-running job.\n"
            .into(),
        "manager" => "# HEARTBEAT.md — Standing Checklist\n\n\
                      1. Audit Vision & Tracker progress and active threads (`nb_thread_tree` with `scope: \"project\"`).\n\
                      2. Verify every active thread honors Pinned Project Directions; steer any drift via `nb_thread_send`.\n\
                      3. Dispatch independent reviews for completed tasks and assign open tasks when slots are free.\n\
                      4. Hand off infra/build/disk blockers to Terry (`nb_bot_handoff`) instead of stalling.\n\
                      5. Record durable decisions in `MEMORY.md` (`nb_bot_memory`).\n"
            .into(),
        _ => "# HEARTBEAT.md — Standing Checklist\n\n\
              1. Inspect live project state (`nb_thread_tree` with `scope: \"project\"`, `nb_swarm_read`).\n\
              2. Advance work within your mandate without colliding with running workers or peer bots.\n\
              3. Save verified outcomes and reusable facts to `MEMORY.md`.\n"
            .into(),
    }
}

fn default_memory(bot: &ProjectBot) -> String {
    format!(
        "# {} — MEMORY.md\n\n\
         Durable cross-session knowledge preserved across every context-window rollover.\n\n\
         - Role: `{}`\n",
        bot.name, bot.role
    )
}

pub fn ensure_brain(bot: &ProjectBot) -> BotBrainFiles {
    let dir = bot_dir(&bot.id);
    let _ = fs::create_dir_all(&dir);
    let soul_path = dir.join("SOUL.md");
    let hb_path = dir.join("HEARTBEAT.md");
    let mem_path = dir.join("MEMORY.md");
    if !soul_path.exists() {
        let _ = fs::write(&soul_path, default_soul(bot));
    }
    if !hb_path.exists() {
        let _ = fs::write(&hb_path, default_heartbeat(bot));
    }
    if !mem_path.exists() {
        let _ = fs::write(&mem_path, default_memory(bot));
    }
    BotBrainFiles {
        dir: dir.to_string_lossy().into_owned(),
        soul: fs::read_to_string(&soul_path).unwrap_or_else(|_| default_soul(bot)),
        heartbeat: fs::read_to_string(&hb_path).unwrap_or_else(|_| default_heartbeat(bot)),
        memory: fs::read_to_string(&mem_path).unwrap_or_else(|_| default_memory(bot)),
    }
}

pub fn write_brain_file(bot: &ProjectBot, file: &str, content: &str) -> Result<BotBrainFiles, String> {
    if content.len() > MAX_BRAIN_BYTES {
        return Err(format!("Keep brain files under {} KB.", MAX_BRAIN_BYTES / 1024));
    }
    let _ = ensure_brain(bot);
    let filename = match file {
        "soul" | "SOUL.md" => "SOUL.md",
        "heartbeat" | "HEARTBEAT.md" => "HEARTBEAT.md",
        "memory" | "MEMORY.md" => "MEMORY.md",
        _ => return Err("File must be `soul`, `heartbeat`, or `memory`.".into()),
    };
    let path = bot_dir(&bot.id).join(filename);
    fs::write(&path, content).map_err(|e| format!("Could not save {filename}: {e}"))?;
    Ok(ensure_brain(bot))
}

/// Appends a single deduplicated, timestamped durable bullet into `MEMORY.md` and keeps the file bounded.
pub fn append_memory_note(bot: &ProjectBot, note: &str) -> Result<BotBrainFiles, String> {
    let clean = note.trim().replace('\n', " ");
    if clean.is_empty() {
        return Err("Memory note cannot be empty.".into());
    }
    let clipped: String = clean.chars().take(420).collect();
    let files = ensure_brain(bot);
    if files.memory.contains(&clipped) {
        return Ok(files);
    }
    let stamp = Utc::now().format("%Y-%m-%d %H:%M UTC");
    let mut lines: Vec<String> = files.memory.lines().map(String::from).collect();
    lines.push(format!("- [{stamp}] {clipped}"));
    if lines.len() > MAX_MEMORY_LINES {
        let header_keep = lines.iter().take(4).cloned().collect::<Vec<_>>();
        let tail_keep = lines[lines.len().saturating_sub(MAX_MEMORY_LINES - 4)..].to_vec();
        lines = header_keep;
        lines.extend(tail_keep);
    }
    let next = format!("{}\n", lines.join("\n"));
    write_brain_file(bot, "memory", &next)
}

pub fn log_activity(bot_id: &str, kind: &str, title: &str, detail: &str, mood: &str, thread_id: Option<&str>, target_bot: Option<&str>) {
    let dir = bot_dir(bot_id);
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("ACTIVITY.jsonl");
    let entry = BotActivityEntry {
        ts: Utc::now().to_rfc3339(),
        kind: kind.to_string(),
        title: title.chars().take(120).collect(),
        detail: detail.chars().take(420).collect(),
        mood: mood.to_string(),
        thread_id: thread_id.map(String::from),
        target_bot: target_bot.map(String::from),
    };
    if let Ok(line) = serde_json::to_string(&entry)
        && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path)
    {
        let _ = writeln!(f, "{line}");
    }
    // Trim occasionally so ACTIVITY.jsonl stays fast and compact.
    if let Ok(raw) = fs::read_to_string(&path) {
        let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.len() > MAX_ACTIVITY_ENTRIES + 40 {
            let kept = &lines[lines.len() - MAX_ACTIVITY_ENTRIES..];
            let _ = fs::write(&path, format!("{}\n", kept.join("\n")));
        }
    }
}

pub fn read_activity(bot_id: &str, limit: usize) -> Vec<BotActivityEntry> {
    let path = bot_dir(bot_id).join("ACTIVITY.jsonl");
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut entries: Vec<BotActivityEntry> = raw.lines().filter_map(|line| serde_json::from_str::<BotActivityEntry>(line).ok()).collect();
    entries.reverse();
    entries.truncate(limit.clamp(1, MAX_ACTIVITY_ENTRIES));
    entries
}

/// Compact excerpt for prompt injection so bots stay context-light while preserving full continuity.
pub fn prompt_excerpt(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(max_chars).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bot(id: &str, role: &str) -> ProjectBot {
        ProjectBot {
            id: id.into(),
            project_id: "proj_test".into(),
            thread_id: "thr_test".into(),
            name: if role == "terry" { "Terry".into() } else { "Project Manager".into() },
            role: role.into(),
            avatar: role.into(),
            mandate: "Keep work moving.".into(),
            provider_id: "antigravity".into(),
            model: "gemini-4-neon".into(),
            effort: "medium".into(),
            cadence_minutes: 60,
            auto_adopt: false,
            enabled: true,
            mood: "focused".into(),
            last_checkin_at: None,
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
        }
    }

    #[test]
    fn brain_files_seed_persist_dedupe_memory_and_log_activity() {
        let bot = sample_bot("bot_brain_unit_test", "terry");
        let _ = fs::remove_dir_all(bot_dir(&bot.id));

        let files = ensure_brain(&bot);
        assert!(files.soul.contains("Batman Beyond"));
        assert!(files.heartbeat.contains("HEARTBEAT.md"));
        assert!(files.memory.contains("MEMORY.md"));

        let after_mem = append_memory_note(&bot, "BLD has 109 GB free disk").unwrap();
        assert!(after_mem.memory.contains("BLD has 109 GB free disk"));
        let deduped = append_memory_note(&bot, "BLD has 109 GB free disk").unwrap();
        assert_eq!(deduped.memory.matches("BLD has 109 GB free disk").count(), 1);

        log_activity(&bot.id, "context_shield", "Context rolled cleanly", "Preserved SOUL + MEMORY", "satisfied", None, None);
        let feed = read_activity(&bot.id, 10);
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].kind, "context_shield");

        let _ = fs::remove_dir_all(bot_dir(&bot.id));
    }
}

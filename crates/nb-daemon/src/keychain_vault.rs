//! Saved secrets for agents: prompts that ask the user for one, the list of what is saved, and a
//! command runner that hands secrets to a command without showing them to the agent.
//!
//! The values live only in `nb_core::keychain`. `keychain-index.json` holds names and labels, and
//! what a command prints is redacted before it leaves this module.

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use chrono::Utc;
use futures::stream::{self, StreamExt};
use nb_core::keychain::{self, store_name};
use nb_providers::sandbox::SandboxPolicy;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// macOS may ask to unlock the Keychain, and nobody may be there to answer.
const STORE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_SECRET_BYTES: usize = 64 * 1024;
const MAX_RUN_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_SECRET_BINDINGS: usize = crate::project_keys::MOST;
const MAX_PROMPT_FIELDS: usize = 12;
const INDEX_SCHEMA_VERSION: u32 = 1;

static INDEX_LOCK: Mutex<()> = Mutex::new(());
static NEXT_PROMPT_SEQ: AtomicU64 = AtomicU64::new(1);

fn default_account() -> String {
    "default".to_string()
}

fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Public API types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretPromptField {
    pub key: String,
    pub label: String,
    pub service: String,
    #[serde(default = "default_account")]
    pub account: String,
    #[serde(default)]
    pub env_var: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default = "default_true")]
    pub is_secret: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretPromptRequest {
    pub id: String,
    pub service: String,
    pub account: String,
    pub label: String,
    pub reason: String,
    #[serde(default)]
    pub portal_url: Option<String>,
    #[serde(default)]
    pub env_var: Option<String>,
    #[serde(default)]
    pub requested_by: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub fields: Vec<SecretPromptField>,
    /// The project whose own commands get the key once the person entered it. The window for it says so.
    #[serde(default)]
    pub for_project: Option<String>,
    /// Sent along, because the interface doesn't know hidden projects.
    #[serde(default)]
    pub project_title: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSecretPromptReq {
    pub service: String,
    #[serde(default = "default_account")]
    pub account: String,
    pub label: String,
    pub reason: String,
    #[serde(default)]
    pub portal_url: Option<String>,
    #[serde(default)]
    pub env_var: Option<String>,
    #[serde(default)]
    pub requested_by: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
    /// The helper that asks.
    #[serde(default)]
    pub lane_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub fields: Vec<SecretPromptField>,
    #[serde(default)]
    pub force_prompt: bool,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// Not up to the agent, see [`crate::project_keys::project_asking`].
    #[serde(skip)]
    pub for_project: Option<String>,
    #[serde(skip)]
    pub project_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeychainEntrySummary {
    pub service: String,
    pub account: String,
    pub label: String,
    #[serde(default)]
    pub env_var: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub portal_url: Option<String>,
    pub stored: bool,
    pub verified_bytes: usize,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeychainVerifyResult {
    pub ok: bool,
    pub stored: bool,
    pub service: String,
    pub account: String,
    pub verified_bytes: usize,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretPromptOutcome {
    pub ok: bool,
    /// `"already_stored"` | `"stored"` | `"cancelled"` | `"timeout"`
    pub status: String,
    pub service: String,
    pub account: String,
    #[serde(default)]
    pub env_var: Option<String>,
    pub verified_bytes: usize,
    #[serde(default)]
    pub stored_fields: Vec<KeychainVerifyResult>,
    pub usage_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretEnvBinding {
    pub service: String,
    #[serde(default = "default_account")]
    pub account: String,
    pub env_var: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretRunReq {
    /// Empty for the keys of the project that the thread or the helper works in.
    #[serde(default)]
    pub secrets: Vec<SecretEnvBinding>,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub lane_id: Option<String>,
    pub command: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretRunOutput {
    pub ok: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub redacted_vars: Vec<String>,
    pub duration_ms: u64,
}

// ---------------------------------------------------------------------------
// Strict validation helpers
// ---------------------------------------------------------------------------

/// Trims and validates a Keychain identifier token (service, account, field key).
/// Must be 1..=160 printable ASCII characters (0x20..=0x7E) with no NUL/CR/LF.
pub fn validate_keychain_token(name: &str, value: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        bail!("{name} must not be empty");
    }
    if trimmed.len() > 160 {
        bail!("{name} must be at most 160 characters");
    }
    if !trimmed.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        bail!("{name} must contain only printable ASCII characters without NUL/CR/LF");
    }
    Ok(trimmed.to_string())
}

/// Validates an environment variable name (`^[A-Za-z_][A-Za-z0-9_]{0,63}$`) and
/// blocks dangerous loader/shell variables (`PATH`, `HOME`, `SHELL`, `USER`,
/// `IFS`, `LD_PRELOAD`, `LD_LIBRARY_PATH`, `BASH_ENV`, `ZDOTDIR`, `DYLD_*`).
pub fn validate_env_var_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        bail!("env_var must be 1..=64 characters matching ^[A-Za-z_][A-Za-z0-9_]{{0,63}}$");
    }
    let mut bytes = trimmed.bytes();
    let Some(first) = bytes.next() else {
        bail!("env_var must not be empty");
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        bail!("env_var '{trimmed}' must start with an ASCII letter or underscore");
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        bail!("env_var '{trimmed}' must contain only ASCII letters, digits, and underscores");
    }

    let upper = trimmed.to_ascii_uppercase();
    const BLOCKED_EXACT: &[&str] = &[
        "PATH",
        "HOME",
        "SHELL",
        "USER",
        "IFS",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "BASH_ENV",
        "ZDOTDIR",
        "COMSPEC",
        "PATHEXT",
        "SYSTEMROOT",
        "WINDIR",
    ];
    if BLOCKED_EXACT.contains(&upper.as_str()) || upper.starts_with("DYLD_") {
        bail!("env_var '{trimmed}' is blocked for shell/loader security");
    }

    Ok(trimmed.to_string())
}

fn validate_secret_value(secret: &str) -> Result<()> {
    if secret.is_empty() {
        bail!("Secret value must not be empty");
    }
    if secret.len() > MAX_SECRET_BYTES {
        bail!("Secret value exceeds maximum allowed size ({MAX_SECRET_BYTES} bytes)");
    }
    if secret.contains('\0') {
        bail!("Secret value must not contain NUL bytes");
    }
    Ok(())
}

fn sanitize_portal_url(url: Option<&str>) -> Option<String> {
    let trimmed = url?.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    if !trimmed.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") { Some(trimmed.to_string()) } else { None }
}

fn sanitize_optional_text(input: Option<&str>, max_len: usize) -> Option<String> {
    let trimmed = input?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned: String = trimmed.chars().filter(|c| !c.is_control() || *c == ' ').take(max_len).collect();
    let final_str = cleaned.trim();
    if final_str.is_empty() { None } else { Some(final_str.to_string()) }
}

// ---------------------------------------------------------------------------
// Metadata-only Keychain index (`~/.nb-code/keychain-index.json`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeychainIndexFile {
    #[serde(default = "default_index_version")]
    version: u32,
    #[serde(default)]
    entries: Vec<KeychainIndexRecord>,
}

fn default_index_version() -> u32 {
    INDEX_SCHEMA_VERSION
}

impl Default for KeychainIndexFile {
    fn default() -> Self {
        Self { version: INDEX_SCHEMA_VERSION, entries: Vec::new() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeychainIndexRecord {
    service: String,
    account: String,
    label: String,
    #[serde(default)]
    env_var: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    portal_url: Option<String>,
    #[serde(default)]
    verified_bytes: usize,
    updated_at: String,
}

fn keychain_index_path() -> PathBuf {
    nb_core::nb_home_dir().join("keychain-index.json")
}

fn load_index_from_path(path: &Path) -> Result<KeychainIndexFile> {
    match std::fs::read(path) {
        Ok(raw) => serde_json::from_slice(&raw)
            .with_context(|| format!("The list of saved secrets is damaged. Fix or move away {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(KeychainIndexFile::default()),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
    }
}

fn save_index_to_path(path: &Path, index: &KeychainIndexFile) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("failed creating keychain index dir {}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(index)?;
    let seq = NEXT_PROMPT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("keychain-index.json");
    let tmp = path.with_file_name(format!(".{file_name}.tmp.{pid}.{seq}"));

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("failed creating temp index {}", tmp.display()))?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&tmp, &bytes)?;
    }

    std::fs::rename(&tmp, path).with_context(|| {
        let _ = std::fs::remove_file(&tmp);
        format!("failed atomic rename into {}", path.display())
    })?;
    Ok(())
}

fn upsert_index_record(record: KeychainIndexRecord) -> Result<()> {
    let _guard = INDEX_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = keychain_index_path();
    let mut index = load_index_from_path(&path)?;
    index.version = INDEX_SCHEMA_VERSION;

    if let Some(existing) = index.entries.iter_mut().find(|e| e.service == record.service && e.account == record.account) {
        if !record.label.is_empty() {
            existing.label = record.label;
        }
        if record.env_var.is_some() {
            existing.env_var = record.env_var;
        }
        if record.reason.is_some() {
            existing.reason = record.reason;
        }
        if record.portal_url.is_some() {
            existing.portal_url = record.portal_url;
        }
        existing.verified_bytes = record.verified_bytes;
        existing.updated_at = record.updated_at;
    } else {
        index.entries.push(record);
    }

    index
        .entries
        .sort_by(|a, b| a.service.to_ascii_lowercase().cmp(&b.service.to_ascii_lowercase()).then_with(|| a.account.cmp(&b.account)));
    save_index_to_path(&path, &index)
}

fn remove_index_record(service: &str, account: &str) -> Result<()> {
    let _guard = INDEX_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = keychain_index_path();
    if !path.exists() {
        return Ok(());
    }
    let mut index = load_index_from_path(&path)?;
    let before = index.entries.len();
    index.entries.retain(|e| !(e.service == service && e.account == account));
    if index.entries.len() < before {
        save_index_to_path(&path, &index)?;
    }
    Ok(())
}

fn lookup_index_updated_at(service: &str, account: &str) -> Option<String> {
    let _guard = INDEX_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_index_from_path(&keychain_index_path())
        .ok()?
        .entries
        .into_iter()
        .find(|e| e.service == service && e.account == account)
        .map(|e| e.updated_at)
}

/// Runs a call to the secret store off the async threads, and gives up when nobody unlocks it.
async fn in_store<T: Send + 'static>(call: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::time::timeout(STORE_TIMEOUT, tokio::task::spawn_blocking(call))
        .await
        .map_err(|_| anyhow!("{} did not answer in time. If it is locked, unlock it and try again.", store_name()))??
}

pub async fn read_keychain_secret_raw(service: &str, account: &str) -> Result<Option<String>> {
    let (service, account) = (service.to_string(), account.to_string());
    in_store(move || keychain::read(&service, Some(&account))).await
}

/// Saves a secret and lists it by name. Returns what was saved, never the value.
pub async fn store_keychain_secret(
    service: &str,
    account: &str,
    secret: &str,
    label: Option<&str>,
    env_var: Option<&str>,
    reason: Option<&str>,
    portal_url: Option<&str>,
) -> Result<KeychainVerifyResult> {
    let service = validate_keychain_token("service", service)?;
    let account = validate_keychain_token("account", account)?;
    validate_secret_value(secret)?;

    let clean_env_var = match env_var.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ev) => Some(validate_env_var_name(ev)?),
        None => None,
    };
    let clean_label = sanitize_optional_text(label, 200);
    let clean_reason = sanitize_optional_text(reason, 400);
    let clean_portal_url = sanitize_portal_url(portal_url);

    // First, so a damaged list doesn't leave a saved secret that nothing shows.
    load_index_from_path(&keychain_index_path())?;
    let (name, owner, value) = (service.clone(), account.clone(), secret.to_string());
    in_store(move || keychain::write(&name, &owner, &value)).await?;

    let verified_bytes = secret.len();
    let updated_at = Utc::now().to_rfc3339();

    upsert_index_record(KeychainIndexRecord {
        service: service.clone(),
        account: account.clone(),
        label: clean_label.unwrap_or_else(|| service.clone()),
        env_var: clean_env_var,
        reason: clean_reason,
        portal_url: clean_portal_url,
        verified_bytes,
        updated_at: updated_at.clone(),
    })?;

    Ok(KeychainVerifyResult {
        ok: true,
        stored: true,
        service,
        account,
        verified_bytes,
        updated_at: Some(updated_at),
        message: format!("Saved in {}", store_name()),
    })
}

/// Checks whether a secret is saved, without returning it.
pub async fn verify_keychain_secret(service: &str, account: &str) -> KeychainVerifyResult {
    let found = async {
        let service = validate_keychain_token("service", service)?;
        let account = validate_keychain_token("account", account)?;
        read_keychain_secret_raw(&service, &account).await
    }
    .await;
    let (stored, verified_bytes, message) = match found {
        Ok(Some(secret)) => (true, secret.len(), format!("Saved in {}", store_name())),
        Ok(None) => (false, 0, format!("Not in {}", store_name())),
        Err(e) => (false, 0, e.to_string()),
    };
    let (service, account) = (service.trim(), account.trim());
    KeychainVerifyResult {
        ok: stored,
        stored,
        service: service.to_string(),
        account: account.to_string(),
        verified_bytes,
        updated_at: stored.then(|| lookup_index_updated_at(service, account)).flatten(),
        message,
    }
}

/// Deletes a secret and takes it off the list. False when it was not saved.
pub async fn delete_keychain_secret(service: &str, account: &str) -> Result<bool> {
    let service = validate_keychain_token("service", service)?;
    let account = validate_keychain_token("account", account)?;

    let (name, owner) = (service.clone(), account.clone());
    let deleted = in_store(move || keychain::delete(&name, Some(&owner))).await?;
    remove_index_record(&service, &account)?;
    Ok(deleted)
}

/// Loads `keychain-index.json`, optionally filters by case-insensitive substring
/// on `service` / `label` / `env_var` / `account`, and checks which secrets are still saved.
pub async fn list_keychain_entries(prefix: Option<&str>) -> Result<Vec<KeychainEntrySummary>> {
    let records = {
        let _guard = INDEX_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load_index_from_path(&keychain_index_path())?.entries
    };

    let needle = prefix.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase);

    let filtered: Vec<KeychainIndexRecord> = records
        .into_iter()
        .filter(|entry| {
            let Some(ref q) = needle else {
                return true;
            };
            entry.service.to_ascii_lowercase().contains(q)
                || entry.label.to_ascii_lowercase().contains(q)
                || entry.account.to_ascii_lowercase().contains(q)
                || entry.env_var.as_deref().is_some_and(|ev| ev.to_ascii_lowercase().contains(q))
        })
        .collect();

    let mut summaries: Vec<KeychainEntrySummary> = stream::iter(filtered)
        .map(|entry| async move {
            let verify = verify_keychain_secret(&entry.service, &entry.account).await;
            KeychainEntrySummary {
                service: entry.service,
                account: entry.account,
                label: entry.label,
                env_var: entry.env_var,
                reason: entry.reason,
                portal_url: entry.portal_url,
                stored: verify.stored,
                verified_bytes: verify.verified_bytes,
                updated_at: entry.updated_at,
            }
        })
        .buffer_unordered(8)
        .collect()
        .await;

    summaries.sort_by(|a, b| a.service.to_ascii_lowercase().cmp(&b.service.to_ascii_lowercase()).then_with(|| a.account.cmp(&b.account)));
    Ok(summaries)
}

// ---------------------------------------------------------------------------
// Secret redaction & redacted command execution
// ---------------------------------------------------------------------------

fn percent_encode_bytes(input: &[u8], uppercase: bool, space_as_plus: bool) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for &b in input {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' if space_as_plus => out.push('+'),
            _ => {
                if uppercase {
                    out.push_str(&format!("%{b:02X}"));
                } else {
                    out.push_str(&format!("%{b:02x}"));
                }
            }
        }
    }
    out
}

/// The base64 of `secret` wherever it stands inside a longer encoded text, such as `user:secret` in a
/// Basic header. The characters at its edges also carry the neighbours and are left out.
fn base64_forms(secret: &[u8]) -> Vec<String> {
    let mut forms = Vec::new();
    for offset in 0..3 {
        let encoded = STANDARD_NO_PAD.encode([&[0; 2][..offset], secret].concat());
        let inside = encoded[(offset * 8).div_ceil(6)..(offset + secret.len()) * 8 / 6].to_string();
        forms.push(inside.replace('+', "-").replace('/', "_"));
        forms.push(inside);
    }
    forms
}

/// Every form in which a command may print `secret`.
fn printed_forms(secret: &str) -> Vec<String> {
    let mut forms = Vec::new();
    for form in [secret, secret.trim()] {
        let bytes = form.as_bytes();
        let json = serde_json::to_string(form).unwrap_or_default();
        forms.extend([form.to_string(), json.trim_matches('"').to_string()]);
        if form.len() >= 6 {
            forms.extend(base64_forms(bytes));
            forms.extend([hex::encode(bytes), hex::encode_upper(bytes)]);
        }
        for (uppercase, space_as_plus) in [(true, false), (false, false), (true, true), (false, true)] {
            forms.push(percent_encode_bytes(bytes, uppercase, space_as_plus));
        }
    }
    // A private key is often printed one line at a time, or with other line ends.
    forms.extend(secret.lines().map(str::trim).filter(|line| line.len() >= 16).map(String::from));
    forms
}

/// Replaces every secret of at least 4 characters, as it is or encoded, with the name of its variable.
pub fn redact_secrets_from_text(text: &str, secrets: &[(String, String)]) -> String {
    let mut found: Vec<(String, &str)> = secrets
        .iter()
        .flat_map(|(env_var, secret)| printed_forms(secret).into_iter().map(move |form| (form, env_var.as_str())))
        .filter(|(form, _)| form.len() >= 4)
        .collect();
    // The longest first, so a short form can't break up a longer one.
    found.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    found.dedup_by(|a, b| a.0 == b.0);
    let mut out = text.to_string();
    for (form, env_var) in found {
        out = out.replace(&form, &format!("[REDACTED:{env_var}]"));
    }
    out
}

fn cap_utf8_bytes(s: &str, max_bytes: usize, already_truncated: bool) -> String {
    const SUFFIX: &str = "\n… [truncated at 64 KB]";
    if s.len() <= max_bytes && !already_truncated {
        return s.to_string();
    }
    let budget = max_bytes.saturating_sub(SUFFIX.len());
    let mut end = s.len().min(budget);
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = s[..end].to_string();
    out.push_str(SUFFIX);
    out
}

/// Runs a command that gets the requested secrets as environment variables, and redacts what it prints. It is held to the
/// sandbox of the agent that asked.
pub async fn run_command_with_keychain_secrets(req: SecretRunReq, sandbox: SandboxPolicy) -> Result<SecretRunOutput> {
    if req.secrets.is_empty() {
        bail!("secrets must contain at least 1 binding");
    }
    if req.secrets.len() > MAX_SECRET_BINDINGS {
        bail!("secrets may contain at most {MAX_SECRET_BINDINGS} bindings per run");
    }
    if req.command.trim().is_empty() {
        bail!("command must not be empty");
    }

    let cwd = req
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| std::env::temp_dir().to_string_lossy().into_owned());
    if !Path::new(&cwd).is_dir() {
        bail!("cwd '{cwd}' does not exist or is not a directory");
    }

    let mut seen_vars: HashSet<String> = HashSet::new();
    let mut resolved: Vec<(String, String)> = Vec::with_capacity(req.secrets.len());
    let mut redacted_vars: Vec<String> = Vec::with_capacity(req.secrets.len());

    for binding in &req.secrets {
        let service = validate_keychain_token("service", &binding.service)?;
        let account = validate_keychain_token("account", &binding.account)?;
        let env_var = validate_env_var_name(&binding.env_var)?;

        if !seen_vars.insert(env_var.clone()) {
            bail!("duplicate env_var binding '{env_var}'");
        }

        let Some(secret_val) = read_keychain_secret_raw(&service, &account).await? else {
            let store = store_name();
            bail!(
                "Secret not found in {store} for service '{service}' account '{account}' (env_var '{env_var}'). Call `nb_request_secret` with service=\"{service}\", account=\"{account}\", env_var=\"{env_var}\" to prompt the user securely."
            );
        };

        redacted_vars.push(env_var.clone());
        resolved.push((env_var, secret_val));
    }

    let timeout_secs = req.timeout_secs.unwrap_or(60).clamp(1, 300);
    let started = Instant::now();

    let mut command = crate::user_shell::command(&req.command);
    command.current_dir(&cwd);
    sandbox.apply(&mut command)?;
    command.envs(resolved.iter().map(|(name, value)| (name, value)));
    let longest = resolved.iter().flat_map(|(_, s)| printed_forms(s)).map(|form| form.len()).max().unwrap_or(0);
    let limit = Duration::from_secs(timeout_secs);
    let done = crate::user_shell::run(command, Vec::new(), limit, MAX_RUN_OUTPUT_BYTES + longest).await?;

    let clean = |output: &crate::user_shell::Captured| {
        let mut text = redact_secrets_from_text(&output.text, &resolved);
        if output.cut {
            // The cut may run through a secret, and half of one is not recognised.
            text.truncate(text.floor_char_boundary(text.len().saturating_sub(longest)));
        }
        cap_utf8_bytes(&text, MAX_RUN_OUTPUT_BYTES, output.cut)
    };
    let stdout = clean(&done.stdout);
    let mut stderr = clean(&done.stderr);
    if done.exit_code.is_none() {
        stderr.push_str(&format!("\n[command timed out after {timeout_secs}s]"));
    }
    let duration_ms = started.elapsed().as_millis() as u64;

    Ok(SecretRunOutput {
        ok: done.exit_code == Some(0),
        exit_code: done.exit_code.unwrap_or(124),
        stdout,
        stderr,
        redacted_vars,
        duration_ms,
    })
}

// ---------------------------------------------------------------------------
// Interactive Pending Secret Prompt Coordinator
// ---------------------------------------------------------------------------

struct PendingEntry {
    seq: u64,
    request: SecretPromptRequest,
    waiter: oneshot::Sender<SecretPromptOutcome>,
}

/// Coordinates live in-app Keychain secret prompts across agents, HTTP routes,
/// and WebSocket clients. Holds ONLY prompt metadata and completion channels;
/// never caches plaintext secrets.
#[derive(Default)]
pub struct KeychainPromptHub {
    pending: RwLock<HashMap<String, PendingEntry>>,
}

struct PendingCleanupGuard<'a> {
    hub: &'a KeychainPromptHub,
    prompt_id: String,
    armed: bool,
}

impl<'a> PendingCleanupGuard<'a> {
    fn new(hub: &'a KeychainPromptHub, prompt_id: String) -> Self {
        Self { hub, prompt_id, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingCleanupGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = self.hub.pending.write().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.prompt_id);
        }
    }
}

fn build_stored_usage_hint(service: &str, account: &str, env_var: Option<&str>, fields: &[SecretPromptField]) -> String {
    let store = store_name();
    let of_project = |service: &str| service.starts_with(crate::project_keys::OWN);
    if if fields.is_empty() { of_project(service) } else { fields.iter().all(|field| of_project(&field.service)) } {
        let names: Vec<String> =
            fields.iter().filter_map(|field| field.env_var.as_deref()).chain(env_var).map(|name| format!("${name}")).collect();
        return format!(
            "Saved for this project. `nb_action_run`, and `nb_secret_run` without `secrets`, have {} in the environment.",
            names.join(", ")
        );
    }
    if fields.is_empty() {
        let ev = env_var.unwrap_or("SECRET_VALUE");
        return format!(
            "Saved in {store} (service=\"{service}\", account=\"{account}\"). Call `nb_secret_run` with binding {{ service: \"{service}\", account: \"{account}\", env_var: \"{ev}\" }} so your command reads `${ev}` without exposing plaintext."
        );
    }

    let bindings: Vec<String> = fields
        .iter()
        .map(|f| {
            let ev = f.env_var.as_deref().unwrap_or(f.key.as_str());
            format!("{{ service: \"{}\", account: \"{}\", env_var: \"{}\" }}", f.service, f.account, ev)
        })
        .collect();
    format!(
        "Saved {} secret(s) in {store}. Call `nb_secret_run` with bindings [{}] so your command runs without exposing plaintext.",
        fields.len(),
        bindings.join(", ")
    )
}

/// The answer when everything that is asked for is there. Then nobody has to be interrupted.
async fn already_stored(
    service: &str,
    account: &str,
    env_var: &Option<String>,
    fields: &[SecretPromptField],
) -> Option<SecretPromptOutcome> {
    let mut checks = Vec::new();
    for field in fields {
        checks.push(verify_keychain_secret(&field.service, &field.account).await);
    }
    if fields.is_empty() {
        checks.push(verify_keychain_secret(service, account).await);
    }
    checks.iter().all(|check| check.stored).then(|| SecretPromptOutcome {
        ok: true,
        status: "already_stored".into(),
        service: service.into(),
        account: account.into(),
        env_var: env_var.clone(),
        verified_bytes: checks.iter().map(|check| check.verified_bytes).sum(),
        usage_hint: build_stored_usage_hint(service, account, env_var.as_deref(), fields),
        stored_fields: checks,
    })
}

impl KeychainPromptHub {
    /// Returns all currently pending secret prompts sorted chronologically by `created_at_ms`.
    pub fn list_pending(&self) -> Vec<SecretPromptRequest> {
        let guard = self.pending.read().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<(i64, u64, SecretPromptRequest)> =
            guard.values().map(|e| (e.request.created_at_ms, e.seq, e.request.clone())).collect();
        items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        items.into_iter().map(|(_, _, req)| req).collect()
    }

    /// Fetches a single pending prompt by ID without mutating state.
    pub fn get_pending(&self, prompt_id: &str) -> Option<SecretPromptRequest> {
        let guard = self.pending.read().unwrap_or_else(|e| e.into_inner());
        guard.get(prompt_id).map(|e| e.request.clone())
    }

    /// Requests one or more secrets from the user via an in-app modal.
    ///
    /// If `!req.force_prompt` and all target `(service, account)` entries are
    /// already present in macOS Keychain, returns immediately with
    /// `status: "already_stored"` without interrupting the user.
    pub async fn request_secret<F>(&self, req: CreateSecretPromptReq, on_created: F) -> Result<SecretPromptOutcome>
    where
        F: FnOnce(&SecretPromptRequest),
    {
        let service = validate_keychain_token("service", &req.service)?;
        let account = validate_keychain_token("account", &req.account)?;
        let label = sanitize_optional_text(Some(&req.label), 200).unwrap_or_else(|| service.clone());
        let reason =
            sanitize_optional_text(Some(&req.reason), 400).unwrap_or_else(|| "Required for authenticated tool execution".to_string());
        let portal_url = sanitize_portal_url(req.portal_url.as_deref());
        let env_var = match req.env_var.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(ev) => Some(validate_env_var_name(ev)?),
            None => None,
        };

        if req.fields.len() > MAX_PROMPT_FIELDS {
            bail!("at most {MAX_PROMPT_FIELDS} secret fields allowed per prompt");
        }

        let mut clean_fields: Vec<SecretPromptField> = Vec::with_capacity(req.fields.len());
        let mut seen_keys: HashSet<String> = HashSet::new();
        for f in &req.fields {
            let key = validate_keychain_token("field.key", &f.key)?;
            if !seen_keys.insert(key.clone()) {
                bail!("duplicate secret prompt field key '{key}'");
            }
            let f_service =
                if f.service.trim().is_empty() { service.clone() } else { validate_keychain_token("field.service", &f.service)? };
            let f_account =
                if f.account.trim().is_empty() { account.clone() } else { validate_keychain_token("field.account", &f.account)? };
            let f_env_var = match f.env_var.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(ev) => Some(validate_env_var_name(ev)?),
                None => None,
            };
            let f_label = sanitize_optional_text(Some(&f.label), 200).unwrap_or_else(|| key.clone());
            let f_placeholder = sanitize_optional_text(f.placeholder.as_deref(), 120);

            clean_fields.push(SecretPromptField {
                key,
                label: f_label,
                service: f_service,
                account: f_account,
                env_var: f_env_var,
                placeholder: f_placeholder,
                is_secret: f.is_secret,
            });
        }

        // A project keeps its keys under names of its own, so it can't get or replace one of another project.
        let own = req.for_project.as_deref().map(crate::project_keys::own_service);
        let names = clean_fields.iter().map(|field| &field.service).chain([&service]);
        if names.into_iter().any(|name| name.starts_with(crate::project_keys::OWN) && Some(name) != own.as_ref()) {
            bail!("This name belongs to another project. Choose one of your own.");
        }
        if !req.force_prompt
            && let Some(done) = already_stored(&service, &account, &env_var, &clean_fields).await
        {
            return Ok(done);
        }
        let (mut service, mut account) = (service, account);
        if let Some(project) = &req.for_project {
            let own = crate::project_keys::own_service(project);
            let names = clean_fields.iter().filter_map(|field| field.env_var.as_ref());
            crate::project_keys::has_room(project, names.chain(env_var.as_ref().filter(|_| clean_fields.is_empty())))?;
            let one = clean_fields.is_empty().then_some((&mut service, &mut account, &env_var));
            let fields = clean_fields.iter_mut().map(|field| (&mut field.service, &mut field.account, &field.env_var));
            for (service, account, env_var) in fields.chain(one) {
                if let Some(env_var) = env_var {
                    (*service, *account) = (own.clone(), env_var.clone());
                }
            }
            if !req.force_prompt
                && let Some(done) = already_stored(&service, &account, &env_var, &clean_fields).await
            {
                return Ok(done);
            }
        }

        let prompt = SecretPromptRequest {
            id: nb_core::new_id("sec"),
            service: service.clone(),
            account: account.clone(),
            label: label.clone(),
            reason,
            portal_url,
            env_var: env_var.clone(),
            requested_by: sanitize_optional_text(req.requested_by.as_deref(), 80).unwrap_or_else(|| "An agent".to_string()),
            thread_id: sanitize_optional_text(req.thread_id.as_deref(), 120),
            project_id: sanitize_optional_text(req.project_id.as_deref(), 120),
            fields: clean_fields,
            for_project: req.for_project.clone(),
            project_title: req.project_title.clone(),
            created_at_ms: Utc::now().timestamp_millis(),
        };

        let (tx, rx) = oneshot::channel::<SecretPromptOutcome>();
        let seq = NEXT_PROMPT_SEQ.fetch_add(1, Ordering::Relaxed);
        let prompt_id = prompt.id.clone();

        {
            let mut guard = self.pending.write().unwrap_or_else(|e| e.into_inner());
            guard.insert(prompt_id.clone(), PendingEntry { seq, request: prompt.clone(), waiter: tx });
        }

        let mut cleanup = PendingCleanupGuard::new(self, prompt_id.clone());
        on_created(&prompt);

        let timeout_secs = req.timeout_secs.unwrap_or(300).clamp(10, 600);
        match tokio::time::timeout(Duration::from_secs(timeout_secs), rx).await {
            Ok(Ok(outcome)) => {
                cleanup.disarm();
                let mut guard = self.pending.write().unwrap_or_else(|e| e.into_inner());
                guard.remove(&prompt_id);
                Ok(outcome)
            }
            Ok(Err(_)) => {
                cleanup.disarm();
                let mut guard = self.pending.write().unwrap_or_else(|e| e.into_inner());
                guard.remove(&prompt_id);
                Ok(SecretPromptOutcome {
                    ok: false,
                    status: "cancelled".to_string(),
                    service,
                    account,
                    env_var,
                    verified_bytes: 0,
                    stored_fields: Vec::new(),
                    usage_hint: format!("Secret prompt '{label}' was cancelled."),
                })
            }
            Err(_) => {
                cleanup.disarm();
                let mut guard = self.pending.write().unwrap_or_else(|e| e.into_inner());
                guard.remove(&prompt_id);
                Ok(SecretPromptOutcome {
                    ok: false,
                    status: "timeout".to_string(),
                    service,
                    account,
                    env_var,
                    verified_bytes: 0,
                    stored_fields: Vec::new(),
                    usage_hint: format!("Secret prompt '{label}' timed out after {timeout_secs}s without submission."),
                })
            }
        }
    }

    /// Submits secret value(s) for a pending prompt, writing and round-trip
    /// verifying them in macOS Keychain BEFORE removing the pending prompt
    /// (so a failed Keychain write leaves the prompt retryable).
    pub async fn submit_prompt(&self, prompt_id: &str, values: HashMap<String, String>) -> Result<SecretPromptOutcome> {
        let prompt = {
            let guard = self.pending.read().unwrap_or_else(|e| e.into_inner());
            guard.get(prompt_id).map(|e| e.request.clone())
        }
        .ok_or_else(|| anyhow!("No pending secret prompt found with id '{prompt_id}'"))?;

        let mut stored_fields: Vec<KeychainVerifyResult> = Vec::new();
        let mut verified_bytes: usize = 0;

        if prompt.fields.is_empty() {
            let raw_val = values
                .get("value")
                .or_else(|| values.get("secret"))
                .or_else(|| prompt.env_var.as_deref().and_then(|ev| values.get(ev)))
                .or_else(|| values.get(&prompt.service))
                .or_else(|| if values.len() == 1 { values.values().next() } else { None })
                .ok_or_else(|| anyhow!("Missing secret value for prompt '{prompt_id}'"))?;

            validate_secret_value(raw_val)?;
            let verify = store_keychain_secret(
                &prompt.service,
                &prompt.account,
                raw_val,
                Some(&prompt.label),
                prompt.env_var.as_deref(),
                Some(&prompt.reason),
                prompt.portal_url.as_deref(),
            )
            .await?;
            verified_bytes = verify.verified_bytes;
            stored_fields.push(verify);
        } else {
            // Validate all submitted fields before performing any Keychain writes.
            let mut planned: Vec<(&SecretPromptField, &str)> = Vec::with_capacity(prompt.fields.len());
            for field in &prompt.fields {
                let raw_val = values
                    .get(&field.key)
                    .or_else(|| field.env_var.as_deref().and_then(|ev| values.get(ev)))
                    .or_else(|| values.get(&field.service))
                    .ok_or_else(|| anyhow!("Missing value for required field '{}' ({})", field.key, field.label))?;
                validate_secret_value(raw_val)?;
                planned.push((field, raw_val.as_str()));
            }

            for (field, raw_val) in planned {
                let verify = store_keychain_secret(
                    &field.service,
                    &field.account,
                    raw_val,
                    Some(&field.label),
                    field.env_var.as_deref(),
                    Some(&prompt.reason),
                    prompt.portal_url.as_deref(),
                )
                .await?;
                verified_bytes += verify.verified_bytes;
                stored_fields.push(verify);
            }
        }

        let outcome = SecretPromptOutcome {
            ok: true,
            status: "stored".to_string(),
            service: prompt.service.clone(),
            account: prompt.account.clone(),
            env_var: prompt.env_var.clone(),
            verified_bytes,
            stored_fields,
            usage_hint: build_stored_usage_hint(&prompt.service, &prompt.account, prompt.env_var.as_deref(), &prompt.fields),
        };

        let removed = {
            let mut guard = self.pending.write().unwrap_or_else(|e| e.into_inner());
            guard.remove(prompt_id)
        };
        if let Some(entry) = removed {
            let _ = entry.waiter.send(outcome.clone());
        }

        Ok(outcome)
    }

    /// Cancels a pending prompt, signals its awaiting caller with `status: "cancelled"`,
    /// and returns the cancelled prompt metadata so callers can emit WS clear events.
    pub fn cancel_prompt(&self, prompt_id: &str, reason: Option<&str>) -> Option<SecretPromptRequest> {
        let entry = {
            let mut guard = self.pending.write().unwrap_or_else(|e| e.into_inner());
            guard.remove(prompt_id)?
        };
        let why = reason.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("cancelled by user");
        let outcome = SecretPromptOutcome {
            ok: false,
            status: "cancelled".to_string(),
            service: entry.request.service.clone(),
            account: entry.request.account.clone(),
            env_var: entry.request.env_var.clone(),
            verified_bytes: 0,
            stored_fields: Vec::new(),
            usage_hint: format!("Secret prompt '{}' was cancelled ({why}).", entry.request.label),
        };
        let _ = entry.waiter.send(outcome);
        Some(entry.request)
    }
}

// ---------------------------------------------------------------------------
// Unit tests (they never touch the real Keychain)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn without() -> SandboxPolicy {
        SandboxPolicy::new(nb_core::SandboxMode::Off, "/tmp".into())
    }
    use std::sync::Arc;

    #[test]
    fn validate_env_var_name_accepts_safe_and_blocks_dangerous_names() {
        assert_eq!(validate_env_var_name("ELEVENLABS_API_KEY").unwrap(), "ELEVENLABS_API_KEY");
        assert_eq!(validate_env_var_name("_PRIVATE_TOKEN_2").unwrap(), "_PRIVATE_TOKEN_2");

        for bad in [
            "",
            "PATH",
            "path",
            "HOME",
            "SHELL",
            "USER",
            "IFS",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "DYLD_LIBRARY_PATH",
            "dyld_framework_path",
            "BASH_ENV",
            "ZDOTDIR",
            "bad-name",
            "123VAR",
            "HAS SPACE",
            "NO$DOLLAR",
        ] {
            assert!(validate_env_var_name(bad).is_err(), "expected '{bad}' to be rejected");
        }

        let too_long = "A".repeat(65);
        assert!(validate_env_var_name(&too_long).is_err());
        let max_valid = "A".repeat(64);
        assert!(validate_env_var_name(&max_valid).is_ok());
    }

    #[test]
    fn validate_keychain_token_enforces_bounds_and_ascii() {
        assert_eq!(validate_keychain_token("service", "  dev.nbcode.stripe  ").unwrap(), "dev.nbcode.stripe");
        assert!(validate_keychain_token("service", "   ").is_err());
        assert!(validate_keychain_token("service", "bad\nline").is_err());
        assert!(validate_keychain_token("service", "bad\rline").is_err());
        assert!(validate_keychain_token("service", "bad\0nul").is_err());
        assert!(validate_keychain_token("service", &"x".repeat(161)).is_err());
        assert!(validate_keychain_token("service", &"x".repeat(160)).is_ok());
    }

    #[test]
    fn redact_secrets_scrubs_raw_trimmed_base64_and_url_encoded_variants() {
        let raw_secret = "sk+live/9876=alpha&beta";
        let b64_secret = STANDARD_NO_PAD.encode(raw_secret.as_bytes());
        let url_upper = percent_encode_bytes(raw_secret.as_bytes(), true, false);
        let url_lower = percent_encode_bytes(raw_secret.as_bytes(), false, false);

        let padded_secret = "  my_token_with_spaces  ";
        let trimmed_secret = padded_secret.trim();

        let sample = format!(
            "raw={raw_secret}\nauth=Basic {b64_secret}\nquery=?k={url_upper}&k2={url_lower}\ntrimmed={trimmed_secret}\nsafe=visible_value"
        );

        let secrets = vec![
            ("STRIPE_API_KEY".to_string(), raw_secret.to_string()),
            ("OTHER_KEY".to_string(), padded_secret.to_string()),
            ("TOO_SHORT".to_string(), "abc".to_string()),
        ];

        let scrubbed = redact_secrets_from_text(&sample, &secrets);
        assert!(!scrubbed.contains(raw_secret), "raw secret leaked");
        assert!(!scrubbed.contains(&b64_secret), "base64 secret leaked");
        assert!(!scrubbed.contains(&url_upper), "uppercase URL-encoded secret leaked");
        assert!(!scrubbed.contains(&url_lower), "lowercase URL-encoded secret leaked");
        assert!(!scrubbed.contains(trimmed_secret), "trimmed secret leaked");
        assert!(scrubbed.contains("[REDACTED:STRIPE_API_KEY]"));
        assert!(scrubbed.contains("[REDACTED:OTHER_KEY]"));
        assert!(scrubbed.contains("safe=visible_value"));
        // Short (<4) secret must not redact ordinary text
        assert_eq!(redact_secrets_from_text("abcdef", &[("S".to_string(), "abc".to_string())]), "abcdef");
    }

    #[test]
    fn a_secret_is_recognised_inside_other_encodings() {
        let secrets = |s: &str| [("KEY".to_string(), s.to_string())];
        let password = "pa55/w+rd?ünï";
        for user in ["a", "bo", "eve"] {
            for engine in [base64::engine::general_purpose::STANDARD, base64::engine::general_purpose::URL_SAFE] {
                let header = format!("Authorization: Basic {}", engine.encode(format!("{user}:{password}")));
                let clean = redact_secrets_from_text(&header, &secrets(password));
                assert!(clean.contains("[REDACTED:KEY]"), "{clean}");
                assert!(clean.len() < "Authorization: Basic [REDACTED:KEY]".len() + 10, "{clean}");
            }
        }
        let key = "-----BEGIN KEY-----\nMIIEvQIBADANBgkqhkiG\nw0BAQEFAASCBKcwggSj\n-----END KEY-----\n";
        for printed in [
            serde_json::json!({ "key": key }).to_string(),
            key.replace('\n', "\r\n"),
            "line 2: MIIEvQIBADANBgkqhkiG".to_string(),
            hex::encode(key),
            hex::encode_upper(key),
        ] {
            let clean = redact_secrets_from_text(&printed, &secrets(key));
            assert!(!clean.contains("MIIEvQIBADANBgkqhkiG"), "{clean}");
            assert!(clean.contains("[REDACTED:KEY]"), "{clean}");
        }
    }

    #[tokio::test]
    async fn prompt_hub_pending_ordering_and_cancel_flow() {
        let hub = Arc::new(KeychainPromptHub::default());
        let (tx1, rx1) = oneshot::channel::<String>();
        let (tx2, rx2) = oneshot::channel::<String>();

        let h1 = Arc::clone(&hub);
        let task1 = tokio::spawn(async move {
            h1.request_secret(
                CreateSecretPromptReq {
                    service: "dev.nbcode.test.first".to_string(),
                    account: "default".to_string(),
                    label: "First API Key".to_string(),
                    reason: "Unit test #1".to_string(),
                    portal_url: Some("https://example.com/keys".to_string()),
                    env_var: Some("FIRST_API_KEY".to_string()),
                    requested_by: Some("test-agent".to_string()),
                    thread_id: Some("thr_1".to_string()),
                    project_id: None,
                    fields: Vec::new(),
                    force_prompt: true, // bypasses real Keychain lookup
                    timeout_secs: Some(30),
                    lane_id: None,
                    for_project: None,
                    project_title: None,
                },
                move |p| {
                    let _ = tx1.send(p.id.clone());
                },
            )
            .await
        });

        let id1 = rx1.await.expect("first prompt created");
        tokio::time::sleep(Duration::from_millis(5)).await;

        let h2 = Arc::clone(&hub);
        let task2 = tokio::spawn(async move {
            h2.request_secret(
                CreateSecretPromptReq {
                    service: "dev.nbcode.test.second".to_string(),
                    account: "acct2".to_string(),
                    label: "Second API Key".to_string(),
                    reason: "Unit test #2".to_string(),
                    portal_url: None,
                    env_var: Some("SECOND_API_KEY".to_string()),
                    requested_by: None,
                    thread_id: None,
                    project_id: None,
                    fields: Vec::new(),
                    force_prompt: true, // bypasses real Keychain lookup
                    timeout_secs: Some(30),
                    lane_id: None,
                    for_project: None,
                    project_title: None,
                },
                move |p| {
                    let _ = tx2.send(p.id.clone());
                },
            )
            .await
        });

        let id2 = rx2.await.expect("second prompt created");

        let pending = hub.list_pending();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].id, id1);
        assert_eq!(pending[1].id, id2);
        assert!(pending[0].created_at_ms <= pending[1].created_at_ms);
        assert_eq!(pending[0].requested_by, "test-agent");
        assert_eq!(pending[1].requested_by, "An agent");

        // Cancel first prompt and verify waiter receives cancelled outcome
        let cancelled1 = hub.cancel_prompt(&id1, Some("user declined")).expect("first prompt existed");
        assert_eq!(cancelled1.id, id1);

        let out1 = task1.await.expect("task1 joined").expect("request_secret ok");
        assert!(!out1.ok);
        assert_eq!(out1.status, "cancelled");
        assert!(out1.usage_hint.contains("user declined"));

        let remaining = hub.list_pending();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, id2);

        // Cancel second prompt and verify hub drains completely
        let cancelled2 = hub.cancel_prompt(&id2, None).expect("second prompt existed");
        assert_eq!(cancelled2.id, id2);
        let out2 = task2.await.expect("task2 joined").expect("request_secret ok");
        assert!(!out2.ok);
        assert_eq!(out2.status, "cancelled");
        assert!(hub.list_pending().is_empty());
        assert!(hub.cancel_prompt(&id2, None).is_none());
    }

    #[test]
    fn metadata_index_serialization_contains_zero_secret_values() {
        let super_secret = "sk-live-SUPER_SECRET_NEVER_WRITE_TO_DISK_987654321";
        let b64_secret = STANDARD_NO_PAD.encode(super_secret.as_bytes());
        let url_secret = percent_encode_bytes(super_secret.as_bytes(), true, false);

        let index = KeychainIndexFile {
            version: INDEX_SCHEMA_VERSION,
            entries: vec![KeychainIndexRecord {
                service: "dev.nbcode.elevenlabs".to_string(),
                account: "default".to_string(),
                label: "ElevenLabs API Key".to_string(),
                env_var: Some("ELEVENLABS_API_KEY".to_string()),
                reason: Some("Voice synthesis".to_string()),
                portal_url: Some("https://elevenlabs.io/app/settings/api-keys".to_string()),
                verified_bytes: super_secret.len(),
                updated_at: "2026-12-21T08:00:00Z".to_string(),
            }],
        };

        let tmp_dir = std::env::temp_dir().join(format!("nb-keychain-idx-test-{}", nb_core::new_id("t")));
        let tmp_path = tmp_dir.join("keychain-index.json");
        save_index_to_path(&tmp_path, &index).expect("atomic save index");

        let serialized = std::fs::read_to_string(&tmp_path).expect("read serialized index");
        assert!(!serialized.contains(super_secret));
        assert!(!serialized.contains(&b64_secret));
        assert!(!serialized.contains(&url_secret));
        assert!(serialized.contains("dev.nbcode.elevenlabs"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&tmp_path).expect("stat index").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "index file must have 0600 permissions");
        }

        let reloaded = load_index_from_path(&tmp_path).unwrap();
        assert_eq!(reloaded.entries.len(), 1);
        assert_eq!(reloaded.entries[0].service, "dev.nbcode.elevenlabs");
        assert_eq!(reloaded.entries[0].verified_bytes, super_secret.len());

        std::fs::write(&tmp_path, "{ \"entries\": [").unwrap();
        let damaged = load_index_from_path(&tmp_path).unwrap_err().to_string();
        assert!(damaged.contains("damaged") && damaged.contains("keychain-index.json"), "{damaged}");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn secret_prompt_field_serde_defaults_is_secret_to_true() {
        let json_str = r#"{
            "key": "api_key",
            "label": "API Key",
            "service": "dev.nbcode.demo"
        }"#;
        let field: SecretPromptField = serde_json::from_str(json_str).expect("deserialize field");
        assert!(field.is_secret);
        assert_eq!(field.account, "default");
        assert!(field.env_var.is_none());
        assert!(field.placeholder.is_none());
    }

    #[tokio::test]
    async fn two_projects_that_ask_under_one_name_get_a_key_each() {
        let hub = Arc::new(KeychainPromptHub::default());
        let projects = [nb_core::new_id("proj"), nb_core::new_id("proj")];
        let ask = |project: &str, force_prompt| CreateSecretPromptReq {
            service: "stripe-of-two".into(),
            account: "default".into(),
            label: "Stripe".into(),
            reason: "Test".into(),
            portal_url: None,
            env_var: Some("STRIPE_KEY".into()),
            requested_by: None,
            thread_id: None,
            project_id: None,
            fields: Vec::new(),
            force_prompt,
            timeout_secs: Some(30),
            lane_id: None,
            for_project: Some(project.into()),
            project_title: None,
        };
        let give = async |project: &str, force: bool, value: &str| {
            let (tell, told) = tokio::sync::oneshot::channel();
            let (hub, req) = (hub.clone(), ask(project, force));
            let asked = tokio::spawn({
                let hub = hub.clone();
                async move { hub.request_secret(req, move |prompt| drop(tell.send(prompt.id.clone()))).await.unwrap() }
            });
            hub.submit_prompt(&told.await.unwrap(), HashMap::from([("value".into(), value.into())])).await.unwrap();
            asked.await.unwrap()
        };
        assert!(give(&projects[0], false, "key-of-one").await.usage_hint.contains("without `secrets`"));
        give(&projects[1], false, "key-of-two").await;
        give(&projects[1], true, "newer-of-two").await;
        for (project, value) in projects.iter().zip(["key-of-one", "newer-of-two"]) {
            let service = crate::project_keys::own_service(project);
            assert_eq!(read_keychain_secret_raw(&service, "STRIPE_KEY").await.unwrap().as_deref(), Some(value));
            let again = hub.request_secret(ask(project, false), |_| panic!("it is there")).await.unwrap();
            assert_eq!(again.status, "already_stored");
        }
        assert_eq!(read_keychain_secret_raw("stripe-of-two", "default").await.unwrap(), None);
        // Nor by naming it.
        let mut foreign = ask(&projects[0], true);
        (foreign.service, foreign.account, foreign.env_var) = (crate::project_keys::own_service(&projects[1]), "STRIPE_KEY".into(), None);
        let said = hub.request_secret(foreign, |_| panic!("nobody is asked")).await.unwrap_err();
        assert!(said.to_string().contains("another project"), "{said:#}");
    }

    #[tokio::test]
    async fn prompt_hub_validation_retry_on_bad_submit_and_drop_cleanup() {
        let hub = Arc::new(KeychainPromptHub::default());

        // Reject blocked env_var before creating prompt
        let bad_env = hub
            .request_secret(
                CreateSecretPromptReq {
                    service: "dev.nbcode.test".to_string(),
                    account: "default".to_string(),
                    label: "Bad".to_string(),
                    reason: "Test".to_string(),
                    portal_url: None,
                    env_var: Some("DYLD_INSERT_LIBRARIES".to_string()),
                    requested_by: None,
                    thread_id: None,
                    project_id: None,
                    fields: Vec::new(),
                    force_prompt: true,
                    timeout_secs: Some(30),
                    lane_id: None,
                    for_project: None,
                    project_title: None,
                },
                |_| unreachable!("must not create prompt for blocked env_var"),
            )
            .await;
        assert!(bad_env.is_err());
        assert!(hub.list_pending().is_empty());

        // Create a pending prompt, attempt empty submit (must error AND keep prompt pending!),
        // then drop/abort waiter and verify PendingCleanupGuard removes it cleanly.
        let (tx, rx) = oneshot::channel::<String>();
        let h = Arc::clone(&hub);
        let handle = tokio::spawn(async move {
            let _ = h
                .request_secret(
                    CreateSecretPromptReq {
                        service: "dev.nbcode.test.retry".to_string(),
                        account: "default".to_string(),
                        label: "Retry Key".to_string(),
                        reason: "Test retry semantics".to_string(),
                        portal_url: None,
                        env_var: Some("RETRY_API_KEY".to_string()),
                        requested_by: None,
                        thread_id: None,
                        project_id: None,
                        fields: Vec::new(),
                        force_prompt: true,
                        timeout_secs: Some(30),
                        lane_id: None,
                        for_project: None,
                        project_title: None,
                    },
                    move |p| {
                        let _ = tx.send(p.id.clone());
                    },
                )
                .await;
        });

        let prompt_id = rx.await.expect("prompt created");
        assert_eq!(hub.list_pending().len(), 1);

        // Empty submission must fail while preserving the pending prompt for retry
        let empty_submit = hub.submit_prompt(&prompt_id, HashMap::from([("value".to_string(), "".to_string())])).await;
        assert!(empty_submit.is_err());
        assert!(hub.get_pending(&prompt_id).is_some(), "failed submission must keep prompt pending for retry");

        // Unknown prompt id errors cleanly
        assert!(hub.submit_prompt("sec_nonexistent", HashMap::new()).await.is_err());

        // Aborting the awaiting future must trigger PendingCleanupGuard
        handle.abort();
        let _ = handle.await;
        assert!(hub.list_pending().is_empty(), "aborted request_secret must clean up pending entry");
    }

    #[tokio::test]
    async fn run_command_rejects_invalid_requests_before_keychain_access() {
        // Empty secrets
        let err = run_command_with_keychain_secrets(
            SecretRunReq {
                secrets: Vec::new(),
                command: "echo hi".to_string(),
                cwd: None,
                timeout_secs: None,
                thread_id: None,
                lane_id: None,
            },
            without(),
        )
        .await;
        assert!(err.is_err());

        // Blocked env var
        let err = run_command_with_keychain_secrets(
            SecretRunReq {
                secrets: vec![SecretEnvBinding {
                    service: "dev.nbcode.test".to_string(),
                    account: "default".to_string(),
                    env_var: "PATH".to_string(),
                }],
                command: "echo hi".to_string(),
                cwd: None,
                timeout_secs: None,
                thread_id: None,
                lane_id: None,
            },
            without(),
        )
        .await;
        assert!(err.is_err());

        // >16 bindings
        let too_many: Vec<SecretEnvBinding> = (0..17)
            .map(|i| SecretEnvBinding {
                service: format!("dev.nbcode.s{i}"),
                account: "default".to_string(),
                env_var: format!("SECRET_{i}"),
            })
            .collect();
        let err = run_command_with_keychain_secrets(
            SecretRunReq {
                secrets: too_many,
                command: "echo hi".to_string(),
                cwd: None,
                timeout_secs: None,
                thread_id: None,
                lane_id: None,
            },
            without(),
        )
        .await;
        assert!(err.is_err());

        // Non-existent cwd
        let err = run_command_with_keychain_secrets(
            SecretRunReq {
                secrets: vec![SecretEnvBinding {
                    service: "dev.nbcode.test".to_string(),
                    account: "default".to_string(),
                    env_var: "VALID_KEY".to_string(),
                }],
                command: "echo hi".to_string(),
                cwd: Some("/nonexistent/nb-code-test-dir-xyz".to_string()),
                timeout_secs: None,
                thread_id: None,
                lane_id: None,
            },
            without(),
        )
        .await;
        assert!(err.is_err());
    }
}

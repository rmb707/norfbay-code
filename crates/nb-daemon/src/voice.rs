use crate::riku::Riku;
use anyhow::{Context, Result, bail};
use base64::Engine;
use nb_providers::nbrouter::{self, NBRouterClient};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::Command;

const DEFAULT_MLX_STT_MODEL: &str = "mlx-community/Qwen3-ASR-1.7B-8bit";
const DEFAULT_MLX_TTS_MODEL: &str = "mlx-community/Qwen3-TTS-12Hz-1.7B-VoiceDesign-4bit";

const MLX_STT_CANDIDATES: &[&str] = &[
    "mlx-community/Qwen3-ASR-1.7B-8bit",
    "mlx-community/Qwen3-ASR-0.6B-8bit",
    "mlx-community/parakeet-tdt-0.6b-v2",
    "mlx-community/whisper-large-v3-turbo",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceCapabilities {
    pub ok: bool,
    pub on_device: bool,
    pub idle_ram_mb: u32,
    pub stt_ready: bool,
    pub stt_engine: String,
    pub stt_model: String,
    pub tts_ready: bool,
    pub tts_engine: String,
    pub tts_model: String,
    pub ffmpeg_ready: bool,
    /// What to install when dictation or reading aloud isn't ready.
    pub stt_missing: Option<String>,
    pub tts_missing: Option<String>,
    #[serde(default)]
    pub riku_ready: bool,
    #[serde(default)]
    pub has_recognizer: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TranscribeReq {
    /// Base64 audio payload (with or without `data:audio/...;base64,` prefix)
    pub audio_base64: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    /// `"nbrouter"` sends the recording to NBRouter. `"riku"` uses local Riku.
    /// Anything else stays on this computer.
    #[serde(default)]
    pub engine: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpeakReq {
    pub text: String,
    /// `"auto"` (configured `NB_RIKU_URL` when running, else macOS `say` / `espeak` / MLX),
    /// `"riku"`, `"mlx"`, `"system"`, or `"nbrouter"`, which sends the text to NBRouter.
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub speed: Option<f32>,
}

#[derive(Debug, Clone, Deserialize)]
struct RikuHealth {
    #[serde(default)]
    status: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    stt_model: Option<String>,
    #[serde(default)]
    tts_model: Option<String>,
    #[serde(default)]
    peak_rss_mb: Option<f64>,
    #[serde(default)]
    capabilities: Option<RikuCaps>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RikuCaps {
    #[serde(default)]
    stt_fast: bool,
    #[serde(default)]
    tts: bool,
    #[serde(default)]
    tts_44k: bool,
}

fn riku_base_url() -> Option<String> {
    std::env::var("NB_RIKU_URL").ok().map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty())
}

fn is_loopback_url(url: &str) -> bool {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")).unwrap_or(url);
    let host_port = rest.split('/').next().unwrap_or("");
    let host = if host_port.starts_with('[') {
        host_port.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn riku_http_client(timeout: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(250))
        .timeout(timeout)
        .no_proxy()
        .build()
        .context("failed to build local Riku HTTP client")
}

async fn probe_riku_at(base_url: &str) -> Option<RikuHealth> {
    if !is_loopback_url(base_url) {
        return None;
    }
    let client = riku_http_client(Duration::from_millis(500)).ok()?;
    let resp = client.get(format!("{base_url}/health")).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let health: RikuHealth = resp.json().await.ok()?;
    (health.status == "ok").then_some(health)
}

async fn normalize_to_wav_16k(tmp_dir: &Path, bytes: &[u8], raw_ext: &str) -> Result<PathBuf> {
    let raw_path = tmp_dir.join(format!("input.{raw_ext}"));
    std::fs::write(&raw_path, bytes)?;
    if raw_ext == "wav" {
        return Ok(raw_path);
    }
    let Some(ffmpeg) = find_bin(&["ffmpeg"]) else {
        return Ok(raw_path);
    };
    let wav_path = tmp_dir.join("input_16k.wav");
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        Command::new(ffmpeg)
            .args(["-y", "-i", &raw_path.display().to_string(), "-ar", "16000", "-ac", "1", "-f", "wav", &wav_path.display().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("Reading the recording took too long.")??;
    if !out.status.success() || !wav_path.is_file() {
        bail!("The recording can't be read. {}", last_line(&out.stderr));
    }
    Ok(wav_path)
}

async fn riku_transcribe_at(base_url: &str, wav_bytes: Vec<u8>, started: Instant) -> Result<Value> {
    if !is_loopback_url(base_url) {
        bail!("Local Riku voice URL must point to loopback (127.0.0.1 / localhost).");
    }
    let client = riku_http_client(patience_for(wav_bytes.len() as u64))?;
    let resp = client
        .post(format!("{base_url}/v1/audio/transcriptions?mode=fast"))
        .header("Content-Type", "audio/wav")
        .body(wav_bytes)
        .send()
        .await
        .context("Could not reach local Riku voice server")?;
    let status = resp.status();
    let body: Value = resp.json().await.context("Invalid JSON from local Riku voice server")?;
    if !status.is_success() {
        let msg = body.get("error").and_then(Value::as_str).unwrap_or("transcription failed");
        bail!("Riku transcription failed: {msg}");
    }
    let text = body.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let model = body.get("engine").and_then(Value::as_str).unwrap_or("riku").to_string();
    Ok(json!({
        "ok": true,
        "text": text,
        "engine": "riku",
        "model": model,
        "on_device": true,
        "latency_ms": started.elapsed().as_millis() as i64,
        "audio_s": body.get("audio_s").cloned().unwrap_or(Value::Null),
        "rtf": body.get("rtf").cloned().unwrap_or(Value::Null),
    }))
}

async fn riku_speak_at(base_url: &str, text: &str, voice: Option<&str>, speed: Option<f32>, started: Instant) -> Result<Value> {
    if !is_loopback_url(base_url) {
        bail!("Local Riku voice URL must point to loopback (127.0.0.1 / localhost).");
    }
    let client = riku_http_client(Duration::from_secs(45))?;
    let mut payload = json!({ "input": text });
    if let Some(v) = voice.map(str::trim).filter(|v| !v.is_empty()) {
        payload["voice"] = json!(v);
    }
    if let Some(sp) = speed.filter(|s| s.is_finite() && *s >= 0.5 && *s <= 2.5) {
        payload["speed"] = json!(sp);
    }
    let resp = client
        .post(format!("{base_url}/v1/audio/speech"))
        .json(&payload)
        .send()
        .await
        .context("Could not reach local Riku voice server")?;
    let status = resp.status();
    if !status.is_success() {
        let err_txt = resp.text().await.unwrap_or_default();
        bail!("Riku speech synthesis failed ({status}): {}", err_txt.trim());
    }
    let model = resp.headers().get("X-Riku-Model").and_then(|v| v.to_str().ok()).unwrap_or("riku-talk").to_string();
    let used_voice = resp
        .headers()
        .get("X-Riku-Voice")
        .and_then(|v| v.to_str().ok())
        .map(String::from)
        .or_else(|| voice.map(String::from))
        .unwrap_or_else(|| "default".to_string());
    let mime = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("audio/wav").to_string();
    let wav_bytes = resp.bytes().await.context("Failed reading audio bytes from Riku")?;
    if wav_bytes.is_empty() {
        bail!("Riku returned empty audio.");
    }
    Ok(json!({
        "ok": true,
        "engine": "riku",
        "model": model,
        "voice": used_voice,
        "mime_type": mime,
        "audio_base64": base64::engine::general_purpose::STANDARD.encode(&wav_bytes),
        "latency_ms": started.elapsed().as_millis() as i64,
    }))
}

/// The saved router and account key, for the two voice calls that leave this computer.
async fn nbrouter_session() -> Result<(NBRouterClient, String)> {
    tokio::task::spawn_blocking(|| {
        let key = nbrouter::resolve_api_key().context("Connect an NBRouter key first")?;
        let url = nbrouter::load_configured_router_url(&nb_core::nb_home_dir());
        Ok((NBRouterClient::new(url)?, key))
    })
    .await?
}

fn find_bin(names: &[&str]) -> Option<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let extra_dirs = [format!("{home}/.local/bin"), "/opt/homebrew/bin".to_string(), "/usr/local/bin".to_string(), "/usr/bin".to_string()];
    for name in names {
        for dir in &extra_dirs {
            let p = Path::new(dir).join(name);
            if p.is_file() {
                return Some(p);
            }
        }
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn hf_model_cached(repo_id: &str) -> bool {
    let Ok(home) = std::env::var("HOME") else {
        return false;
    };
    let dir_name = format!("models--{}", repo_id.replace('/', "--"));
    PathBuf::from(home).join(".cache/huggingface/hub").join(dir_name).is_dir()
}

fn hf_whisper_has_processor(repo_id: &str) -> bool {
    let Ok(home) = std::env::var("HOME") else {
        return false;
    };
    let snap_root =
        PathBuf::from(home).join(".cache/huggingface/hub").join(format!("models--{}", repo_id.replace('/', "--"))).join("snapshots");
    let Ok(entries) = std::fs::read_dir(snap_root) else {
        return false;
    };
    for entry in entries.flatten() {
        if entry.path().join("preprocessor_config.json").is_file() {
            return true;
        }
    }
    false
}

fn resolve_mlx_stt_model() -> String {
    if let Ok(explicit) = std::env::var("NB_VOICE_STT_MODEL")
        && !explicit.trim().is_empty()
    {
        return explicit.trim().to_string();
    }
    for candidate in MLX_STT_CANDIDATES {
        if !hf_model_cached(candidate) {
            continue;
        }
        // mlx-audio Whisper requires preprocessor_config.json inside the HF snapshot
        if candidate.to_ascii_lowercase().contains("whisper") && !hf_whisper_has_processor(candidate) {
            continue;
        }
        return (*candidate).to_string();
    }
    DEFAULT_MLX_STT_MODEL.to_string()
}

const MLX_STT: &[&str] = &["mlx_audio.stt.generate"];
const MLX_TTS: &[&str] = &["mlx_audio.tts.generate"];
/// Homebrew called it `whisper-cpp` at first.
const WHISPER: &[&str] = &["whisper-cli", "whisper-cpp"];
const ESPEAK: &[&str] = &["espeak-ng", "espeak"];
/// About four and a half minutes of speech.
const MAX_SPOKEN_CHARS: usize = 4_000;

/// The model whisper.cpp should use: `NB_VOICE_STT_MODEL` if it is a file, else the largest one found where
/// whisper.cpp and its packages keep them. Without one it can't transcribe anything.
fn whisper_model() -> Option<PathBuf> {
    let chosen = std::env::var("NB_VOICE_STT_MODEL").map(PathBuf::from).ok().filter(|p| p.is_file());
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    chosen.or_else(|| {
        largest_model(&[
            home.join(".cache/whisper.cpp"),
            home.join(".local/share/whisper.cpp"),
            home.join("whisper.cpp/models"),
            "/opt/homebrew/share/whisper-cpp".into(),
            "/usr/local/share/whisper-cpp".into(),
            "/usr/share/whisper.cpp/models".into(),
            "/usr/share/whisper.cpp-models".into(),
        ])
    })
}

fn largest_model(folders: &[PathBuf]) -> Option<PathBuf> {
    folders
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten().map(|e| e.path()))
        .filter(|path| {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            // The packages ship tiny `for-tests` models that recognise nothing.
            name.starts_with("ggml-") && name.ends_with(".bin") && !name.contains("for-tests") && !name.contains("silero")
        })
        .max_by_key(|path| path.metadata().map(|m| m.len()).unwrap_or(0))
}

fn stt_missing(mlx: bool, whisper: bool, model: bool, ffmpeg: bool) -> Option<&'static str> {
    if !mlx && !whisper {
        Some(if cfg!(target_os = "macos") {
            "Dictation needs a speech recognizer. Install mlx-audio (`pip install mlx-audio`) or whisper.cpp (`brew install whisper-cpp`)."
        } else {
            "Dictation needs a speech recognizer. Install whisper.cpp so that `whisper-cli` is on your PATH."
        })
    } else if !mlx && !model {
        Some("whisper.cpp is installed but has no model. Put one, such as ggml-base.bin, in ~/.cache/whisper.cpp.")
    } else if !ffmpeg {
        Some("Dictation needs `ffmpeg` to read the recording. Install it with your package manager.")
    } else {
        None
    }
}

fn tts_missing() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reading aloud needs the `say` command, which every Mac has, but it was not found."
    } else {
        "Reading aloud needs a speech program on this computer. Install `espeak-ng` with your package manager."
    }
}

/// A folder only this user can read, because it holds what someone said. Deleted when dropped.
struct PrivateFolder(PathBuf);

impl PrivateFolder {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(nb_core::new_id("nb-voice"));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&path).with_context(|| format!("could not create {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for PrivateFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn voice_status() -> VoiceCapabilities {
    let mlx_tts = find_bin(MLX_TTS);
    let mac_say = find_bin(&["say"]);
    let ffmpeg = find_bin(&["ffmpeg"]);

    let tts_model =
        std::env::var("NB_VOICE_TTS_MODEL").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| DEFAULT_MLX_TTS_MODEL.to_string());

    // Riku is part of NB Code: without any recognizer the person is offered its download.
    let riku = Riku::new().installed();
    let stt_engine = if riku.is_some() {
        "Riku (on-device)"
    } else if find_bin(MLX_STT).is_some() {
        "mlx-audio (Apple Silicon Metal)"
    } else if find_bin(WHISPER).is_some() {
        "whisper.cpp (local)"
    } else {
        "Riku (on-device, not downloaded)"
    };
    let has_recognizer = riku.is_some() || another_recognizer();
    let stt_model = riku.map_or_else(resolve_mlx_stt_model, |(version, _)| format!("riku-en-v{version}"));
    // In the order `speak_text` tries them.
    let tts_engine = if mac_say.is_some() {
        "macOS Speech"
    } else if find_bin(ESPEAK).is_some() {
        "eSpeak"
    } else if mlx_tts.is_some() {
        "mlx-audio"
    } else {
        "none"
    };

    VoiceCapabilities {
        ok: true,
        on_device: true,
        idle_ram_mb: 0,
        stt_ready: true,
        stt_engine: stt_engine.into(),
        stt_model,
        tts_ready: tts_engine != "none",
        tts_engine: tts_engine.into(),
        tts_model,
        ffmpeg_ready: ffmpeg.is_some(),
        stt_missing: None,
        tts_missing: (tts_engine == "none").then(|| tts_missing().into()),
        riku_ready: false,
        has_recognizer,
    }
}

/// Live capability probe; checks `NB_RIKU_URL` only when explicitly configured.
pub async fn voice_status_async() -> VoiceCapabilities {
    voice_status_with_riku_url(riku_base_url().as_deref()).await
}

async fn voice_status_with_riku_url(base_url: Option<&str>) -> VoiceCapabilities {
    let mut caps = voice_status();
    let Some(base_url) = base_url else {
        return caps;
    };
    if let Some(health) = probe_riku_at(base_url).await {
        let rc = health.capabilities.unwrap_or_default();
        caps.riku_ready = true;
        if let Some(rss) = health.peak_rss_mb {
            caps.idle_ram_mb = rss.max(0.0).round() as u32;
        }
        if rc.stt_fast {
            caps.stt_ready = true;
            caps.has_recognizer = true;
            caps.stt_engine = "Riku (on-device)".into();
            caps.stt_model = health.stt_model.or_else(|| health.model.clone()).unwrap_or_else(|| "riku-v4-nano".into());
            caps.stt_missing = None;
        }
        if rc.tts || rc.tts_44k {
            caps.tts_ready = true;
            caps.tts_engine = "Riku Talk (on-device)".into();
            caps.tts_model = health.tts_model.unwrap_or_else(|| "riku-talk".into());
            caps.tts_missing = None;
        }
    }
    caps
}

pub fn decode_audio_payload(raw: &str) -> Result<Vec<u8>> {
    let trimmed = raw.trim();
    let b64 = match trimmed.split_once(",") {
        Some((head, body)) if head.starts_with("data:") && head.contains("base64") => body.trim(),
        _ => trimmed,
    };
    if b64.is_empty() {
        bail!("audio payload is empty");
    }
    if b64.len() > 24 * 1024 * 1024 {
        bail!("audio clip exceeds 18 MB limit");
    }
    base64::engine::general_purpose::STANDARD.decode(b64).context("invalid base64 audio payload")
}

fn ext_for_mime(mime: Option<&str>) -> &'static str {
    let m = mime.unwrap_or("").to_ascii_lowercase();
    if m.contains("wav") {
        "wav"
    } else if m.contains("mp4") || m.contains("m4a") {
        "m4a"
    } else if m.contains("ogg") {
        "ogg"
    } else if m.contains("mpeg") || m.contains("mp3") {
        "mp3"
    } else {
        "webm"
    }
}

const TOO_LONG: &str = "The speech recognizer took too long.";

/// How long a recording may take to be written down: at least a minute, and never less than it takes to listen to it.
/// Recordings are 16-bit mono at 16 kHz by then, so 32,000 bytes a second.
fn patience_for(bytes: u64) -> Duration {
    Duration::from_secs(60 + bytes / 32_000)
}

/// Programs print a page before they give up. What went wrong is on its last line.
fn last_line(printed: &[u8]) -> String {
    String::from_utf8_lossy(printed).lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default().chars().take(300).collect()
}

/// Writes a recording down with the Riku that NB Code runs itself.
async fn builtin_riku(version: u32, model: &Path, bytes: &[u8], raw_ext: &str, started: Instant) -> Result<Value> {
    let program = std::env::current_exe()?;
    let folder = PrivateFolder::new()?;
    let wav = normalize_to_wav_16k(&folder.0, bytes, raw_ext).await?;
    let patience = patience_for(std::fs::metadata(&wav).map_or(0, |file| file.len()));
    let text = crate::riku::run(&program, model, Some(&wav), patience).await?;
    Ok(json!({
        "ok": true,
        "text": text,
        "engine": "riku",
        "model": format!("riku-en-v{version}"),
        "on_device": true,
        "latency_ms": started.elapsed().as_millis() as i64,
    }))
}

/// Whether another recognizer on this computer can write speech down.
fn another_recognizer() -> bool {
    find_bin(MLX_STT).is_some() || (find_bin(WHISPER).is_some() && whisper_model().is_some())
}

/// What the person can be offered before they dictate: the Riku on this computer, and a newer one to download.
/// When a recognizer is already available, never blocks on the network: returns from local cache and refreshes in the background.
pub async fn riku_offer() -> Value {
    let riku = Riku::new();
    let installed = riku.installed().map(|(version, _)| version);
    let configured_riku = match riku_base_url() {
        Some(url) => probe_riku_at(&url).await.is_some_and(|h| h.capabilities.unwrap_or_default().stt_fast),
        None => false,
    };
    let other = another_recognizer() || configured_riku;
    let mut reply = json!({ "ok": true, "installed": installed, "other": other, "offer": null });
    if installed.is_some() || other {
        let (cached, fresh) = riku.cached_published();
        if let Some((version, bytes)) = cached
            && installed.is_none_or(|have| version > have)
        {
            reply["offer"] = json!({ "version": version, "bytes": bytes });
        }
        if !fresh {
            riku.refresh_in_background();
        }
        return reply;
    }
    match riku.published_now(Duration::from_secs(3)).await {
        Ok((version, bytes)) if installed.is_none_or(|have| version > have) => {
            reply["offer"] = json!({ "version": version, "bytes": bytes });
        }
        Ok(_) => {}
        Err(error) => reply["problem"] = json!(format!("Riku can't be downloaded right now. {error}")),
    }
    reply
}

/// Downloads the published Riku. Only called when the person asked for it.
pub async fn riku_download() -> Result<Value> {
    let (version, _) = Riku::new().install(&std::env::current_exe()?).await?;
    Ok(json!({ "ok": true, "installed": version }))
}

/// Transcribes a user dictation clip 100% on-device with 0 MB idle RAM (process exits immediately).
pub async fn transcribe_audio(req: TranscribeReq) -> Result<Value> {
    let started = Instant::now();
    let bytes = decode_audio_payload(&req.audio_base64)?;
    let router = if req.engine.as_deref() == Some("nbrouter") { Some(nbrouter_session().await?) } else { None };
    let engine_req = req.engine.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let raw_ext = ext_for_mime(req.mime_type.as_deref());

    // Local Riku HTTP server is used only when `NB_RIKU_URL` is explicitly set.
    let want_riku = matches!(engine_req, None | Some("auto") | Some("riku"));
    let force_riku = engine_req == Some("riku");
    if want_riku && let Some(base_url) = riku_base_url() {
        let riku_live = force_riku || probe_riku_at(&base_url).await.is_some_and(|h| h.capabilities.unwrap_or_default().stt_fast);
        if riku_live {
            let folder = PrivateFolder::new()?;
            let audio_path = normalize_to_wav_16k(&folder.0, &bytes, raw_ext).await?;
            let wav_bytes = std::fs::read(&audio_path)?;
            match riku_transcribe_at(&base_url, wav_bytes, started).await {
                Ok(val) => return Ok(val),
                Err(err) if force_riku => return Err(err),
                Err(_) => {}
            }
        }
    }

    let english = req.language.as_deref().map(str::trim).is_none_or(|l| l.is_empty() || l.to_ascii_lowercase().starts_with("en"));
    let readable_by_riku = raw_ext == "wav" || find_bin(&["ffmpeg"]).is_some();
    // Riku writes English. For another language a recognizer that knows it goes first.
    let another = another_recognizer();
    if router.is_none()
        && (english || !another)
        && readable_by_riku
        && matches!(engine_req, None | Some("auto") | Some("riku"))
        && let Some((version, model)) = Riku::new().installed()
    {
        match builtin_riku(version, &model, &bytes, raw_ext, started).await {
            Ok(written) => return Ok(written),
            // Without another recognizer, say why Riku didn't work.
            Err(error) if !another => return Err(error),
            Err(error) => tracing::warn!("Riku couldn't write the recording down: {error:#}"),
        }
    }

    let stt_model = resolve_mlx_stt_model();
    let whisper = find_bin(WHISPER).zip(whisper_model());
    let readable = raw_ext == "wav" || find_bin(&["ffmpeg"]).is_some();
    let recognizer = router.is_some() || find_bin(MLX_STT).is_some();
    if let Some(missing) = stt_missing(recognizer, find_bin(WHISPER).is_some(), whisper.is_some(), readable) {
        bail!(missing);
    }

    let folder = PrivateFolder::new()?;
    let tmp_dir = &folder.0;
    let audio_for_stt = normalize_to_wav_16k(tmp_dir, &bytes, raw_ext).await?;

    if let Some((router, key)) = router {
        let text = router.transcribe_audio(&key, std::fs::read(&audio_for_stt)?, req.language.as_deref()).await?;
        return Ok(json!({
            "ok": true,
            "text": text,
            "engine": "nbrouter",
            "model": "nb/stt-private",
            "on_device": false,
            "latency_ms": started.elapsed().as_millis() as i64,
        }));
    }

    let patience = patience_for(std::fs::metadata(&audio_for_stt).map_or(0, |file| file.len()));

    if let Some(mlx_stt) = find_bin(MLX_STT) {
        let out_prefix = tmp_dir.join("transcript");
        let mut cmd = Command::new(mlx_stt);
        cmd.args([
            "--model",
            &stt_model,
            "--audio",
            &audio_for_stt.display().to_string(),
            "--output-path",
            &out_prefix.display().to_string(),
            "--format",
            "txt",
        ]);
        if let Some(ref lang) = req.language
            && !lang.trim().is_empty()
        {
            cmd.args(["--language", lang.trim()]);
        }
        let output = tokio::time::timeout(
            patience,
            cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).output(),
        )
        .await
        .context(TOO_LONG)??;

        let txt_path = tmp_dir.join("transcript.txt");
        let text = if txt_path.is_file() {
            std::fs::read_to_string(&txt_path).unwrap_or_default()
        } else {
            String::from_utf8_lossy(&output.stdout).to_string()
        };
        let clean = text.trim().to_string();
        if !output.status.success() && clean.is_empty() {
            bail!("The speech recognizer stopped. {}", last_line(&output.stderr));
        }
        return Ok(json!({
            "ok": true,
            "text": clean,
            "engine": "mlx-audio",
            "model": stt_model,
            "on_device": true,
            "latency_ms": started.elapsed().as_millis() as i64,
        }));
    }

    if let Some((whisper, model)) = whisper {
        // Without a language it would take everything for English.
        let language = req.language.as_deref().map(str::trim).filter(|l| !l.is_empty()).unwrap_or("auto");
        let output = tokio::time::timeout(
            patience,
            Command::new(whisper)
                .arg("-m")
                .arg(&model)
                .arg("-f")
                .arg(&audio_for_stt)
                .args(["--no-timestamps", "-l", language])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .context(TOO_LONG)??;
        let clean = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !output.status.success() && clean.is_empty() {
            bail!("The speech recognizer stopped. {}", last_line(&output.stderr));
        }
        return Ok(json!({
            "ok": true,
            "text": clean,
            "engine": "whisper.cpp",
            "model": model.file_stem().and_then(|n| n.to_str()),
            "on_device": true,
            "latency_ms": started.elapsed().as_millis() as i64,
        }));
    }

    bail!("No speech recognizer was found.")
}

/// Synthesizes short spoken playback 100% on-device (0 MB idle RAM).
pub async fn speak_text(req: SpeakReq) -> Result<Value> {
    let started = Instant::now();
    let clean_text = spoken_part(req.text.trim());
    if clean_text.is_empty() {
        bail!("There is nothing to read aloud.");
    }
    if req.engine.as_deref() == Some("nbrouter") {
        let (router, key) = nbrouter_session().await?;
        let (audio, mime) = router.synthesize_speech(&key, &clean_text, req.voice.as_deref()).await?;
        return Ok(json!({
            "ok": true,
            "engine": "nbrouter",
            "model": "nb/tts-private",
            "mime_type": mime,
            "audio_base64": base64::engine::general_purpose::STANDARD.encode(&audio),
            "latency_ms": started.elapsed().as_millis() as i64,
        }));
    }

    let engine_req = req.engine.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let want_riku = matches!(engine_req, None | Some("auto") | Some("riku"));
    let force_riku = engine_req == Some("riku");
    if want_riku {
        if let Some(base_url) = riku_base_url() {
            let riku_live = force_riku
                || probe_riku_at(&base_url).await.is_some_and(|h| {
                    let c = h.capabilities.unwrap_or_default();
                    c.tts || c.tts_44k
                });
            if riku_live {
                match riku_speak_at(&base_url, &clean_text, req.voice.as_deref(), req.speed, started).await {
                    Ok(val) => return Ok(val),
                    Err(err) if force_riku => return Err(err),
                    Err(_) => {}
                }
            }
        } else if force_riku {
            bail!("Set NB_RIKU_URL to use a local Riku speech server.");
        }
    }

    let folder = PrivateFolder::new()?;
    let tmp_dir = &folder.0;

    let say = find_bin(&["say"]);
    let espeak = find_bin(ESPEAK);
    let want_mlx = req.engine.as_deref() == Some("mlx") || (say.is_none() && espeak.is_none());
    let tts_model =
        std::env::var("NB_VOICE_TTS_MODEL").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| DEFAULT_MLX_TTS_MODEL.to_string());

    if want_mlx && let Some(mlx_tts) = find_bin(MLX_TTS) {
        let out_prefix = tmp_dir.join("speech");
        let output = tokio::time::timeout(
            Duration::from_secs(45),
            Command::new(mlx_tts)
                .args(["--model", &tts_model, "--text", &clean_text, "--file_prefix", &out_prefix.display().to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .context("MLX TTS timed out")??;
        let wav = std::fs::read_dir(tmp_dir).ok().and_then(|mut it| {
            it.find_map(|e| {
                let p = e.ok()?.path();
                p.extension().and_then(|x| x.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("wav")).then_some(p)
            })
        });
        if output.status.success()
            && let Some(wav_path) = wav
            && let Ok(bytes) = std::fs::read(&wav_path)
        {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            return Ok(json!({
                "ok": true,
                "engine": "mlx-audio",
                "model": tts_model,
                "mime_type": "audio/wav",
                "audio_base64": b64,
                "latency_ms": started.elapsed().as_millis() as i64,
            }));
        }
    }

    // Ultra-fast zero-footprint macOS native speech synthesis fallback
    if let Some(say_bin) = say {
        let wav_path = tmp_dir.join("say.wav");
        let mut cmd = Command::new(say_bin);
        if let Some(ref v) = req.voice
            && !v.trim().is_empty()
        {
            cmd.args(["-v", v.trim()]);
        }
        cmd.args(["-o", &wav_path.display().to_string(), "--data-format=LEI16@22050", "--", &clean_text]);
        let output = tokio::time::timeout(
            Duration::from_secs(40),
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true).output(),
        )
        .await
        .context("macOS say timed out")??;
        if output.status.success() && wav_path.is_file() {
            let bytes = std::fs::read(&wav_path)?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            return Ok(json!({
                "ok": true,
                "engine": "macos-say",
                "model": req.voice.unwrap_or_else(|| "System Default".into()),
                "mime_type": "audio/wav",
                "audio_base64": b64,
                "latency_ms": started.elapsed().as_millis() as i64,
            }));
        }
        bail!("The Mac could not read this aloud: {}", String::from_utf8_lossy(&output.stderr).trim());
    }

    if let Some(espeak) = espeak {
        let output = tokio::time::timeout(
            Duration::from_secs(40),
            Command::new(espeak).args(["--stdout", "--", &clean_text]).stdin(Stdio::null()).kill_on_drop(true).output(),
        )
        .await
        .context("eSpeak timed out")??;
        if !output.status.success() || output.stdout.is_empty() {
            bail!("eSpeak could not read this aloud: {}", String::from_utf8_lossy(&output.stderr).trim());
        }
        return Ok(json!({
            "ok": true,
            "engine": "espeak",
            "model": "System Default",
            "mime_type": "audio/wav",
            "audio_base64": base64::engine::general_purpose::STANDARD.encode(&output.stdout),
            "latency_ms": started.elapsed().as_millis() as i64,
        }));
    }

    bail!(tts_missing())
}

/// The start of a long text, up to the end of a sentence, and a word that it goes on.
fn spoken_part(text: &str) -> String {
    let Some((limit, _)) = text.char_indices().nth(MAX_SPOKEN_CHARS) else {
        return text.to_string();
    };
    let start = &text[..limit];
    let end = start.rfind(['.', '!', '?', '\n']).map_or(limit, |at| at + 1);
    format!("{} The rest is in the message.", start[..end].trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_urls_decode() {
        assert_eq!(decode_audio_payload("data:audio/webm;base64,SGVsbG8=").unwrap(), b"Hello");
        assert!(decode_audio_payload("").is_err());
    }

    #[test]
    fn a_long_dictation_gets_the_time_it_needs() {
        assert_eq!(patience_for(0), Duration::from_secs(60));
        assert_eq!(patience_for(32_000 * 600), Duration::from_secs(660));
        assert_eq!(last_line(b"Traceback:\n  File x\nValueError: no audio\n\n"), "ValueError: no audio");
        assert_eq!(last_line(b""), "");
    }

    #[test]
    fn dictation_says_what_is_missing() {
        assert!(stt_missing(false, false, false, true).unwrap().contains("speech recognizer"));
        assert!(stt_missing(false, true, false, true).unwrap().contains("model"));
        assert!(stt_missing(false, true, true, false).unwrap().contains("ffmpeg"));
        assert!(stt_missing(true, false, false, false).unwrap().contains("ffmpeg"));
        assert_eq!(stt_missing(true, false, false, true), None);
        assert_eq!(stt_missing(false, true, true, true), None);
    }

    #[test]
    fn the_largest_real_whisper_model_is_used() {
        let folder = PrivateFolder::new().unwrap();
        for (name, size) in [("ggml-tiny.bin", 10), ("ggml-base.bin", 20), ("for-tests-ggml-large.bin", 90), ("ggml-silero-v5.bin", 80)] {
            std::fs::write(folder.0.join(name), vec![0; size]).unwrap();
        }
        assert_eq!(largest_model(&["/nowhere".into(), folder.0.clone()]), Some(folder.0.join("ggml-base.bin")));
    }

    #[test]
    fn long_texts_end_with_a_sentence() {
        assert_eq!(spoken_part("Short."), "Short.");
        let spoken = spoken_part(&"One é sentence. ".repeat(400));
        assert!(spoken.ends_with("sentence. The rest is in the message.") && spoken.chars().count() < MAX_SPOKEN_CHARS + 40);
    }

    #[test]
    fn riku_url_allows_only_loopback() {
        assert!(is_loopback_url("http://127.0.0.1:8765"));
        assert!(is_loopback_url("http://localhost:8765"));
        assert!(is_loopback_url("http://[::1]:8765"));
        assert!(!is_loopback_url("https://example.com"));
        assert!(!is_loopback_url("http://192.168.1.10:8765"));
    }

    #[tokio::test]
    async fn fake_server_on_8765_gets_no_request_without_env_var() {
        use axum::{Router, routing::any};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        assert!(riku_base_url().is_none(), "NB_RIKU_URL must not be set for this test");
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let app = Router::new().fallback(any(move || {
            let h = h.clone();
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({
                    "status": "ok",
                    "model": "fake-riku",
                    "capabilities": { "stt_fast": true, "tts": true }
                }))
            }
        }));
        // Whoever builds this may have a program of their own there, which then isn't ours to replace.
        let Ok(listener) = tokio::net::TcpListener::bind("127.0.0.1:8765").await else { return };
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let caps = voice_status_async().await;
        assert!(!caps.riku_ready);
        let _ = transcribe_audio(TranscribeReq {
            audio_base64: base64::engine::general_purpose::STANDARD.encode(b"RIFFfakewav"),
            mime_type: Some("audio/wav".into()),
            language: Some("en".into()),
            engine: None,
        })
        .await;
        let _ = speak_text(SpeakReq { text: "Hello.".into(), engine: None, voice: None, speed: None }).await;
        assert!(speak_text(SpeakReq { text: "Hello.".into(), engine: Some("riku".into()), voice: None, speed: None }).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0, "port 8765 must receive zero requests when NB_RIKU_URL is unset");

        server.abort();
    }

    #[tokio::test]
    async fn riku_http_end_to_end_and_negative_cases() {
        use axum::{
            Router,
            extract::Query,
            http::{HeaderMap, StatusCode},
            response::IntoResponse,
            routing::{get, post},
        };
        use std::collections::HashMap;

        let app = Router::new()
            .route(
                "/health",
                get(|| async {
                    axum::Json(json!({
                        "status": "ok",
                        "model": "Riku-Voice",
                        "stt_model": "riku-v4-nano-63mb",
                        "tts_model": "supertonic-int8",
                        "peak_rss_mb": 210.4,
                        "capabilities": { "stt_fast": true, "tts": true }
                    }))
                }),
            )
            .route(
                "/v1/audio/transcriptions",
                post(|Query(q): Query<HashMap<String, String>>, body: axum::body::Bytes| async move {
                    if body.is_empty() {
                        return (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "empty audio" }))).into_response();
                    }
                    let mode = q.get("mode").map(String::as_str).unwrap_or("fast");
                    axum::Json(json!({
                        "text": format!("hello from riku ({mode})"),
                        "engine": "riku-v4-nano-63mb",
                        "audio_s": 1.2,
                        "rtf": 0.08
                    }))
                    .into_response()
                }),
            )
            .route(
                "/v1/audio/speech",
                post(|axum::Json(req): axum::Json<Value>| async move {
                    let txt = req.get("input").and_then(Value::as_str).unwrap_or("");
                    if txt.is_empty() {
                        return (StatusCode::BAD_REQUEST, "empty input").into_response();
                    }
                    let mut headers = HeaderMap::new();
                    headers.insert(axum::http::header::CONTENT_TYPE, "audio/wav".parse().unwrap());
                    headers.insert("X-Riku-Model", "supertonic-int8".parse().unwrap());
                    headers.insert("X-Riku-Voice", "F1".parse().unwrap());
                    (StatusCode::OK, headers, b"RIFF....WAVEfake".to_vec()).into_response()
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let url = format!("http://{addr}");

        // 1. Live capability detection when URL is explicitly provided
        let caps = voice_status_with_riku_url(Some(&url)).await;
        assert!(caps.riku_ready && caps.stt_ready && caps.has_recognizer && caps.tts_ready);
        assert_eq!(caps.stt_engine, "Riku (on-device)");
        assert_eq!(caps.tts_engine, "Riku Talk (on-device)");

        // 2. STT round-trip + negative case (empty audio, non-loopback rejected)
        let stt = riku_transcribe_at(&url, b"RIFFfakewav".to_vec(), Instant::now()).await.unwrap();
        assert_eq!(stt["text"], "hello from riku (fast)");
        assert_eq!(stt["engine"], "riku");
        assert!(riku_transcribe_at(&url, Vec::new(), Instant::now()).await.is_err());
        assert!(riku_transcribe_at("https://remote.example", b"RIFF".to_vec(), Instant::now()).await.is_err());

        // 3. TTS round-trip + negative case (empty text, non-loopback rejected)
        let tts = riku_speak_at(&url, "Ship NorfBay Code with Riku.", Some("F1"), Some(1.0), Instant::now()).await.unwrap();
        assert_eq!(tts["engine"], "riku");
        assert_eq!(tts["model"], "supertonic-int8");
        assert_eq!(tts["voice"], "F1");
        assert!(!tts["audio_base64"].as_str().unwrap().is_empty());
        assert!(riku_speak_at(&url, "", None, None, Instant::now()).await.is_err());
        assert!(riku_speak_at("https://remote.example", "Hi", None, None, Instant::now()).await.is_err());

        server.abort();
    }
}

//! Riku, NorfBay's English speech model, run by NB Code itself. No recording leaves the computer.
//!
//! The model is the one the PrivateFlow apps use, from the same signed list, so a new
//! version reaches NB Code without a new release. The list has to be signed with the key
//! built in here and the archive has to match the list's checksum.
//!
//! The speech library is native code that may end the process it runs in, so it runs in a
//! short-lived copy of `nbd`. That also means an idle NB Code holds no model in memory.

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use futures::StreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use tokio::process::Command;

/// The argument that makes `nbd` load Riku, write down one recording and end.
pub(crate) const RUN: &str = "riku-run";

const CHANNEL: &str = "https://updates.norfbay.com/privateflow";
const KEY: &str = "BHmh6sUs+xRDaXuGHenkIRBnb/ZGQUKWJXryR9of3WroB645ihIdgXwylOgm+YQq0o1lDA9i986GnsDo8+6JF7Q=";
const FILES: [&str; 4] = ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"];
const NOTICE: &str = "NOTICE.txt";
const MAX_LIST: usize = 64 * 1024;
const MAX_DOWNLOAD: u64 = 500_000_000;
const DAY: Duration = Duration::from_secs(86_400);
const LIST: &str = "models.json";
const SIGNATURE: &str = "models.json.sig";

struct Model {
    version: u32,
    sha256: String,
    bytes: u64,
    directory: String,
    parts: Vec<String>,
}

pub(crate) struct Riku {
    /// Holds one folder per installed version, `v4`, `v5` and so on.
    root: PathBuf,
    channel: String,
    key: Vec<u8>,
}

/// A folder that is removed again, however the work in it ends.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn complete(folder: &Path) -> bool {
    FILES.iter().all(|file| folder.join(file).is_file())
}

/// A name that stays inside the folder or address it is joined to.
fn plain(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

impl Riku {
    pub(crate) fn new() -> Self {
        Self {
            root: nb_core::nb_home_dir().join("models").join("riku"),
            channel: CHANNEL.into(),
            key: base64::engine::general_purpose::STANDARD.decode(KEY).unwrap_or_default(),
        }
    }

    fn versions(&self) -> Vec<(u32, PathBuf)> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        entries.flatten().filter_map(|entry| Some((entry.file_name().to_str()?.strip_prefix('v')?.parse().ok()?, entry.path()))).collect()
    }

    /// The newest model that is complete on this computer.
    pub(crate) fn installed(&self) -> Option<(u32, PathBuf)> {
        self.versions().into_iter().filter(|(_, folder)| complete(folder)).max_by_key(|(version, _)| *version)
    }

    /// Reads the cached signed list on disk without touching the network.
    /// Returns `(Some((version, bytes)), is_fresh)` if a valid signed list is cached.
    pub(crate) fn cached_published(&self) -> (Option<(u32, u64)>, bool) {
        let (list, signature) = (self.root.join(LIST), self.root.join(SIGNATURE));
        let fresh = std::fs::metadata(&list)
            .and_then(|file| file.modified())
            .is_ok_and(|then| SystemTime::now().duration_since(then).is_ok_and(|age| age < DAY));
        let Ok(list) = std::fs::read(&list) else {
            return (None, false);
        };
        let Ok(signature) = std::fs::read(&signature) else {
            return (None, false);
        };
        match self.published(&list, &signature) {
            Ok(model) => (Some((model.version, model.bytes)), fresh),
            Err(_) => (None, false),
        }
    }

    /// Refreshes the signed list in the background so a newer version is ready for the next dictation.
    pub(crate) fn refresh_in_background(self) {
        static REFRESHING: AtomicBool = AtomicBool::new(false);
        if REFRESHING.swap(true, Ordering::AcqRel) {
            return;
        }
        tokio::spawn(async move {
            let _ = self.fetch_list_within(Duration::from_secs(10)).await;
            REFRESHING.store(false, Ordering::Release);
        });
    }

    /// The published Riku, with its version and download size. Uses a fresh signed cache if
    /// present, otherwise fetches the list within `limit` so dictation never stalls on the network.
    pub(crate) async fn published_now(&self, limit: Duration) -> Result<(u32, u64)> {
        if let (Some(cached), true) = self.cached_published() {
            return Ok(cached);
        }
        self.fetch_list_within(limit).await
    }

    async fn fetch_list_within(&self, limit: Duration) -> Result<(u32, u64)> {
        let client = reqwest::Client::builder().connect_timeout(limit).build()?;
        let model = match tokio::time::timeout(limit, self.read_list(&client)).await {
            Ok(Ok(model)) => model,
            Ok(Err(error)) if error.downcast_ref::<reqwest::Error>().is_some_and(reqwest::Error::is_timeout) => {
                bail!("Could not reach the update server in time.")
            }
            Ok(Err(error)) => return Err(error),
            Err(_) => bail!("Could not reach the update server in time."),
        };
        Ok((model.version, model.bytes))
    }

    fn client() -> Result<reqwest::Client> {
        Ok(reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).read_timeout(Duration::from_secs(30)).build()?)
    }

    async fn read_list(&self, client: &reqwest::Client) -> Result<Model> {
        let list = Self::fetch(client, &format!("{}/{LIST}", self.channel), MAX_LIST).await?;
        let signature = Self::fetch(client, &format!("{}/{SIGNATURE}", self.channel), 256).await?;
        let model = self.published(&list, &signature)?;
        std::fs::create_dir_all(&self.root)?;
        std::fs::write(self.root.join(LIST), &list)?;
        std::fs::write(self.root.join(SIGNATURE), &signature)?;
        Ok(model)
    }

    async fn fetch(client: &reqwest::Client, address: &str, limit: usize) -> Result<Vec<u8>> {
        let response = client.get(address).send().await?.error_for_status()?;
        let mut body = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = body.next().await {
            bytes.extend_from_slice(&chunk?);
            ensure!(bytes.len() <= limit, "The model list is too large.");
        }
        Ok(bytes)
    }

    fn published(&self, list: &[u8], signature: &[u8]) -> Result<Model> {
        let signature = base64::engine::general_purpose::STANDARD.decode(std::str::from_utf8(signature)?.trim())?;
        ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, &self.key)
            .verify(list, &signature)
            .map_err(|_| anyhow::anyhow!("The model list's signature is wrong."))?;
        let list: Value = serde_json::from_slice(list)?;
        ensure!(list["schema"].as_u64() == Some(1), "This model list needs a newer NB Code.");
        let model = list["models"]
            .as_array()
            .and_then(|models| models.iter().find(|model| model["id"] == "riku-en"))
            .context("The model list has no Riku.")?;
        ensure!(model["format"].as_u64() == Some(1), "The newest Riku needs a newer NB Code.");
        let text = |name: &str| model[name].as_str().map(str::to_string).with_context(|| format!("The model list lacks {name}."));
        let version = model["version"].as_u64().and_then(|v| u32::try_from(v).ok()).context("The model list lacks a version.")?;
        let bytes = model["download_bytes"].as_u64().filter(|b| *b > 0 && *b <= MAX_DOWNLOAD).context("The model's size is wrong.")?;
        let directory = text("directory")?;
        ensure!(plain(&directory), "The model's folder name is wrong.");
        let under = format!("{}/", self.channel);
        let parts = model["archive_parts"]
            .as_array()
            .map(|parts| {
                parts.iter().filter_map(|part| part.as_str().filter(|p| p.strip_prefix(&under).is_some_and(plain))).map(str::to_string)
            })
            .map(Iterator::collect::<Vec<_>>)
            .filter(|kept| !kept.is_empty() && Some(kept.len()) == model["archive_parts"].as_array().map(Vec::len))
            .context("The model's download addresses are wrong.")?;
        Ok(Model { version, sha256: text("archive_sha256")?, bytes, directory, parts })
    }

    /// Downloads the published model, which the person asked for, unless it or a newer one is here. `program` is
    /// the `nbd` that tries the new model before it replaces the old one.
    pub(crate) async fn install(&self, program: &Path) -> Result<(u32, PathBuf)> {
        static INSTALLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one_at_a_time = INSTALLING.lock().await;
        let client = Self::client()?;
        let model = self.read_list(&client).await?;
        if let Some(installed) = self.installed()
            && installed.0 >= model.version
        {
            return Ok(installed);
        }

        // A daemon that was ended in the middle of a download may have left one behind.
        for entry in std::fs::read_dir(&self.root)?.flatten() {
            if entry.file_name().to_string_lossy().starts_with(".staging-") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        let staging = Staging(self.root.join(format!(".staging-{}", std::process::id())));
        let unpacked = staging.0.join("model");
        std::fs::create_dir_all(&unpacked)?;
        let archive = staging.0.join("archive");
        let mut file = std::fs::File::create(&archive)?;
        let (mut hash, mut length) = (Sha256::new(), 0u64);
        for part in &model.parts {
            let mut body = client.get(part).send().await?.error_for_status()?.bytes_stream();
            while let Some(chunk) = body.next().await {
                let chunk = chunk?;
                length += chunk.len() as u64;
                ensure!(length <= model.bytes, "The model download is larger than the list says.");
                hash.update(&chunk);
                file.write_all(&chunk)?;
            }
        }
        ensure!(length == model.bytes && hex::encode(hash.finalize()) == model.sha256, "The model download is damaged. Try again.");
        drop(file);

        // The folder goes into the task, so a download that is given up while it unpacks is
        // still removed when unpacking ends.
        let (from, into, directory) = (archive, unpacked.clone(), model.directory.clone());
        let (staging, result) = tokio::task::spawn_blocking(move || {
            let result = unpack(&from, &into, &directory);
            (staging, result)
        })
        .await?;
        result?;
        run(program, &unpacked, None, Duration::from_secs(120)).await.context("The new speech model doesn't load.")?;

        let folder = self.root.join(format!("v{}", model.version));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::rename(&unpacked, &folder)?;
        drop(staging);
        for (version, old) in self.versions() {
            if version < model.version {
                let _ = std::fs::remove_dir_all(old);
            }
        }
        Ok((model.version, folder))
    }
}

/// Takes the model's own files out of the archive and nothing else.
fn unpack(archive: &Path, into: &Path, directory: &str) -> Result<()> {
    let mut archive = tar::Archive::new(bzip2::read::BzDecoder::new(std::fs::File::open(archive)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let Some(name) = FILES.iter().chain([&NOTICE]).find(|name| path == Path::new(directory).join(name)) else {
            continue;
        };
        let mut file = std::fs::File::create(into.join(name))?;
        std::io::copy(&mut entry, &mut file)?;
        file.sync_all()?;
    }
    ensure!(complete(into), "The model archive is incomplete.");
    Ok(())
}

/// Runs `program riku-run`, with a recording to write down or only to try the model.
pub(crate) async fn run(program: &Path, model: &Path, wav: Option<&Path>, patience: Duration) -> Result<String> {
    let mut command = Command::new(program);
    command.arg(RUN).arg(model).args(wav).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let output = tokio::time::timeout(patience, command.output()).await.context("Riku took too long.")??;
    let printed = String::from_utf8_lossy(&output.stdout);
    let text = printed.lines().last().and_then(|line| serde_json::from_str::<Value>(line).ok());
    match text.as_ref().and_then(|reply| reply["text"].as_str()) {
        Some(text) if output.status.success() => Ok(text.to_string()),
        _ => {
            let errors = String::from_utf8_lossy(&output.stderr);
            bail!("Riku stopped. {}", errors.lines().rfind(|line| !line.trim().is_empty()).unwrap_or_default())
        }
    }
}

/// The work of `nbd riku-run <model folder> [recording.wav]`. Returns the exit code.
pub(crate) fn run_child(arguments: &[String]) -> i32 {
    match write_down(arguments) {
        Ok(text) => {
            println!("{}", json!({ "text": text }));
            0
        }
        Err(error) => {
            eprintln!("{error:#}");
            1
        }
    }
}

const RATE: usize = 16_000;
const FRAME: usize = 480;

/// Whether the recording contains real speech rather than silence or flat steady noise.
/// Accepts either a clear dynamic rise (>= 8 dB between peak and quiet frames) or continuous
/// speech with real syllable modulation (>= 2.5 dB spread above -34 dB) when the speaker starts
/// and stops talking with no silent padding. Too short to tell counts as speech.
fn has_speech(samples: &[f32]) -> bool {
    let peak = samples.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
    if peak < 0.001 {
        return false;
    }
    let mut levels: Vec<f64> = samples
        .as_chunks::<FRAME>()
        .0
        .iter()
        .map(|frame| {
            let mean = frame.iter().map(|s| f64::from(*s)).sum::<f64>() / FRAME as f64;
            let variance = frame.iter().map(|s| (f64::from(*s) - mean).powi(2)).sum::<f64>() / FRAME as f64;
            10.0 * (variance + 1e-10).log10()
        })
        .collect();
    let count = levels.len();
    if count < 7 {
        return true;
    }
    levels.sort_by(f64::total_cmp);
    let high = levels[count - 6];
    let low = levels[count / 10];
    if high - low >= 8.0 {
        return true;
    }
    high >= -34.0 && (high - low) >= 2.5
}

/// Splits long audio at its quietest 30 ms in the last five seconds of each 25.
fn pieces(samples: &[f32]) -> Vec<&[f32]> {
    let (limit, search) = (RATE * 25, RATE * 5);
    let mut pieces = Vec::new();
    let mut rest = samples;
    while rest.len() > limit {
        let cut = (limit - search..=limit - FRAME)
            .step_by(FRAME)
            .min_by(|a, b| {
                let energy = |at: usize| rest[at..at + FRAME].iter().map(|s| s * s).sum::<f32>();
                energy(*a).total_cmp(&energy(*b))
            })
            .map_or(limit, |at| at + FRAME / 2);
        let (piece, after) = rest.split_at(cut);
        pieces.push(piece);
        rest = after;
    }
    pieces.push(rest);
    pieces
}

fn write_down(arguments: &[String]) -> Result<String> {
    let folder = Path::new(arguments.first().context("No model folder was given.")?);
    ensure!(complete(folder), "The speech model is incomplete.");
    let wave = match arguments.get(1) {
        Some(path) => {
            let wave = sherpa_onnx::Wave::read(path).context("The recording can't be read.")?;
            ensure!(wave.sample_rate() == RATE as i32, "The recording has to be 16 kHz.");
            if !has_speech(wave.samples()) {
                return Ok(String::new());
            }
            Some(wave)
        }
        None => None,
    };

    let file = |name: &str| Some(folder.join(name).to_string_lossy().into_owned());
    let mut config = sherpa_onnx::OfflineRecognizerConfig::default();
    config.model_config.transducer.encoder = file(FILES[0]);
    config.model_config.transducer.decoder = file(FILES[1]);
    config.model_config.transducer.joiner = file(FILES[2]);
    config.model_config.tokens = file(FILES[3]);
    config.model_config.model_type = Some("nemo_transducer".into());
    config.model_config.num_threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(4)) as i32;
    config.decoding_method = Some("modified_beam_search".into());
    config.max_active_paths = 4;
    let recognizer = sherpa_onnx::OfflineRecognizer::create(&config).context("The speech model doesn't load.")?;

    let silence = vec![0.0; RATE];
    let samples = wave.as_ref().map_or(&silence[..], sherpa_onnx::Wave::samples);
    let mut texts = Vec::new();
    for piece in pieces(samples) {
        let stream = recognizer.create_stream();
        stream.accept_waveform(RATE as i32, piece);
        recognizer.decode(&stream);
        let text = stream.get_result().context("The speech model gave no answer.")?.text;
        if !text.trim().is_empty() {
            texts.push(text.trim().to_string());
        }
    }
    if wave.is_none() {
        return Ok(String::new());
    }
    Ok(crate::riku_itn::normalize_text(&texts.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};

    fn signer() -> EcdsaKeyPair {
        let random = ring::rand::SystemRandom::new();
        let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random).expect("key");
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, document.as_ref(), &random).expect("key pair")
    }

    fn signed(key: &EcdsaKeyPair, list: &str) -> Vec<u8> {
        let signature = key.sign(&ring::rand::SystemRandom::new(), list.as_bytes()).expect("signature");
        base64::engine::general_purpose::STANDARD.encode(signature.as_ref()).into_bytes()
    }

    fn list(part: &str, directory: &str, format: u32) -> String {
        format!(
            r#"{{"schema":1,"models":[{{"id":"riku-en","version":4,"format":{format},"archive_sha256":"ab",
            "download_bytes":10,"directory":"{directory}","archive_parts":["{part}"]}}]}}"#
        )
    }

    #[test]
    fn only_a_list_signed_with_the_key_is_used() {
        let key = signer();
        let riku = Riku { root: PathBuf::new(), channel: CHANNEL.into(), key: key.public_key().as_ref().to_vec() };
        let good = format!("{CHANNEL}/riku.part0");
        let text = list(&good, "riku-4", 1);
        let model = riku.published(text.as_bytes(), &signed(&key, &text)).expect("accepted");
        assert_eq!((model.version, model.parts), (4, vec![good.clone()]));
        assert!(riku.published(text.as_bytes(), &signed(&signer(), &text)).is_err(), "another key");
        assert!(riku.published(list(&good, "riku-5", 1).as_bytes(), &signed(&key, &text)).is_err(), "a changed list");
        for unsafe_list in [
            list("https://elsewhere.example/riku.part0", "riku-4", 1),
            list(&format!("{CHANNEL}/../riku.part0"), "riku-4", 1),
            list(&good, "../riku", 1),
            list(&good, "riku-4", 2),
        ] {
            assert!(riku.published(unsafe_list.as_bytes(), &signed(&key, &unsafe_list)).is_err(), "{unsafe_list}");
        }
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(KEY).expect("the built-in key").len(), 65);
    }

    #[test]
    fn silence_and_steady_noise_are_not_speech() {
        let noise: Vec<f32> = (0..RATE * 3).map(|i| if i % 2 == 0 { 0.01 } else { -0.01 }).collect();
        let loud_hum: Vec<f32> = (0..RATE * 3).map(|i| if i % 2 == 0 { 0.2 } else { -0.2 }).collect();
        assert!(!has_speech(&vec![0.0; RATE]));
        assert!(!has_speech(&noise));
        assert!(!has_speech(&loud_hum));
        let mut speech = noise.clone();
        speech[RATE..RATE + FRAME * 10].iter_mut().for_each(|s| *s *= 20.0);
        assert!(has_speech(&speech));
        // Continuous speech filling the whole clip (no silent lead-in/out) still modulates across syllables.
        let continuous: Vec<f32> = (0..RATE * 2)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let envelope = 0.06 + 0.07 * (t * 8.0 * std::f32::consts::TAU).sin().abs();
                envelope * (t * 240.0 * std::f32::consts::TAU).sin()
            })
            .collect();
        assert!(has_speech(&continuous));
    }

    #[test]
    fn long_recordings_are_cut_where_it_is_quiet() {
        let mut long = vec![0.5f32; RATE * 40];
        long[RATE * 22..RATE * 22 + FRAME * 2].fill(0.0);
        let cut = pieces(&long);
        assert_eq!(cut.iter().map(|piece| piece.len()).sum::<usize>(), long.len());
        assert_eq!(cut.len(), 2);
        assert!((RATE * 22..RATE * 22 + FRAME * 2).contains(&cut[0].len()));
    }

    #[tokio::test]
    async fn slow_update_server_times_out_promptly() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            if let Ok((_socket, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
        let dir = std::env::temp_dir().join(nb_core::new_id("nb-riku-timeout"));
        let riku = Riku { root: dir.clone(), channel: format!("http://{addr}"), key: Vec::new() };
        let started = std::time::Instant::now();
        let err = riku.published_now(Duration::from_millis(250)).await.unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2), "took too long: {:?}", started.elapsed());
        assert!(err.to_string().contains("in time"), "unexpected error: {err}");
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

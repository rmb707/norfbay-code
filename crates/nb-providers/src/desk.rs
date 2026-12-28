//! Sees and controls Windows PCs over SSH, through NB Code Screen for Windows.
//!
//! An SSH session on Windows lives in session 0: it can neither see nor touch the signed-in user's
//! desktop, yet screen capture and input calls made there still "succeed" (a black frame, a click
//! nobody receives). So a worker runs inside the signed-in session. It reports whether the PC is
//! locked, and refuses input while a person is using it. NB Code brings it along in
//! `native/windows-screen` and puts it on a PC when its owner asks for that.

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const INSTALLER: &str = include_str!("../native/windows-screen/install.ps1");
/// What the installer puts on the PC. It downloads Python there itself.
const FILES: [(&str, &str); 4] = [
    ("nb_screen.py", include_str!("../native/windows-screen/nb_screen.py")),
    ("uia.ps1", include_str!("../native/windows-screen/uia.ps1")),
    ("check_install.py", include_str!("../native/windows-screen/check_install.py")),
    ("runtime-manifest.json", include_str!("../native/windows-screen/runtime-manifest.json")),
];
const NOT_INSTALLED: &str = "NB Code Screen isn't on this PC yet";
/// Starts every script. PowerShell itself reads what is sent to it, so anything else that reads it too may get nothing and
/// wait forever: the request comes from `$input`. What stands before the `{` is a mark some settings add.
const TAKE_REQUEST: &str = r#"$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$request = "$($input | Select-Object -First 1)" -replace '^[^{]+'
"#;
const CALL_WORKER: &str = r#"$screen = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'NB Code Screen'
if (-not (Test-Path -LiteralPath "$screen\nb_screen.py")) { '{"ok":false,"error":"NB Code Screen isn''t on this PC yet"}'; exit 2 }
$request | & "$screen\python\python.exe" -I "$screen\nb_screen.py" call"#;
/// Runs the installer from memory: a copy on the disk could be changed before it starts with administrator rights.
const RUN_INSTALLER: &str = r#"try {
    $sent = $request | ConvertFrom-Json
    & ([scriptblock]::Create($sent.script)) $sent.files $sent.remove | Out-Null
    '{"ok":true}'
} catch { @{ ok = $false; error = "$_" } | ConvertTo-Json -Compress }"#;

pub const SHOT_WIDTH: u32 = 1600;
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// How much longer to wait than the worker may act: for the connection, and so that input can't land
/// after it was reported as timed out.
const REPLY_GRACE: Duration = Duration::from_secs(8);
/// The worker pauses 30 ms after each character it types.
const TYPING_TIME: Duration = Duration::from_millis(40);
/// Keeps one action within the 60 seconds an agent's tool call waits.
const MAX_TYPED_CHARS: usize = 700;
/// UI Automation can take minutes on a busy PC. Pictures must not wait for it.
const UIA_TIMEOUT: Duration = Duration::from_secs(9);
/// It downloads about 20 MB on the PC, then waits for the worker to start.
const SETUP_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq)]
pub struct DeskWindow {
    pub hwnd: i64,
    pub pid: Option<u64>,
    pub title: String,
    pub exe: String,
    pub rect: [i64; 4],
    pub minimized: bool,
    pub foreground: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeskShot {
    pub jpeg: Vec<u8>,
    pub view_id: String,
    pub width: u32,
    pub height: u32,
    /// Physical pixels per image pixel.
    pub scale: f64,
    pub origin: (f64, f64),
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeskElement {
    pub role: String,
    pub label: String,
    /// Centre in physical screen pixels.
    pub center: (f64, f64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeskStatus {
    pub locked: bool,
    pub screen: (i64, i64),
    /// Whether the PC runs the NB Code Screen of this version of NB Code.
    pub up_to_date: bool,
}

pub struct DeskClient {
    ssh: PathBuf,
}

impl Default for DeskClient {
    fn default() -> Self {
        Self { ssh: "ssh".into() }
    }
}

impl DeskClient {
    async fn run(&self, host: &str, script: &str, request: &Value, limit: Duration) -> Result<Value> {
        /// Whether the SSH server of a PC starts PowerShell. Windows itself sets it up to start `cmd`.
        static POWERSHELL: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(Mutex::default);
        let known = || POWERSHELL.lock().unwrap_or_else(PoisonError::into_inner);
        let remembered = known().get(host).copied();
        let powershell = match remembered {
            Some(powershell) => powershell,
            None => {
                let (stdout, stderr) = self.exchange(host, "echo %OS%", "", CALL_TIMEOUT).await?;
                match last_line(&stdout).as_deref() {
                    Some("Windows_NT") => false,
                    Some("%OS%") => true,
                    _ => bail!(no_answer(host, &stderr)),
                }
            }
        };
        // PowerShell reads a script in this form only as UTF-16. It needs no quoting in any shell.
        let script = BASE64.encode(format!("{TAKE_REQUEST}{script}").encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        // A PowerShell in between takes the request itself, so it has to pass it on. `cmd` looks for programs in the folder it is
        // in before anywhere else, and other programs can write to that one.
        let start = if powershell { "$input | powershell.exe" } else { r"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" };
        let command = format!("{start} -NoProfile -NonInteractive -EncodedCommand {script}");
        let answer = self.exchange(host, &command, &one_ascii_line(request), limit).await;
        let reply = answer.and_then(|(stdout, stderr)| parse_answer(host, &stdout, &stderr));
        // Without an answer, it may be another shell by now.
        match &reply {
            Ok(_) => known().insert(host.into(), powershell),
            Err(_) => known().remove(host),
        };
        parse_reply(host, reply?)
    }

    /// Runs a command on the PC and returns what it printed as output and as errors.
    async fn exchange(&self, host: &str, command: &str, request: &str, limit: Duration) -> Result<(Vec<u8>, Vec<u8>)> {
        let mut ssh = Command::new(&self.ssh)
            .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-o", "ServerAliveInterval=5", "--", host, command])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("could not start ssh")?;
        let mut stdin = ssh.stdin.take().context("ssh has no input")?;
        let exchange = async {
            // When the connection fails, ssh is gone before it read this. Its own message says why.
            let _ = stdin.write_all(request.as_bytes()).await;
            drop(stdin);
            ssh.wait_with_output().await
        };
        let output = tokio::time::timeout(limit, exchange)
            .await
            .with_context(|| format!("{host}: NB Code Screen did not answer within {}s", limit.as_secs()))??;
        Ok((output.stdout, output.stderr))
    }

    async fn call(&self, host: &str, op: &str, args: Value, timeout: Duration) -> Result<Value> {
        let request = json!({ "op": op, "args": args, "timeout": timeout.as_secs() });
        self.run(host, CALL_WORKER, &request, timeout + REPLY_GRACE).await
    }

    /// Puts NB Code Screen on the PC, updates it, or takes it off again. Only its owner may ask for that.
    pub async fn set_up(&self, host: &str, remove: bool) -> Result<()> {
        let files: serde_json::Map<String, Value> =
            FILES.iter().map(|(name, content)| (name.to_string(), BASE64.encode(content).into())).collect();
        let request = json!({ "script": INSTALLER, "files": files, "remove": remove });
        self.run(host, RUN_INSTALLER, &request, SETUP_TIMEOUT).await.map(drop)
    }

    pub async fn status(&self, host: &str) -> Result<DeskStatus> {
        static CURRENT: LazyLock<String> = LazyLock::new(|| {
            let whole = FILES.iter().fold(Sha256::new(), |whole, (_, content)| whole.chain_update(content));
            hex::encode(whole.finalize())
        });
        let reply = self.call(host, "ping", json!({}), Duration::from_secs(6)).await?;
        Ok(DeskStatus {
            locked: reply["locked"].as_bool().unwrap_or(true),
            screen: (reply["screen"][2].as_i64().unwrap_or(0), reply["screen"][3].as_i64().unwrap_or(0)),
            up_to_date: reply["version"].as_str() == Some(CURRENT.as_str()),
        })
    }

    pub async fn windows(&self, host: &str) -> Result<Vec<DeskWindow>> {
        Ok(parse_windows(&self.call(host, "windows", json!({}), CALL_TIMEOUT).await?))
    }

    /// Captures the whole desktop, or the part of it where one window is.
    pub async fn shot(&self, host: &str, hwnd: Option<i64>) -> Result<DeskShot> {
        parse_shot(&self.call(host, "shot", json!({ "width": SHOT_WIDTH, "hwnd": hwnd }), CALL_TIMEOUT).await?)
    }

    pub async fn elements(&self, host: &str, hwnd: Option<i64>, max: usize) -> Result<Vec<DeskElement>> {
        let args = json!({ "hwnd": hwnd, "max": max, "timeout": UIA_TIMEOUT.as_secs() });
        Ok(parse_elements(&self.call(host, "uia", args, UIA_TIMEOUT).await?))
    }

    /// Sends one input action and returns what the worker reports it did.
    pub async fn act(&self, host: &str, op: &str, args: Value) -> Result<Value> {
        let typed = args["text"].as_str().map_or(0, |text| text.chars().count());
        if typed > MAX_TYPED_CHARS {
            bail!("{typed} characters is too much to type at once. Send at most {MAX_TYPED_CHARS} per action.");
        }
        self.call(host, op, args, CALL_TIMEOUT + TYPING_TIME * typed as u32).await
    }
}

/// PowerShell passes other letters on as question marks.
fn one_ascii_line(request: &Value) -> String {
    let mut line = String::new();
    for letter in request.to_string().chars() {
        if letter.is_ascii() {
            line.push(letter);
        } else {
            line.extend(letter.encode_utf16(&mut [0; 2]).iter().map(|unit| format!("\\u{unit:04x}")));
        }
    }
    line + "\n"
}

/// Whether a call failed only because the PC has no NB Code Screen.
pub fn is_missing(error: &anyhow::Error) -> bool {
    error.to_string().ends_with(NOT_INSTALLED)
}

fn last_line(printed: &[u8]) -> Option<String> {
    String::from_utf8_lossy(printed).lines().rev().map(str::trim).find(|line| !line.is_empty()).map(str::to_string)
}

fn no_answer(host: &str, stderr: &[u8]) -> String {
    let detail = last_line(stderr).unwrap_or_else(|| "no output".into());
    format!("{host}: no answer from NB Code Screen ({detail})")
}

fn parse_answer(host: &str, stdout: &[u8], stderr: &[u8]) -> Result<Value> {
    last_line(stdout).and_then(|line| serde_json::from_str(&line).ok()).with_context(|| no_answer(host, stderr))
}

fn parse_reply(host: &str, reply: Value) -> Result<Value> {
    if reply["ok"].as_bool() != Some(true) {
        bail!("{host}: {}", reply["error"].as_str().unwrap_or("unknown error").trim());
    }
    Ok(reply["result"].clone())
}

fn parse_windows(reply: &Value) -> Vec<DeskWindow> {
    reply
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let rect = w["rect"].as_array()?;
            let at = |i: usize| rect.get(i).and_then(Value::as_i64).unwrap_or(0);
            Some(DeskWindow {
                hwnd: w["hwnd"].as_i64()?,
                pid: w["pid"].as_u64(),
                title: w["title"].as_str().unwrap_or("").to_string(),
                exe: w["exe"].as_str().unwrap_or("").to_string(),
                rect: [at(0), at(1), at(2), at(3)],
                minimized: w["minimized"].as_bool().unwrap_or(false),
                foreground: w["foreground"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

fn parse_shot(reply: &Value) -> Result<DeskShot> {
    let number = |v: &Value| v.as_f64().filter(|n| n.is_finite());
    Ok(DeskShot {
        jpeg: BASE64.decode(reply["jpeg"].as_str().context("no picture came back")?)?,
        view_id: reply["view_id"].as_str().context("picture has no view_id")?.to_string(),
        width: reply["width"].as_u64().context("picture has no width")? as u32,
        height: reply["height"].as_u64().context("picture has no height")? as u32,
        scale: number(&reply["scale"]).filter(|s| *s > 0.0).context("picture has no scale")?,
        origin: (number(&reply["physical"][0]).unwrap_or(0.0), number(&reply["physical"][1]).unwrap_or(0.0)),
        locked: reply["locked"].as_bool().unwrap_or(true),
    })
}

fn parse_elements(reply: &Value) -> Vec<DeskElement> {
    reply
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let label = ["name", "value", "text", "id"].iter().find_map(|k| e[*k].as_str().map(str::trim).filter(|s| !s.is_empty()))?;
            let rect = e["rect"].as_array()?;
            let at = |i: usize| rect.get(i).and_then(Value::as_f64);
            let (x, y, w, h) = (at(0)?, at(1)?, at(2)?, at(3)?);
            (w > 1.0 && h > 1.0).then(|| DeskElement {
                role: e["type"].as_str().unwrap_or("Control").to_string(),
                label: label.chars().take(120).collect(),
                center: (x + w / 2.0, y + h / 2.0),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::stand_in::stand_in;
    use serde_json::json;

    #[cfg(unix)]
    const REPEAT: &str = r#"printf '{"ok": true, "result": %s}' "$(cat)""#;
    #[cfg(unix)]
    const WITH_POWERSHELL: &str = r#"if [ "${@: -1}" = "echo %OS%" ]; then echo %OS%; exit; fi; "#;

    #[test]
    fn failures_are_errors_not_empty_successes() {
        let reply = |host: &str, stdout: &[u8], stderr: &[u8]| parse_reply(host, parse_answer(host, stdout, stderr)?);
        let missing = format!("{{\"ok\": false, \"error\": \"{NOT_INSTALLED}\"}}");
        let err = reply("studio-pc", missing.as_bytes(), b"").unwrap_err();
        assert!(is_missing(&err), "{err}");

        let busy = br#"{"ok": false, "error": "input refused: someone used this PC in the last 20 seconds"}"#;
        let err = reply("studio-pc", busy, b"").unwrap_err();
        assert!(err.to_string().contains("someone used this PC") && !is_missing(&err), "{err}");

        let err = reply("studio-pc", b"", b"Traceback\nOSError: gone\n").unwrap_err().to_string();
        assert!(err.contains("OSError: gone"), "{err}");
    }

    #[test]
    fn a_pc_without_it_says_so_in_the_words_that_are_recognised() {
        assert!(CALL_WORKER.contains(&NOT_INSTALLED.replace('\'', "''")));
    }

    #[test]
    fn the_worker_keeps_its_promises() {
        let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/native/windows-screen/test_nb_screen.py");
        let python = if cfg!(windows) { "python" } else { "python3" };
        let run = match std::process::Command::new(python).args(["-B", tests]).output() {
            Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::NotFound => {
                return eprintln!("skipped: this computer has no Python");
            }
            run => run.unwrap(),
        };
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    }

    #[test]
    fn what_is_sent_to_a_pc_survives_every_code_page_and_command_line() {
        assert!(INSTALLER.is_ascii() && FILES.iter().all(|(_, content)| content.is_ascii()));
        // `cmd`, the usual shell of an SSH server on Windows, takes 8191 characters.
        for script in [CALL_WORKER, RUN_INSTALLER] {
            assert!((TAKE_REQUEST.len() + script.len()) * 8 / 3 < 7000);
        }
        let typed = json!({ "text": "Grüße 🙂\n" });
        let line = one_ascii_line(&typed);
        assert!(line.is_ascii() && line.lines().count() == 1);
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), typed);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_worker_gets_a_time_limit_with_every_action() {
        let desk = desk_that_repeats_the_request();
        let sent = async |op: &str, args: Value| desk.act("studio-pc", op, args).await;
        let click = sent("click", json!({ "x": 1, "y": 2 })).await.unwrap();
        assert_eq!(click, json!({ "op": "click", "args": { "x": 1, "y": 2 }, "timeout": 20 }));
        assert_eq!(sent("type", json!({ "text": "ä".repeat(500) })).await.unwrap()["timeout"], 40);
        assert!(sent("type", json!({ "text": "x".repeat(MAX_TYPED_CHARS + 1) })).await.is_err());
        std::fs::remove_file(&desk.ssh).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn setting_up_sends_everything_the_installer_needs() {
        let desk = desk_that_repeats_the_request();
        let request = json!({ "script": INSTALLER, "files": {}, "remove": true });
        let sent = desk.run("studio-pc", RUN_INSTALLER, &request, CALL_TIMEOUT).await.unwrap();
        assert_eq!(sent, request);
        desk.set_up("studio-pc", false).await.unwrap();
        for (name, _) in FILES {
            assert!(INSTALLER.contains(name), "{name} is sent but not used");
        }
        std::fs::remove_file(&desk.ssh).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_request_reaches_the_script_behind_both_shells() {
        const WITH_CMD: &str = r"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe";
        let folder = std::env::temp_dir().join(nb_core::new_id("ssh"));
        std::fs::create_dir(&folder).unwrap();
        let play = |shell: &str, answer: &str| {
            let script = format!(
                "printf '%s\\n' \"${{@: -1}}\" >> '{}/asked'\ncase \"${{@: -1}}\" in\n'echo %OS%') echo '{shell}' ;;\n*) {answer} ;;\nesac\n",
                folder.display()
            );
            DeskClient { ssh: stand_in(&folder.join("ssh"), &script) }
        };
        let asked = || {
            let asked = std::fs::read_to_string(folder.join("asked")).unwrap();
            std::fs::remove_file(folder.join("asked")).unwrap();
            asked.lines().map(|line| line.split(" -").next().unwrap().to_string()).collect::<Vec<_>>()
        };
        let focus = async |desk: &DeskClient, host: &str| desk.act(host, "focus", json!({ "hwnd": 5 })).await;
        for (host, shell, start) in [("with-cmd", "Windows_NT", WITH_CMD), ("with-powershell", "%OS%", "$input | powershell.exe")] {
            let desk = play(shell, REPEAT);
            assert_eq!(focus(&desk, host).await.unwrap()["args"]["hwnd"], 5);
            focus(&desk, host).await.unwrap();
            assert_eq!(asked(), ["echo %OS%", start, start], "the PC is asked only once which shell it starts");
        }
        // The PC may have done it already, so it isn't sent again. The next action asks for the shell again.
        let silent = play("Windows_NT", "true");
        assert!(focus(&silent, "with-cmd").await.is_err());
        assert_eq!(asked(), [WITH_CMD]);
        assert!(focus(&silent, "with-cmd").await.is_err());
        assert_eq!(asked(), ["echo %OS%", WITH_CMD]);
        // Not a Windows PC: nothing is sent to it.
        assert!(focus(&play("", REPEAT), "something-else").await.is_err());
        assert_eq!(asked(), ["echo %OS%"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Instead of `ssh`: answers with the request it was given.
    #[cfg(unix)]
    fn desk_that_repeats_the_request() -> DeskClient {
        let ssh = stand_in(&std::env::temp_dir().join(nb_core::new_id("ssh")), &format!("{WITH_POWERSHELL}{REPEAT}"));
        DeskClient { ssh }
    }

    #[test]
    fn shot_keeps_the_view_binding_and_scale() {
        let reply = json!({
            "view_id": "v1", "width": 1600, "height": 900, "scale": 2.4,
            "physical": [0, 0, 3840, 2160], "locked": true, "jpeg": "/9j/"
        });
        let shot = parse_shot(&reply).unwrap();
        assert_eq!((shot.width, shot.height, shot.scale, shot.jpeg), (1600, 900, 2.4, vec![0xff, 0xd8, 0xff]));
        assert!(shot.locked);
        assert!(parse_shot(&json!({ "view_id": "v1", "width": 1, "height": 1, "scale": 0, "jpeg": "" })).is_err());
    }

    #[test]
    fn elements_without_a_name_or_size_are_dropped() {
        let reply = json!([
            { "name": "", "id": "", "type": "Pane", "rect": [0, 0, 10, 10] },
            { "name": "Close Tab", "type": "Button", "rect": [774, 475, 48, 36] },
            { "name": "Hidden", "type": "Button", "rect": [0, 0, 0, 0] }
        ]);
        assert_eq!(parse_elements(&reply), vec![DeskElement { role: "Button".into(), label: "Close Tab".into(), center: (798.0, 493.0) }]);
    }
}

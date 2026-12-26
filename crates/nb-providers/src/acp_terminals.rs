//! Commands an agent asks NB Code to run for it, each in a terminal of its own.
//!
//! They belong to the turn: when it ends, however it ends, they are stopped with everything they started.

use crate::ToolContext;
use crate::cli_process::ProcessTree;
use anyhow::{Context, Result, bail};
use nb_core::inside::real;
use serde_json::{Value, json};
use std::collections::HashMap;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::watch;

const KEPT_OUTPUT: usize = 1024 * 1024;
const MAX_OPEN: usize = 32;

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    limit: usize,
    truncated: bool,
}

struct Terminal {
    /// Gone once the command was killed, or has ended with everything it started.
    tree: Arc<Mutex<Option<ProcessTree>>>,
    output: Arc<Mutex<Output>>,
    exit: watch::Receiver<Option<Value>>,
}

pub(crate) struct Terminals {
    open: HashMap<String, Terminal>,
    /// What closed ones had printed, because the step that ran them still shows it.
    closed: HashMap<String, String>,
    started: usize,
    /// Whose sandbox its commands run in.
    ctx: Option<ToolContext>,
}

/// The command as the user would type it, with the variables it sets.
pub(crate) fn command_line(params: &Value) -> String {
    let env = variables(params).into_iter().map(|(name, value)| format!("{name}={}", quoted(&value)));
    let args = strings(&params["args"]);
    let command = params["command"].as_str().unwrap_or("");
    // Without arguments it can be a whole line for a shell.
    let command = if args.is_empty() { command.to_string() } else { quoted(command) };
    env.chain([command]).chain(args.iter().map(|arg| quoted(arg))).collect::<Vec<_>>().join(" ")
}

pub(crate) fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c);
    if !word.is_empty() && word.chars().all(plain) { word.into() } else { format!("'{}'", word.replace('\'', r"'\''")) }
}

fn strings(list: &Value) -> Vec<String> {
    list.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

pub(crate) fn variables(params: &Value) -> Vec<(String, String)> {
    let pair = |entry: &Value| Some((entry["name"].as_str()?.to_string(), entry["value"].as_str()?.to_string()));
    params["env"].as_array().into_iter().flatten().filter_map(pair).collect()
}

impl Terminals {
    pub(crate) fn held_to(ctx: Option<ToolContext>) -> Self {
        Self { open: HashMap::new(), closed: HashMap::new(), started: 0, ctx }
    }

    /// `ctx` says whether Git may start what the project's own settings name.
    pub(crate) async fn create(&mut self, params: &Value, folder: &Path, ctx: Option<&crate::ToolContext>) -> Result<Value> {
        if self.open.len() >= MAX_OPEN {
            bail!("{MAX_OPEN} terminals are open already. Release one first.");
        }
        let command = params["command"].as_str().filter(|command| !command.trim().is_empty()).context("there is no command")?;
        let args = strings(&params["args"]);
        #[cfg(unix)]
        let shell = "/bin/sh";
        #[cfg(windows)]
        let shell = nb_core::git_bash();
        let mut cmd = if args.is_empty() { Command::new(shell) } else { Command::new(command) };
        if args.is_empty() {
            cmd.args(["-c", command]);
        }
        let cwd = inside(params["cwd"].as_str(), folder)?;
        cmd.args(args).envs(variables(params)).current_dir(&cwd);
        crate::cli_process::guard_git(ctx, &mut cmd, &cwd.to_string_lossy()).await?;
        // It has to know every variable.
        if let Some(held) = &self.ctx {
            held.sandbox_in(folder.into()).apply(&mut cmd)?;
        }
        let coming = crate::permission::heed_command(ctx, &command_line(params), folder);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let (mut child, tree) = ProcessTree::spawn(&mut cmd).with_context(|| format!("could not start {command}"))?;

        let limit = params["outputByteLimit"].as_u64().map_or(KEPT_OUTPUT, |limit| (limit as usize).min(KEPT_OUTPUT));
        let output = Arc::new(Mutex::new(Output { limit, ..Default::default() }));
        let readers = [
            child.stdout.take().map(|pipe| tokio::spawn(keep(pipe, output.clone()))),
            child.stderr.take().map(|pipe| tokio::spawn(keep(pipe, output.clone()))),
        ];
        let (ended, exit) = watch::channel(None);
        let tree = Arc::new(Mutex::new(Some(tree)));
        // Not a share of it: the command has to end when the terminal goes.
        let left = Arc::downgrade(&tree);
        tokio::spawn(async move {
            let status = child.wait().await;
            drop(coming);
            if let Some(left) = left.upgrade()
                && let Some(tree) = left.lock().expect("terminal lock").take_if(|tree| tree.is_over())
            {
                tree.release();
            }
            // Something it left running can hold the output open for as long as it likes.
            for reader in readers.into_iter().flatten() {
                let _ = tokio::time::timeout(Duration::from_millis(500), reader).await;
            }
            let (code, signal) = status.map_or((None, None), |status| (status.code(), exit_signal(&status)));
            let _ = ended.send(Some(json!({ "exitCode": code, "signal": signal.map(|signal| signal.to_string()) })));
        });

        self.started += 1;
        let id = format!("terminal-{}", self.started);
        self.open.insert(id.clone(), Terminal { tree, output, exit });
        Ok(json!({ "terminalId": id }))
    }

    fn get(&mut self, params: &Value) -> Result<&mut Terminal> {
        let id = params["terminalId"].as_str().unwrap_or("");
        self.open.get_mut(id).with_context(|| format!("there is no terminal {id}"))
    }

    pub(crate) fn output(&mut self, params: &Value) -> Result<Value> {
        let terminal = self.get(params)?;
        let (text, truncated) = terminal.output.lock().expect("terminal output lock").text();
        let mut answer = json!({ "output": text, "truncated": truncated });
        if let Some(exit) = terminal.exit.borrow().clone() {
            answer["exitStatus"] = exit;
        }
        Ok(answer)
    }

    /// Waits for the command to end, without keeping the other terminals from being used.
    pub(crate) fn exit(&mut self, params: &Value) -> Result<impl Future<Output = Value> + use<>> {
        let mut exit = self.get(params)?.exit.clone();
        Ok(async move {
            let ended = exit.wait_for(Option::is_some).await;
            ended.ok().and_then(|ended| ended.clone()).unwrap_or_else(|| json!({ "exitCode": null, "signal": null }))
        })
    }

    pub(crate) fn kill(&mut self, params: &Value) -> Result<Value> {
        self.get(params)?.tree.lock().expect("terminal lock").take();
        Ok(json!({}))
    }

    pub(crate) fn release(&mut self, params: &Value) -> Result<Value> {
        self.get(params)?;
        let id = params["terminalId"].as_str().unwrap_or("");
        self.closed.insert(id.into(), self.shown(id));
        self.open.remove(id);
        Ok(json!({}))
    }

    /// What a terminal printed, for people to read.
    pub(crate) fn shown(&self, id: &str) -> String {
        static CONTROL: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?|\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b.|[\x00-\x08\x0b-\x1a\x7f]")
                .expect("a fixed pattern")
        });
        match self.open.get(id) {
            Some(terminal) => CONTROL.replace_all(&terminal.output.lock().expect("terminal output lock").text().0, "").into_owned(),
            None => self.closed.get(id).cloned().unwrap_or_default(),
        }
    }
}

fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        status.signal()
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

/// The folder a command runs in, which has to be in the one the agent works on.
fn inside(wanted: Option<&str>, folder: &Path) -> Result<PathBuf> {
    let folder = real(folder).with_context(|| format!("the folder {} is not there any more", folder.display()))?;
    let Some(wanted) = wanted.filter(|wanted| !wanted.is_empty()) else { return Ok(folder) };
    let found = real(&folder.join(wanted)).with_context(|| format!("there is no folder {wanted}"))?;
    if !found.starts_with(&folder) || !found.is_dir() {
        bail!("{wanted} is not a folder in {}", folder.display());
    }
    Ok(found)
}

async fn keep(mut pipe: impl AsyncRead + Unpin, output: Arc<Mutex<Output>>) {
    let mut chunk = [0u8; 8192];
    while let Ok(read @ 1..) = pipe.read(&mut chunk).await {
        output.lock().expect("terminal output lock").add(&chunk[..read]);
    }
}

impl Output {
    fn add(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
        let extra = self.bytes.len().saturating_sub(self.limit);
        self.truncated |= extra > 0;
        self.bytes.drain(..extra);
    }

    fn text(&self) -> (String, bool) {
        // The cut can go through a character.
        let start = if self.truncated { self.bytes.iter().take(3).take_while(|byte| (0x80..0xc0).contains(*byte)).count() } else { 0 };
        (String::from_utf8_lossy(&self.bytes[start..]).into_owned(), self.truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> PathBuf {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-terminals"));
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        folder
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_runs_where_it_should_and_keeps_the_end_of_its_output() {
        let (folder, mut terminals) = (folder(), Terminals::held_to(None));
        let line = json!({ "command": "printf 'aé%sé' \"$WORD\"; pwd >&2; exit 3", "env": [{ "name": "WORD", "value": "bc" }], "cwd": folder.join("sub"), "outputByteLimit": 4000 });
        let id = terminals.create(&line, &folder, None).await.unwrap();
        assert_eq!(terminals.exit(&id).unwrap().await, json!({ "exitCode": 3, "signal": null }));
        let answer = terminals.output(&id).unwrap();
        assert!(answer["output"].as_str().unwrap().contains("aébcé") && answer["output"].as_str().unwrap().contains("/sub\n"), "{answer}");
        assert_eq!((answer["truncated"].as_bool(), &answer["exitStatus"]["exitCode"]), (Some(false), &json!(3)));

        let id =
            terminals.create(&json!({ "command": "printf", "args": ["%s", "xxéyz"], "outputByteLimit": 3 }), &folder, None).await.unwrap();
        terminals.exit(&id).unwrap().await;
        assert_eq!(terminals.output(&id).unwrap()["output"], "yz");
        for (elsewhere, why) in [("/", "is not a folder in"), ("../..", "is not a folder in"), ("nowhere", "there is no folder")] {
            let error = terminals.create(&json!({ "command": "pwd", "cwd": elsewhere }), &folder, None).await.unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_killed_command_can_still_be_read_and_a_released_one_is_still_shown() {
        let (folder, mut terminals) = (folder(), Terminals::held_to(None));
        let id = terminals
            .create(&json!({ "command": "printf '\\033[31mred\\033[0m\\033]0;title\\007'; exec sleep 30.0631" }), &folder, None)
            .await
            .unwrap();
        let name = id["terminalId"].as_str().unwrap();
        while terminals.shown(name) != "red" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(terminals.output(&id).unwrap()["exitStatus"].is_null());
        terminals.kill(&id).unwrap();
        assert_eq!(terminals.exit(&id).unwrap().await, json!({ "exitCode": null, "signal": "15" }));
        terminals.release(&id).unwrap();
        assert_eq!(terminals.shown(name), "red");
        assert!(terminals.output(&id).unwrap_err().to_string().contains("there is no terminal"));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(unix)]
    async fn ended(command: &str) -> bool {
        for _ in 0..750 {
            let listed = std::process::Command::new("/bin/ps").args(["-A", "-o", "command="]).output().unwrap().stdout;
            if !String::from_utf8_lossy(&listed).lines().any(|line| line == command) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn commands_end_with_the_turn() {
        let (folder, mut terminals) = (folder(), Terminals::held_to(None));
        for command in ["exec sleep 30.0633", "sleep 30.0634 & sleep 30.0635"] {
            terminals.create(&json!({ "command": command }), &folder, None).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(terminals);
        for command in ["sleep 30.0633", "sleep 30.0634", "sleep 30.0635"] {
            assert!(ended(command).await, "{command} still runs");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_ended_is_not_stopped_again() {
        let (folder, mut terminals) = (folder(), Terminals::held_to(None));
        for (command, over) in [("true", true), ("sleep 30.0632 >/dev/null 2>&1 &", false)] {
            let id = terminals.create(&json!({ "command": command }), &folder, None).await.unwrap();
            terminals.exit(&id).unwrap().await;
            let held = terminals.open[id["terminalId"].as_str().unwrap()].tree.lock().unwrap().is_none();
            assert_eq!(held, over, "{command}: by the end of a long turn its number can belong to another program");
        }
        drop(terminals);
        assert!(ended("sleep 30.0632").await, "what it started ends with the turn");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_command_is_shown_the_way_it_is_typed() {
        assert_eq!(command_line(&json!({ "command": "npm test && ls" })), "npm test && ls");
        let line = json!({ "command": "git", "args": ["commit", "-m", "it's done", ""], "env": [{ "name": "CI", "value": "1 2" }] });
        assert_eq!(command_line(&line), r"CI='1 2' git commit -m 'it'\''s done' ''");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_terminal_runs_and_blocks_cwd_escape() {
        let (folder, mut terminals) = (folder(), Terminals::held_to(None));
        let id = terminals.create(&json!({ "command": "echo hi-win; exit 3", "cwd": folder.join("sub") }), &folder, None).await.unwrap();
        assert_eq!(terminals.exit(&id).unwrap().await, json!({ "exitCode": 3, "signal": null }));
        assert!(terminals.output(&id).unwrap()["output"].as_str().unwrap().contains("hi-win"));
        for (elsewhere, why) in [("../..", "is not a folder in"), ("nowhere", "there is no folder")] {
            let error = terminals.create(&json!({ "command": "pwd", "cwd": elsewhere }), &folder, None).await.unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
